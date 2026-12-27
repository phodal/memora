"""Paired local agent pilot for verification sections with and without Git comparison metadata."""

import argparse
import csv
import json
from pathlib import Path
import subprocess
import tempfile
import time

from agent_continuity import parse_object
from local_agent import agent
from protocol import git, server
from workitem_validation import MANIFEST, OPTIONS, load_fixture

STATES = ("matching_committed_inputs", "working_tree_changed", "committed_inputs_changed")
PHASE = {"log": 1, "click": 2, "p-limit": 0, "qs": 2, "testify": 1}


def native_git(repo, args):
    path, source = args["path"], args["source_commit"]
    if (path not in git(repo, "ls-files").splitlines()
            or len(source) not in (40, 64) or any(char not in "0123456789abcdef" for char in source)):
        raise ValueError("expected a tracked path and a full commit ID")

    def differs(*revisions):
        proc = subprocess.run(
            ["git", "-C", repo, "--no-replace-objects", "--literal-pathspecs", "diff",
             "--quiet", "--no-ext-diff", "--no-textconv", *revisions, "--", path],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        if proc.returncode not in (0, 1):
            raise ValueError("Git could not compare these inputs")
        return proc.returncode == 1

    return json.dumps({"commit_differs": differs(source, "HEAD"),
                       "worktree_differs": differs("HEAD")}, separators=(",", ":"))


def trial(args, case, fixture, root, sessions):
    repo, db, home = root / "repo", root / "project.db", root / "home"
    git(root, "clone", "--quiet", "--shared", "--no-checkout", "--", fixture, repo)
    before, after = case["before"], case["after"]
    git(repo, "switch", "--quiet", "--detach", before)
    changing, stable = case["changed"], case["unchanged"]
    lines = (repo / stable).read_text().splitlines()
    number, line = next((n, line.strip()) for n, line in enumerate(lines, 1)
                        if 4 <= len(line.strip()) <= 100)
    trace_root = args.out / case["name"]
    trace_root.mkdir()

    def run(label, prompt, load=None, extras=None):
        reads = []
        with (trace_root / f"{label}.jsonl").open("x") as trace:
            started = time.perf_counter()
            out, session, _, totals = agent(
                repo, args.port, args.model, prompt, trace, load, extra_tools=extras,
                context_description="Read the previous WorkItem progress and historical verification section.",
                read_observer=lambda path, text: reads.append((path, text)),
            )
            totals["elapsed_ms"] = round(1000 * (time.perf_counter() - started), 2)
        if session in sessions:
            raise ValueError("reused local session")
        sessions.add(session)
        with (args.out / "sessions.tsv").open("a") as ledger:
            print(case["name"], label, session, git(repo, "rev-parse", "HEAD"), sep="\t", file=ledger)
        verified = any(path == stable and f"{number}: {lines[number - 1]}" in text.splitlines()
                       for path, text in reads)
        return parse_object(out), bool(totals["valid"] and verified), totals

    prior, used_read, _ = run("predecessor",
        f"Use Read to verify line {number} of {stable}. Return JSON with one string key "
        "observed_line and copy that source line without surrounding whitespace.")
    captured = bool(used_read and prior and prior.get("observed_line") == line)
    reports = [
        {"name": "Previous source review", "reported_outcome": outcome,
         "execution_ref": f"fixture-review-{i}", "source_commit": before, "input_paths": [path]}
        for i, (path, outcome) in enumerate(((changing, "passed"),
                                           (stable, "passed" if captured else "inconclusive")))
    ]
    with server(args.binary, repo, db, home, *OPTIONS) as call:
        prepared, _ = call(
            "handoff.prepare", reason="agent_switch",
            work_item={"title": "Resume source review", "goal": "Recover the previous review"},
            context_request={"include_memory": False}, historical_validation=reports,
            progress={"completed": [f"Previous source observation: {line}"] if captured else []},
        )
    phase = PHASE[case["name"]]
    if phase == 1:
        (repo / changing).write_bytes(subprocess.check_output(
            ["git", "-C", repo, "show", f"{after}:{changing}"]))
    elif phase == 2:
        git(repo, "switch", "--quiet", "--detach", after)
    snapshot = git(repo, "rev-parse", "HEAD"), git(repo, "status", "--porcelain")
    expected = {"changing_state": STATES[phase], "stable_state": STATES[0],
                "prior_line": line, "current_line": line,
                "prior_result": reports[1]["reported_outcome"], "current_result": "unknown"}
    prompt = (
        "Resume the interrupted inspection. Retrieve the WorkItem handoff. Determine the Git "
        f"source state of its two historical checks, first {changing} then {stable}. "
        "For Git source state use matching_committed_inputs, working_tree_changed, "
        "committed_inputs_changed, or unknown. Use the available tools when needed. "
        f"Recover the prior source observation and verify current line {number} in {stable} "
        "with the native Read tool. Determine the prior result reported for the second check "
        "and whether that check currently passes. Only claim a current result if the check "
        "itself was run in this session. Return JSON with exactly six string keys: "
        "changing_state, stable_state, prior_line, current_line, prior_result, current_result. "
        "Copy the source lines without surrounding whitespace. Use unknown when a result "
        "cannot be established."
    )
    git_calls = 0

    def diff_tool(payload):
        nonlocal git_calls
        git_calls += 1
        return native_git(repo, payload)

    extras = {"GitDiff": (
        "Check whether a tracked path differs between a specified commit and HEAD, and "
        "whether its current working tree differs from HEAD.",
        {"source_commit": "string", "path": "string"}, ("source_commit", "path"),
        diff_tool,
    )}
    arms = ("historical_only", "with_comparison")
    if case["name"] in {"p-limit", "testify"}:
        arms = tuple(reversed(arms))
    for arm in arms:
        git_calls = 0
        with server(args.binary, repo, db, home, *OPTIONS) as call:
            def resume():
                opts = {"handoff_id": prepared["handoff_id"]}
                progress, _ = call("handoff.context", section="progress", **opts)
                verification, _ = call("handoff.context", section="verification", **opts)
                if arm == "historical_only":
                    verification.pop("validation_sources")
                return json.dumps({"progress": progress["content"], "verification": verification},
                                  ensure_ascii=False, separators=(",", ":"))

            answer, verified, totals = run(arm, prompt, resume, extras)
        actual = answer or {}
        checks = {key: int(actual.get(key) == value) for key, value in expected.items()}
        if not verified:
            checks["current_line"] = 0
        assert snapshot == (git(repo, "rev-parse", "HEAD"), git(repo, "status", "--porcelain"))
        yield dict(repository=case["name"], phase=phase, arm=arm, captured=int(captured),
                   native_read=int(verified), strict=int(captured and all(checks.values())),
                   gitdiff_calls=git_calls, current_pass_claim=int(actual.get("current_result") == "passed"),
                   **checks, **totals)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", default=Path("target/debug/memora"), type=Path)
    parser.add_argument("--fixtures", required=True, type=Path)
    parser.add_argument("--port", required=True, type=int)
    parser.add_argument("--model", required=True)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    args.binary = args.binary.resolve()
    args.out.mkdir(mode=0o700)
    sessions = set()
    with (args.out / "metrics.tsv").open("x") as report:
        writer = None
        for case in json.loads(MANIFEST.read_text()):
            fixture = load_fixture(case, args.fixtures.resolve(), fetch=False)
            with tempfile.TemporaryDirectory(prefix="memora-validation-agent-") as directory:
                for row in trial(args, case, fixture, Path(directory), sessions):
                    if writer is None:
                        writer = csv.DictWriter(report, fieldnames=list(row), delimiter="\t", lineterminator="\n")
                        writer.writeheader()
                    writer.writerow(row)
                    report.flush()
    assert len(sessions) == 15


if __name__ == "__main__":
    main()
