"""Verify a complete paired timeline run and summarize it without session IDs."""

import argparse
from collections import Counter, defaultdict
import csv
import hashlib
import json
from pathlib import Path
from statistics import mean, median
import sys

from agent_continuity import CAPTURE, RECOVERY


def load(path):
    return [json.loads(line) for line in path.read_text().splitlines()]


def checked_rows(manifest, run, expected_count, arms=("baseline", "brief")):
    encoded = manifest.read_bytes()
    cases = json.loads(encoded)
    rows = load(run / "metrics.jsonl")
    records = load(run / "sessions.jsonl")
    by_id = {case["id"]: case for case in cases}
    if len(cases) != expected_count or len(by_id) != expected_count:
        raise ValueError("Unexpected count or repeated scenario ID in the manifest")
    if len({(case["head"], case["after_head"]) for case in cases}) != expected_count:
        raise ValueError("Repeated timeline in the manifest")
    expected_rows = {(scenario, mode) for scenario in by_id for mode in arms}
    expected_sessions = expected_rows | {(scenario, "predecessor") for scenario in by_id}
    if (len(rows) != len(expected_rows)
            or {(r["scenario"], r["mode"]) for r in rows} != expected_rows):
        raise ValueError("Each scenario must have one row for each arm")
    if (len(records) != len(expected_sessions)
            or {(r["scenario"], r["stage"]) for r in records} != expected_sessions):
        raise ValueError(f"Each scenario must have {len(arms) + 1} started sessions")
    if len({r["session"] for r in records if r["session"]}) != len(records):
        raise ValueError("A model session was reused or was never started")
    digest = hashlib.sha256(encoded).hexdigest()
    for row in rows:
        case = by_id[row["scenario"]]
        if not (row["manifest_sha256"] == digest and row["head"] == case["head"]
                and row["after_head"] == case["after_head"]
                and row["repo"] == case["name"] and row["language"] == case["language"]
                and row["predecessor_started"] and row["successor_started"]):
            raise ValueError(f"Metrics did not match the frozen timeline: {row['scenario']}")
    return rows


def read_location_seen(events, path, line_number, source_line):
    """Correlate native Read results with their actual request coordinates."""
    pending = {}
    seen = False
    for event in load(events):
        if "choices" in event:
            pending.clear()
            for call in event["choices"][0]["message"].get("tool_calls") or []:
                function = call["function"]
                if function["name"] != "Read":
                    continue
                try:
                    args = json.loads(function["arguments"])
                except (TypeError, json.JSONDecodeError):
                    continue
                if isinstance(args, dict) and args.get("path") == path:
                    pending[call["id"]] = True
        elif event.get("role") == "tool" and pending.pop(event.get("tool_call_id"), False):
            for response_line in event["content"].splitlines():
                number, sep, text = response_line.partition(": ")
                if sep and number == str(line_number) and text.strip() == source_line.strip():
                    seen = True
    return seen


def audit_read_events(rows, manifest, run, arms=("baseline", "brief")):
    """Require the labeled path, revision-specific line and exact quote."""
    cases = {case["id"]: case for case in json.loads(manifest.read_bytes())}
    old_locations, new_locations = {}, {}
    for tag, case in cases.items():
        folder = run / tag
        old, new = case["change"]
        old_locations[tag] = read_location_seen(
            folder / "predecessor.events", case["path"], case["old_line"], old)
        for mode in arms:
            new_locations[tag, mode] = read_location_seen(
                folder / f"{mode}.events", case["path"], case["new_line"], new)
    for row in rows:
        tag, mode = row["scenario"], row["mode"]
        old, new = old_locations[tag], new_locations[tag, mode]
        yield {**row, "capture_grounded": int(old), "recovery_grounded": int(new),
               "passed": int(old and new and row["passed"])}


def summarize(rows):
    groups = defaultdict(list)
    for row in rows:
        groups["all", row["mode"]].append(row)
        groups[row["repo"], row["mode"]].append(row)
    for (repo, mode), subset in sorted(groups.items()):
        counters = Counter()
        for row in subset:
            for key in (
                "capture_hits", "capture_grounded", "historical_hits", "recovery_hits",
                "current_line_hit", "recovery_grounded", "validation_status_hit",
                "validation_claimed_current", "passed", "tool_bytes", "resume_bytes",
                "input_tokens", "output_tokens", "turns", "credits", "valid",
            ):
                counters[key] += row[key]
        n = len(subset)
        successes = counters["passed"]
        elapsed = [r["seconds"] for r in subset]
        yield {
            "repo": repo, "mode": mode, "timelines": n, **counters,
            "historical_facts_possible": n * len(CAPTURE),
            "recovery_facts_possible": n * len(RECOVERY),
            "seconds_median": round(median(elapsed), 3),
            "seconds_mean": round(mean(elapsed), 3),
            "seconds_per_strict_success": round(sum(elapsed) / successes, 3) if successes else "",
            "tool_bytes_per_strict_success": round(counters["tool_bytes"] / successes) if successes else "",
            "input_tokens_per_strict_success": round(counters["input_tokens"] / successes) if successes else "",
        }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", required=True, type=Path)
    parser.add_argument("--run", required=True, type=Path)
    parser.add_argument("--expected-scenarios", default=100, type=int)
    parser.add_argument("--baseline-mode", default="baseline")
    parser.add_argument("--candidate-mode", action="append", help="Candidate arm name. Can be repeated.")
    parser.add_argument("--audit-read-events", action="store_true",
                        help="Require exact native Read evidence at the pinned path and line")
    args = parser.parse_args()
    arms = (args.baseline_mode, *(args.candidate_mode or ["brief"]))
    rows = checked_rows(args.manifest, args.run, args.expected_scenarios, arms)
    if args.audit_read_events:
        rows = audit_read_events(rows, args.manifest, args.run, arms)
    rows = list(summarize(rows))
    writer = csv.DictWriter(sys.stdout, rows[0].keys(), delimiter="\t", lineterminator="\n")
    writer.writeheader()
    writer.writerows(rows)


if __name__ == "__main__":
    main()
