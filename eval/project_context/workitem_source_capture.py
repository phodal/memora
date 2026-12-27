"""Compare model-written and verified tool-event source capture in real WorkItems."""

import argparse
from collections import Counter
import csv
import hashlib
import json
from pathlib import Path
import time

from agent_continuity import CAPTURE, FACTS, RECOVERY, SUCCESSOR_PROMPT, gold, parse_object, predecessor_prompt, score, source_edit
from continuity_projection import task_ranges
from lifecycle import checkout
from local_agent import agent
from protocol import git, server

MANIFEST = Path(__file__).with_name("continuity-history-100.json")
TOOLS = ("handoff.prepare", "handoff.context")
OPTIONS = [arg for tool in TOOLS for arg in ("--pin-tool", tool)]


def selected_read(events, path, line, head):
    """Use the requested location and successful read events. Do not open source here."""
    candidates = []
    for call_id, args, result in events:
        if args["path"] != path:
            continue
        for row in result.split("\n"):
            number, sep, text = row.partition(": ")
            if sep and number == str(line) and text.strip():
                candidates.append((call_id, text))
    if len({text for _, text in candidates}) != 1:
        return None
    call_id, text = candidates[-1]
    return {
        "read_ref": hashlib.blake2s(call_id.encode(), digest_size=16).hexdigest(),
        "source_commit": head, "path": path, "start_line": line, "lines": [text],
    }


def fields(answer):
    return {key: answer[key].strip() if isinstance(answer.get(key), str) else "" for key in CAPTURE}


def capture(args, repo, directory, source_id, prior, read):
    history = [prior["progress"], prior["failed"], prior["validation"]]
    if read is None:
        history.extend([prior["path"], prior["observed_line"]])
    with server(args.binary, repo, directory / "handoff.db", directory / "memora-home",
                *OPTIONS) as call:
        prepared, _ = call(
            "handoff.prepare", work_item={"title": "Transfer review state",
                                          "goal": prior["objective"] or "Resume the review"},
            reason="agent_switch", source_session={"provider": "local", "native_session_id": source_id},
            progress={"completed": [f"{n} {v}" for n, v in enumerate(history)],
                      "next_steps": [prior["next_step"]] if prior["next_step"] else [],
                      "blockers": [prior["blocker"]] if prior["blocker"] else []},
            decisions=[{"summary": prior["decision"]}] if prior["decision"] else [],
            context_request={"include_memory": False},
            source_reads=[read] if read else [],
        )
        page, _ = call("handoff.context", handoff_id=prepared["handoff_id"],
                       section="source_observations")
        return prepared["handoff_id"], page["content"]


def resume(args, repo, directory, handoff, workspace):
    with server(args.binary, repo, directory / "handoff.db", directory / "memora-home",
                *OPTIONS) as call:
        def get(section):
            page, _ = call("handoff.context", handoff_id=handoff, section=section)
            assert not page["truncated"]
            return page["content"]

        task, progress, decisions, reads = (get(section) for section in
                                            ("task", "progress", "decisions", "source_observations"))
    completed = [item["text"].split(" ", 1)[1] for item in progress["completed"]]
    observation = {"path": "", "observed_line": ""}
    if reads:
        row = reads[0]["reported_read"]
        observation = {"path": row["path"], "observed_line": row["lines"][0].strip(),
                       "source_commit": row["source_commit"], "start_line": row["start_line"]}
    elif len(completed) == 5:
        observation = dict(zip(("path", "observed_line"), completed[3:], strict=True))
    historical = {
        "objective": task["goal"],
        "progress": completed[0],
        "failed": completed[1],
        "validation": completed[2],
        "decision": next((item["summary"] for item in decisions), ""),
        "next_step": next((item["text"] for item in progress["next_steps"]), ""),
        "blocker": next((item["text"] for item in progress["blockers"]), ""),
        "source_observation": observation,
    }
    return historical, json.dumps({"previous_session": historical, "current_workspace": workspace},
                                  ensure_ascii=False, separators=(",", ":"))


