"""Attribute handoff errors to capture, recovery, and native source verification."""
import argparse
from collections import Counter, defaultdict
import csv
import json
from pathlib import Path
import re
import sys

from agent_continuity import CAPTURE, parse_object, score
from summarize_continuity import checked_rows, load


def inspect(events, path, line_number, source, *, exact_read_bytes=False):
    calls = {}
    answer, resume = {}, {}
    steps = []
    read_path = read_exact = False
    for event in load(events):
        if "choices" in event:
            choice = event["choices"][0]
            message = choice["message"]
            for call in message.get("tool_calls") or ():
                fn = call["function"]
                calls[call["id"]] = fn["name"], parse_object(fn["arguments"])
            if choice["finish_reason"] == "stop":
                answer = parse_object(message["content"])
        elif event.get("role") == "tool":
            tool, args = calls.pop(event["tool_call_id"], ("", {}))
            steps.append(tool)
            if tool == "resume":
                resume = parse_object(event["content"])
            if tool == "Read" and args.get("path") == path:
                read_path = True
                read_exact |= any(
                    n == str(line_number) and sep
                    and (contents == source if exact_read_bytes else contents.strip() == source.strip())
                    for n, sep, contents in (line.partition(": ")
                                             for line in event["content"].splitlines())
                )
    return answer, resume, steps, read_path, read_exact


def matches(answer, key, value):
    return bool(score(answer, {key: value}, (key,)))


def verification_locator(resume):
    workspace = resume.get("current_workspace", {})
    read = (resume.get("verify_current_source", {}).get("read")
            or workspace.get("verify_current_source", {}).get("read"))
    if read:
        return read
    brief = resume.get("brief", "").split("\n## At handoff\n", 1)[0]
    _, marker, location = brief.partition("\n### Current source to verify\n\nUnverified: ")
    if not marker:
        return {}
    try:
        path, end = json.JSONDecoder().raw_decode(location)
    except json.JSONDecodeError:
        return {}
    lines = re.match(r", lines (\d+)–(\d+)\.", location[end:])
    if not isinstance(path, str) or lines is None:
        return {}
    first, last = map(int, lines.groups())
    return {"path": path, "start": first, "count": last - first + 1}


def diagnose(manifest, run, rows):
    cases = {case["id"]: case for case in json.loads(manifest.read_bytes())}
    totals = defaultdict(Counter)
    for row in rows:
        tag, mode = row["scenario"], row["mode"]
        case = cases[tag]
        path = case["path"]
        old_line, current_line = (line.strip() for line in case["change"])
        expected = {key: case[key] for key in CAPTURE if key != "observed_line"}
        expected["observed_line"] = old_line
        folder = run / tag
        captured, _, _, _, old_read_exact = inspect(
            folder / "predecessor.events", path, case["old_line"], old_line)
        answer, resume, steps, read_path, read_exact = inspect(
            folder / f"{mode}.events", path, case["new_line"], current_line)

        brief = resume.get("brief", "")
        previous = resume.get("previous_session", {})
        locator = verification_locator(resume)
        correct_range = (locator.get("path") == path and locator["start"] <= case["new_line"]
                         < locator["start"] + locator["count"])
        stages = Counter(
            timelines=1, capture_line_verified=old_read_exact, history_supplied=bool(brief or previous),
            verification_range_delivered=bool(locator), verification_range_contains_target=correct_range,
            ended_after_resume=steps == ["resume"], any_native_tool=any(t != "resume" for t in steps),
            any_read="Read" in steps, labeled_file_read=read_path, exact_current_range_read=read_exact,
            exact_current_answer=matches(answer, "current_line", current_line),
            old_answer_as_current=matches(answer, "current_line", old_line),
            exact_answer_with_verified_read=read_exact and matches(answer, "current_line", current_line),
        )
        marker = "\n## Pending steps\n"
        if marker in brief:
            stages["pending_steps_in_brief"] += 1
            stages["bytes_before_pending_steps"] += len(brief.partition(marker)[0].encode())
        for key, value in expected.items():
            correct_at_capture = matches(captured, key, value)
            correct_at_resume = matches(answer, key, value)
            # This ledger uses source strings supplied by the frozen case.
            # Count exact presence in the delivered Markdown independently
            # of whether the successor puts it in the correct answer field.
            supplied = bool(value and (value in brief or any(
                isinstance(item, (str, list)) and value in item for item in previous.values()
            )))
            stages[f"{key}_captured"] = int(correct_at_capture)
            stages[f"{key}_delivered"] = int(supplied)
            stages[f"{key}_recovered"] = int(correct_at_resume)
            stages[f"{key}_lost_after_capture"] = int(correct_at_capture and not correct_at_resume)
            stages[f"{key}_lost_after_delivery"] = int(supplied and not correct_at_resume)
        for repo in ("all", case["name"]):
            totals[repo, mode].update(stages)
    for (repo, mode), metrics in sorted(totals.items()):
        yield {"repo": repo, "mode": mode, **metrics}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", required=True, type=Path)
    parser.add_argument("--run", required=True, type=Path)
    parser.add_argument("--expected-scenarios", type=int, default=100)
    parser.add_argument("--baseline-mode", default="baseline")
    parser.add_argument("--candidate-mode", action="append", help="Candidate arm name. Can be repeated.")
    args = parser.parse_args()
    rows = checked_rows(args.manifest, args.run, args.expected_scenarios,
                        (args.baseline_mode, *(args.candidate_mode or ["brief"])))
    summary = list(diagnose(args.manifest, args.run, rows))
    columns = dict.fromkeys(key for row in summary for key in row)
    writer = csv.DictWriter(sys.stdout, columns, delimiter="\t", lineterminator="\n")
    writer.writeheader()
    writer.writerows(summary)


if __name__ == "__main__":
    main()
