"""Check verification ranges against frozen transitions after deriving them."""
import argparse
import csv
import json
from pathlib import Path
import sys
import tempfile

from agent_continuity import parse_object, source_edit
from continuity_scope_wire import original_payload
from continuity_verification_range import current_range, witnessed_line
from lifecycle import checkout
from summarize_continuity import checked_rows, load


def prior_capture(path):
    answer = {}
    calls, reads = {}, []
    for event in load(path):
        if event.get("choices"):
            choice = event["choices"][0]
            message = choice["message"]
            for call in message.get("tool_calls") or []:
                fn = call["function"]
                if fn["name"] == "Read":
                    calls[call["id"]] = parse_object(fn["arguments"])
            if choice["finish_reason"] == "stop":
                answer = parse_object(message.get("content"))
        elif event.get("role") == "tool" and event["tool_call_id"] in calls:
            key = event["tool_call_id"]
            reads.append((key, calls.pop(key), event["content"]))
    return answer, reads


def replay(case, run, fixtures, mode):
    tag = case["id"]
    folder = run / tag
    answer, reads = prior_capture(folder / "predecessor.events")
    resume = json.loads(original_payload(folder / f"{mode}.events"))
    anchor, locator = None, None
    if resume.get("brief"):
        with tempfile.TemporaryDirectory(prefix="memora-range-replay-") as temp:
            repo = checkout(case, Path(temp).resolve(), fixtures)
            anchor = witnessed_line(repo, case["head"], answer.get("path"),
                                    answer.get("observed_line"), reads)
            source_edit(repo, case)
            locator = current_range(repo, anchor, case["after_head"])
    # Labeled successor coordinates are used exclusively for audit after
    # the locator has already been built.
    contains = (locator is not None and locator["path"] == case["path"]
                and locator["start"] <= case["new_line"] < locator["start"] + locator["count"])
    return {"scenario": tag, "repo": case["name"], "language": case["language"],
            "history_delivered": int(bool(resume.get("brief"))), "witnessed": int(anchor is not None),
            "range_delivered": int(locator is not None), "contains_target": int(contains),
            "range_line_count": locator["count"] if locator else 0}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--run", type=Path, required=True)
    parser.add_argument("--fixtures", type=Path, required=True)
    parser.add_argument("--expected-scenarios", type=int, required=True)
    parser.add_argument("--baseline-mode", default="baseline")
    parser.add_argument("--candidate-mode", default="brief")
    args = parser.parse_args()
    checked_rows(args.manifest, args.run, args.expected_scenarios,
                 (args.baseline_mode, args.candidate_mode))
    writer = None
    for case in json.loads(args.manifest.read_bytes()):
        row = replay(case, args.run, args.fixtures.resolve(strict=True), args.baseline_mode)
        if writer is None:
            writer = csv.DictWriter(sys.stdout, row.keys(), delimiter="\t", lineterminator="\n")
            writer.writeheader()
        writer.writerow(row)


if __name__ == "__main__":
    main()