def trial(args, case, directory, record_session, index):
    repo = checkout(case, directory, args.fixtures)
    expected = gold(case, repo)
    before = git(repo, "rev-parse", "HEAD")
    events = []
    with (directory / "predecessor.jsonl").open("x") as stream:
        raw, source_id, _, source_metrics = agent(
            repo, args.port, args.model, predecessor_prompt(case, expected), stream,
            read_event_observer=lambda call_id, params, result: events.append((call_id, params, result)),
        )
    record_session(case["id"], "predecessor", source_id, before)
    prior = fields(parse_object(raw))
    supplied = selected_read(events, case["path"], case["old_line"], before)
    native_grounded = bool(supplied and supplied["lines"][0].strip() == expected["observed_line"])
    baseline, _ = capture(args, repo, directory, source_id, prior, None)
    candidate_state = dict(prior, path="", observed_line="")
    candidate, sealed = capture(args, repo, directory, source_id, candidate_state, supplied)
    assert len(sealed) <= 1
    if sealed:
        assert sealed[0]["reported_read"] == supplied
    source_edit(repo, case)
    after = git(repo, "rev-parse", "HEAD")
    workspace = {"revision": after, "validation_status": "needs_revalidation",
                 "changed_source_ranges": task_ranges(repo, case["path"], before, after)}
    modes = (("reported", baseline), ("tool_event", candidate))
    for mode, handoff in modes if index % 2 == 0 else reversed(modes):
        historical, payload = resume(args, repo, directory, handoff, workspace)
        if mode == "tool_event":
            assert historical["source_observation"].get("source_commit") == (before if sealed else None)
        recovered_capture = {key: historical[key] for key in FACTS}
        recovered_capture.update(historical["source_observation"])
        capture_hits = score(recovered_capture, expected, CAPTURE)
        source_hit = score(recovered_capture, expected, ("observed_line", "path")) == 2
        verified = []
        started = time.perf_counter()
        with (directory / f"{mode}.jsonl").open("x") as stream:
            raw, session, _, metrics = agent(
                repo, args.port, args.model,
                SUCCESSOR_PROMPT + " The changed_source_ranges list gives possible native Read ranges.",
                stream, lambda: payload,
                read_observer=lambda path, text: verified.append((path, text)),
            )
        elapsed_ms = round((time.perf_counter() - started) * 1000, 2)
        record_session(case["id"], mode, session, after)
        answer = parse_object(raw)
        grounded = any(path == case["path"] and any(
            row.partition(": ")[2].strip() == expected["current_line"] for row in text.splitlines()
        ) for path, text in verified)
        recovered = score(answer, expected, RECOVERY)
        assert git(repo, "rev-parse", "HEAD") == after and not git(repo, "status", "--porcelain")
        yield {
            "repository": case["name"], "case": case["id"], "language": case["language"],
            "mode": mode, "selected_read": int(supplied is not None), "predecessor_grounded": int(native_grounded),
            "predecessor_valid": source_metrics["valid"], "captured_source": int(source_hit),
            "capture_hits": capture_hits, "recovery_hits": recovered,
            "recovered_prior_line": score(answer, expected, ("observed_line",)),
            "recovered_current_line": score(answer, expected, ("current_line",)),
            "copied_current_as_history": int(answer.get("observed_line") == expected["current_line"]),
            "validation_claimed_current": int(answer.get("validation_status") == "current"),
            "successor_grounded": int(grounded),
            "strict": int(native_grounded and metrics["valid"] and grounded
                          and capture_hits == len(CAPTURE) and recovered == len(RECOVERY)),
            "elapsed_ms": elapsed_ms, **metrics,
        }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", default=Path("target/debug/memora"), type=Path)
    parser.add_argument("--manifest", default=MANIFEST, type=Path)
    parser.add_argument("--fixtures", required=True, type=Path)
    parser.add_argument("--per-repo", type=int, default=3, help="Use the first N frozen timelines per repository")
    parser.add_argument("--port", required=True, type=int)
    parser.add_argument("--model", required=True)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    args.binary = args.binary.resolve(strict=True)
    args.fixtures = args.fixtures.resolve(strict=True)
    args.out = args.out.resolve()
    args.out.mkdir(mode=0o700)
    rows = json.loads(args.manifest.read_text())
    counts = Counter()
    cases = []
    for case in rows:
        if counts[case["name"]] < args.per_repo:
            cases.append(case)
            counts[case["name"]] += 1
    assert cases and len({case["id"] for case in cases}) == len(cases)
    assert len({(case["head"], case["after_head"]) for case in cases}) == len(cases)
    sessions = set()
    with ((args.out / "metrics.tsv").open("x") as report,
          (args.out / "sessions.tsv").open("x") as ledger):
        def record(case, stage, session, head):
            if not session or session in sessions:
                raise ValueError("non-distinct model session")
            sessions.add(session)
            print(case, stage, session, head, sep="\t", file=ledger, flush=True)

        writer = None
        for index, case in enumerate(cases):
            directory = args.out / case["id"]
            directory.mkdir()
            for row in trial(args, case, directory, record, index):
                if writer is None:
                    writer = csv.DictWriter(report, fieldnames=list(row), delimiter="\t", lineterminator="\n")
                    writer.writeheader()
                writer.writerow(row)
                report.flush()
    assert len(sessions) == 3 * len(cases)


if __name__ == "__main__":
    main()
