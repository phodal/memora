"""Score approved decision delivery and task-state availability across independent MCP processes."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time

from protocol import git, memora, server

CASES = Path(__file__).with_name("lifecycle-cases.json")


def checkout(case, root, fixtures):
    repo = root / "repo"
    if "after_head" in case:
        if not fixtures:
            raise ValueError("Published timelines require pinned history fixtures")
        git(root, "clone", "--quiet", "--shared", "--no-checkout", "--",
            fixtures / case["name"], repo)
        git(repo, "switch", "--quiet", "--detach", case["head"])
    elif fixtures:
        shutil.copytree(fixtures / case["name"], repo)
    else:
        subprocess.run(
            ["git", "clone", "--quiet", "--depth", "1", "--no-tags", "--single-branch",
             "--branch", case["tag"], f"https://github.com/{case['upstream']}.git", repo],
            check=True,
        )
    if git(repo, "rev-parse", "HEAD") != case["head"]:
        raise ValueError(f"{case['name']} revision changed")
    if git(repo, "rev-parse", "HEAD^{tree}") != case["tree"]:
        raise ValueError(f"{case['name']} tree changed")
    if git(repo, "status", "--porcelain"):
        raise ValueError(f"{case['name']} checkout is dirty")
    git(repo, "switch", "--quiet", "-c", "evaluation-timeline")
    return repo


def measure(case, binary, root, fixtures, query_only=False):
    repo = checkout(case, root, fixtures)
    db, home = root / "project.db", root / "home"
    command = lambda *args: memora(binary, repo, db, home, *args)
    command("code-index")
    path, symbol = case["path"], case["symbol"]

    def decision(text, *, anchor=symbol, replaces=None, approve=True):
        options = [] if replaces is None else ["--replaces", str(replaces)]
        ident = command("store", text, "--kind", "decision", *options)
        if approve:
            command("review", str(ident), "approve")
        command("locus", str(ident), "--path", path, "--symbol", anchor)
        return ident

    keep = decision(case["policy"])
    old = decision(case["old_policy"])
    replacement = decision(case["new_policy"], replaces=old, approve=False)
    distraction = decision(case["unrelated_policy"], anchor=case["distractor"])
    future_text = f"Next milestone proposal for {symbol}. {case['new_policy']}"
    future = decision(future_text)
    # Only the timestamp of this synthetic record is injected. Test with a
    # record physically in the store at query time, awaiting future approval.
    cutoff = int(time.time()) + 86_400
    with sqlite3.connect(db) as sql:
        sql.execute("UPDATE memory SET valid_from=? WHERE id=?", (cutoff, future))
        sql.execute("UPDATE audit SET at=? WHERE memory_id=? AND action='approve'", (cutoff, future))

    pins = ["memory.recall", "knowledge.recall", "memory.anchored", "graph.anchored",
            "session_handoff.create", "session_handoff.resume"]
    options = [arg for pin in pins for arg in ("--pin-tool", pin)]
    state = dict(
        source_session_id=f"{case['name']}-preceding-01", source_agent_id="evaluation-predecessor",
        source_sequence=1, objective=case["objective"],
        summary=" ".join(case[field] for field in ("progress", "failed", "validation")),
        decisions=[case["decision"]], pending_steps=[case["next_step"]],
        blockers=[case["blocker"]], changed_files=[path],
        artifact_refs=[f"git:{case['head']}:{path}"],
    )
    truth = [case[field] for field in ("objective", "progress", "failed", "validation",
                                      "decision", "next_step", "blocker")]
    truth.extend([path, *state["artifact_refs"]])

    def score_retrieval(call, phase, wanted, invalid):
        lookup = dict(budget=4096)
        if not query_only:
            lookup.update(files=[path], symbols=[symbol])
        expected = set(wanted)
        invalid = set(invalid)
        surfaces = [
            ("memory.recall", dict(task=case["query"], **lookup), lambda x: x["selected"]),
            ("knowledge.recall", dict(query=case["query"], **lookup),
             lambda x: [r["id"] for r in x["memory_context"]]),
        ]
        if not query_only:
            surfaces.extend([
                ("memory.anchored", dict(path=path, symbol=symbol), lambda x: [r["memory_id"] for r in x]),
                ("graph.anchored", dict(path=path, symbol=symbol), lambda x: [r["memory_id"] for r in x]),
            ])
        for tool, request, records in surfaces:
            payload, size = call(tool, **request)
            found = set(records(payload))
            mode = f"{tool}.query_only" if query_only else tool
            yield dict(phase=phase, mode=mode, hit=len(found & expected), expected=len(expected),
                       extras=len(found - expected), invalid_as_current=len(found & invalid),
                       bytes=size)

    with server(binary, repo, db, home, *options) as call:
        # The pending successor policy exists physically during the first
        # session but cannot be delivered as a current decision.
        yield from score_retrieval(call, "predecessor", [keep, old], [replacement, future])
        handoff, _ = call("session_handoff.create", **state)
        assert handoff["head_commit"] == case["head"]

    command("review", str(replacement), "approve")
    # Approval changes before the checkout. The middle session tests genuine
    # supersession independently of source drift.
    with server(binary, repo, db, home, *options) as middle:
        yield from score_retrieval(middle, "supersession", [keep, replacement], [old, future])

    source = repo / path
    original = source.read_bytes()
    before, after = (part.encode() for part in case["change"])
    if original.count(before) != 1:
        raise ValueError(f"{case['name']} source edit could not be applied uniquely")
    source.write_bytes(original.replace(before, after))
    git(repo, "add", "--", path)
    git(repo, "commit", "--quiet", "-m", "Evaluation: change the handoff's implementation anchor")

    with server(binary, repo, db, home, *options) as successor:
        yield from score_retrieval(successor, "source_drift", [], [keep, old, replacement, future])
        if query_only:
            return
        for mode, compact in [("resume_full", False), ("resume_brief", True)]:
            response, size = successor("session_handoff.resume", id=handoff["portable_id"],
                                       brief_only=compact)
            brief = response["brief"]
            current, historical = brief.split("## At handoff", 1)
            # Require captured task state to remain under the historical part,
            # and workspace state and the changed path under the current part.
            state_facts = truth[1:]
            recovered = int(truth[0] in current) + sum(value in historical for value in state_facts)
            recovered += int(response.get("workspace_status", response.get("workspace", {}).get("status")) == "ahead")
            recovered += int("Committed paths changed since handoff\n- " + path in current)
            if compact:
                recall = historical.partition("## Local recall at resume")[2]
                selected = sum(text in recall for text in
                               [case["policy"], case["old_policy"], case["new_policy"], future_text])
            else:
                selected = len({keep, old, replacement, future} &
                               set(response["context_pack"]["memory_selected"]))
            yield dict(phase="successor", mode=mode, hit=recovered, expected=len(truth) + 2,
                       extras=0, invalid_as_current=selected, bytes=size)
        # Sanity check the distractor was a legitimate, independently
        # applicable record whose anchor was unaffected by the code edit.
        result, _ = successor("memory.anchored", path=path, symbol=case["distractor"])
        if distraction not in {item["memory_id"] for item in result}:
            raise ValueError(f"{case['name']} invalid independent-anchor control")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/debug/memora"))
    parser.add_argument("--fixtures", type=Path, help="Directory of pinned local checkouts")
    parser.add_argument("--repo", action="append", default=[], help="Evaluate one named repository")
    parser.add_argument("--query-only", action="store_true",
                        help="Test broad recall without explicit file and symbol hints")
    args = parser.parse_args()
    encoded = CASES.read_bytes()
    sha = hashlib.sha256(encoded).hexdigest()
    columns = ["repo", "language", "family", "head", "manifest_sha256", "phase", "mode",
               "hit", "expected", "extras", "invalid_as_current", "bytes"]
    writer = csv.DictWriter(sys.stdout, fieldnames=columns, delimiter="\t", lineterminator="\n")
    writer.writeheader()
    chosen = [case for case in json.loads(encoded) if not args.repo or case["name"] in args.repo]
    if not chosen:
        parser.error("no repository matched")
    for case in chosen:
        with tempfile.TemporaryDirectory(prefix="memora-lifecycle-eval-") as directory:
            for row in measure(case, args.binary.resolve(), Path(directory).resolve(), args.fixtures,
                               args.query_only):
                writer.writerow(dict(repo=case["name"], language=case["language"], family=case["family"],
                                     head=case["head"], manifest_sha256=sha, **row))
                sys.stdout.flush()


if __name__ == "__main__":
    main()
