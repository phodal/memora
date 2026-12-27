"""Paired local trials of independently captured handoff state."""

import argparse
from collections import Counter
import csv
import hashlib
import json
from pathlib import Path
import re
import sys
import time

from agent_continuity import (
    CAPTURE, RECOVERY, SUCCESSOR_PROMPT, capture, gold, legacy_capture_summary, parse_object, predecessor_prompt,
    score, source_edit, start_local,
)
from lifecycle import CASES, checkout
from local_agent import agent
from protocol import git, server


def task_ranges(repo, path, before, after):
    # Only used after checking that both arms share a clean, pinned checkout.
    # Keep current coordinates independent of the scoring anchor and old quote.
    patch = git(repo, "--literal-pathspecs", "diff", "--no-ext-diff", "--no-textconv",
                "--no-renames", "--no-color", "--diff-filter=AM", "--unified=0",
                before, after, "--", path)
    result = []
    used = 0
    for start, count in re.findall(r"^@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@", patch, re.M):
        start, count = int(start), int(count or "1")
        if not start or not count:
            continue
        item = {"path": path, "start": start, "end": start + count - 1}
        used += len(json.dumps(item, ensure_ascii=False, separators=(",", ":")).encode()) + 1
        if used > 512:  # Same coordinate allocation as the earlier range trial.
            break
        result.append(item)
    return result


def changed_observation(repo, captured, before, after):
    """Locate the current hunk that changed a unique predecessor observation."""
    path, observation = captured["path"], captured["observed_line"]
    if not observation.strip():
        return None
    original = git(repo, "show", f"{before}:{path}").splitlines()
    lines = [n for n, line in enumerate(original, 1) if line.strip() == observation.strip()]
    if len(lines) != 1 or not (repo / path).is_file():
        return None
    patch = git(repo, "--literal-pathspecs", "diff", "--no-ext-diff", "--no-textconv",
                "--no-renames", "--no-color", "--diff-filter=M", "--unified=0",
                before, after, "--", path)
    for old, removed, new, added in re.findall(
            r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@", patch, re.M):
        old, new = int(old), int(new)
        removed, added = int(removed or "1"), int(added or "1")
        if new and added and old <= lines[0] < old + removed:
            return {"path": path, "start": new, "end": new + added - 1}
    return None


def project(captured, handoff, source_session, before, after):
    """Project fields supplied at capture time. Keep live state separate."""
    return {
        "previous_session": {
            "source_session": source_session,
            "revision": before,
            "objective": captured["objective"],
            "progress": captured["progress"],
            "failed": captured["failed"],
            "decision": captured["decision"],
            "next_step": captured["next_step"],
            "blocker": captured["blocker"],
            "source_observation": {
                "path": captured["path"], "observed_line": captured["observed_line"],
                "provenance": "predecessor_reported",
            },
            "validation": captured["validation"],
        },
        "current_workspace": {
            "revision": after,
            "status": handoff["workspace_status"],
            "validation_status": "needs_revalidation" if before != after else "unknown",
        },
    }


def verify_brief_order_only(baseline, candidate):
    baseline = dict(baseline)
    candidate = dict(candidate)
    old, new = (item.pop("brief") for item in (baseline, candidate))
    if baseline != candidate or Counter(old.splitlines()) != Counter(new.splitlines()):
        raise ValueError("Brief ordering trial changed more than line order")
    if "\n## Pending steps\n" in new and new.index("\n## Pending steps\n") > new.index(
        "\n## Workspace at resume\n"
    ):
        raise ValueError("The earlier pending-steps section was missing from the trial response")


def run(args, progress, sessions_log):
    encoded = args.manifest.read_bytes()
    digest = hashlib.sha256(encoded).hexdigest()
    cases = [case for case in json.loads(encoded)
             if not args.repo or case["name"] in args.repo]
    identifiers = [case.get("id", case["name"]) for case in cases]
    transitions = {(case["head"], case["path"], tuple(case["change"])) for case in cases}
    if len(set(identifiers)) != len(cases) or len(transitions) != len(cases):
        raise ValueError("The manifest repeats a scenario ID or source transition")
    if args.expected_scenarios is not None and len(cases) != args.expected_scenarios:
        raise ValueError(f"Expected {args.expected_scenarios} scenarios, selected {len(cases)}")
    seen_sessions = set()
    use_range = (args.with_verification_range or args.with_verification_action
                 or args.with_verification_markdown or args.with_prior_attempt)

    def record_session(case_id, stage, session):
        if not session:
            return False
        if session in seen_sessions:
            raise RuntimeError(f"Repeated model session in {case_id}/{stage}")
        seen_sessions.add(session)
        print(json.dumps({"scenario": case_id, "stage": stage, "session": session}),
              file=sessions_log, flush=True)
        return True

    rows = []
    for i, (case, case_id) in enumerate(zip(cases, identifiers, strict=True)):
        name = case["name"]
        if not case_id or Path(case_id).name != case_id or case_id == "..":
            raise ValueError(f"Invalid scenario ID {case_id!r}")
        directory = args.out / case_id
        directory.mkdir()
        repo = checkout(case, directory, args.fixtures)
        expected = gold(case, repo)
        original_head = git(repo, "rev-parse", "HEAD").strip()
        read_events = []
        before, source_id, reads, source_metrics = start_local(
            args, repo, directory, "predecessor", predecessor_prompt(case, expected), None, True,
            read_event_observer=lambda *event: read_events.append(event),
        )
        record_session(case_id, "predecessor", source_id)
        source_hits = score(before, expected, CAPTURE)
        source_grounded = any(expected["observed_line"] in text for text in reads)
        can_capture = (source_metrics["valid"] and source_id
                       and all(isinstance(before.get(key), str) and before[key].strip()
                               for key in CAPTURE)
                       and before["path"] in git(repo, "ls-files").splitlines())
        if can_capture:
            if use_range:
                from continuity_verification_range import witnessed_line

                witnessed = witnessed_line(repo, original_head, before["path"],
                                           before["observed_line"], read_events)
            handoff = capture(repo, args.binary, directory, before, source_id)
        if can_capture or "after_head" in case:
            source_edit(repo, case)
            current_head = git(repo, "rev-parse", "HEAD").strip()
        if can_capture:
            with server(args.binary, repo, directory / "handoff.db", directory / "memora-home",
                        "--pin-tool", "session_handoff.resume") as call:
                brief, _ = call("session_handoff.resume", id=handoff, brief_only=True)
            if args.baseline_binary:
                with server(args.baseline_binary, repo, directory / "handoff.db",
                            directory / "memora-home", "--pin-tool",
                            "session_handoff.resume") as call:
                    baseline, _ = call("session_handoff.resume", id=handoff, brief_only=True)
                assert baseline["workspace_status"] == brief["workspace_status"]
                if args.verify_brief_order_only:
                    verify_brief_order_only(baseline, brief)
            elif args.with_changed_observation:
                anchor = changed_observation(repo, before, original_head, current_head)
            elif args.with_scoped_wire or use_range:
                # The full pack supplies typed workspace data to the adapter.
                # Only the compact projection of the brief fields reaches the model.
                from continuity_scope_wire import scoped

                with server(args.binary, repo, directory / "handoff.db", directory / "memora-home",
                            "--pin-tool", "session_handoff.resume") as call:
                    full, _ = call("session_handoff.resume", id=handoff)
                typed = scoped(full, collapse_revision_note=True)
                if use_range:
                    from continuity_verification_range import current_range, markdown, with_prior_attempt, with_verification

                    locator = current_range(repo, witnessed, current_head)
                    verification_wire = with_verification(typed, locator)
                    if args.with_verification_action or args.with_prior_attempt:
                        actionable_wire = with_verification(typed, locator, actionable=True)
                    if args.with_verification_markdown:
                        markdown_wire = markdown(typed, locator)
                    if args.with_prior_attempt:
                        # The predecessor supplies this typed field to the
                        # benchmark adapter. Check that it is exactly what we
                        # archived before projecting it as a separate item.
                        if legacy_capture_summary(before) != full["handoff"]["summary"]:
                            raise ValueError("Different historical records in the structured attempt trial")
                        prior_attempt_wire = with_prior_attempt(
                            actionable_wire, legacy_capture_summary(before, include_failed=False),
                            before["failed"],
                        )
            else:
                typed = project(before, brief, source_id, original_head, current_head)
            assert brief["workspace_status"] == "ahead"
            if args.with_task_ranges:
                typed["current_workspace"]["changed_source_to_verify"] = task_ranges(
                    repo, before["path"], original_head, current_head,
                )
        variant = ("baseline" if args.baseline_binary
                   else "changed_observation" if args.with_changed_observation
                   else "no_history" if args.compare_no_history
                   else "scoped_wire" if args.with_scoped_wire
                   else "verification_range" if args.with_verification_range
                   else "verification_action" if args.with_verification_action
                   else "verification_markdown" if args.with_verification_markdown
                   else "prior_attempt" if args.with_prior_attempt
                   else "typed_ranges" if args.with_task_ranges
                   else "typed")
        if args.include_scoped_control:
            modes = ("brief", "scoped_wire", variant)
            offset = i % len(modes)
            order = modes[offset:] + modes[:offset]
        else:
            control = ("verification_action" if args.with_prior_attempt else
                       "verification_range" if args.range_control else "brief")
            order = (control, variant) if i % 2 == 0 else (variant, control)
        for mode in order:
            row = {
                "repo": name, "scenario": case_id, "language": case["language"],
                "mode": mode, "head": case["head"],
                "after_head": case.get("after_head", ""),
                "manifest_sha256": digest, "capture_hits": source_hits,
                "capture_grounded": int(source_grounded), "passed": 0, "recovery_hits": 0,
                "historical_hits": 0, "current_line_hit": 0, "validation_status_hit": 0,
                "predecessor_started": int(bool(source_id)), "successor_started": 0,
            }
            if can_capture or "after_head" in case:
                assert git(repo, "rev-parse", "HEAD").strip() == current_head
                assert not git(repo, "status", "--porcelain").strip()
                if not can_capture:
                    reply = {"workspace_status": "ahead", "history_available": False}
                elif mode == "brief":
                    reply = brief
                elif mode == "baseline":
                    reply = baseline
                elif mode == "no_history":
                    reply = {"workspace_status": brief["workspace_status"], "history_available": False}
                elif mode == "changed_observation":
                    reply = dict(brief)
                    if anchor is not None:
                        reply["current_range_to_verify"] = anchor
                elif mode == "verification_range":
                    reply = verification_wire
                elif mode == "verification_action":
                    reply = actionable_wire
                elif mode == "verification_markdown":
                    reply = markdown_wire
                elif mode == "prior_attempt":
                    reply = prior_attempt_wire
                else:
                    reply = typed
                payload = json.dumps(reply, ensure_ascii=False, separators=(",", ":"))
                start = time.monotonic()
                with (directory / f"{mode}.events").open("x") as stream:
                    raw, session, sources, totals = agent(
                        repo, args.local_port, args.local_model, SUCCESSOR_PROMPT, stream, lambda: payload,
                    )
                answer = parse_object(raw)
                distinct = record_session(case_id, mode, session)
                grounded = any(expected["current_line"] in text for text in sources)
                recovery = score(answer, expected, RECOVERY)
                row.update(
                    recovery_hits=recovery, historical_hits=score(answer, expected, CAPTURE),
                    current_line_hit=score(answer, expected, ("current_line",)),
                    validation_status_hit=score(answer, expected, ("validation_status",)),
                    validation_claimed_current=int(answer.get("validation_status") == "current"),
                    historical_source_hit=score(answer, expected, ("observed_line",)),
                    current_copied_as_history=int(answer.get("observed_line") == expected["current_line"]),
                    recovery_grounded=int(grounded), distinct_sessions=int(distinct),
                    successor_started=int(bool(session)),
                    passed=int(can_capture and distinct and source_grounded and grounded and totals["valid"]
                               and source_hits == len(CAPTURE) and recovery == len(RECOVERY)),
                    **totals, seconds=round(time.monotonic() - start, 3),
                )
            print(json.dumps(row), file=progress, flush=True)
            print(case_id, mode, row["passed"], row["recovery_hits"], file=sys.stderr, flush=True)
            rows.append(row)
    if not rows:
        raise SystemExit("No matching repositories")
    writer = csv.DictWriter(sys.stdout, fieldnames=list(dict.fromkeys(k for row in rows for k in row)),
                            delimiter="\t", lineterminator="\n")
    writer.writeheader()
    writer.writerows(rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/debug/memora"))
    parser.add_argument("--manifest", type=Path, default=CASES)
    parser.add_argument("--expected-scenarios", type=int)
    parser.add_argument("--fixtures", required=True, type=Path)
    parser.add_argument("--local-port", required=True, type=int)
    parser.add_argument("--local-model", required=True)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--repo", action="append")
    parser.add_argument("--verify-brief-order-only", action="store_true",
                        help="Require identical text lines apart from ordering in paired binaries")
    parser.add_argument("--include-scoped-control", action="store_true",
                        help="Include an additional scoped response without the verification range")
    parser.add_argument("--range-control", action="store_true",
                        help="Use the coordinate-only verification hint as the control for an action note")
    candidate = parser.add_mutually_exclusive_group()
    candidate.add_argument("--with-task-ranges", action="store_true",
                        help="Add revision-specific Git hunk coordinates to the typed projection")
    candidate.add_argument("--compare-no-history", action="store_true",
                           help="Compare the brief with a control that provides no prior task state")
    candidate.add_argument("--baseline-binary", type=Path,
                           help="Compare the brief against a previous Memora binary")
    candidate.add_argument("--with-changed-observation", action="store_true",
                           help="Compare the brief with one current hunk tied to the historical observation")
    candidate.add_argument("--with-scoped-wire", action="store_true",
                           help="Compare the brief with its task-scoped structured projection")
    candidate.add_argument("--with-verification-range", action="store_true",
                           help="Compare the brief with a scoped wire and witnessed source range")
    candidate.add_argument("--with-verification-action", action="store_true",
                           help="Add a suggested native Read step to the witnessed source range")
    candidate.add_argument("--with-verification-markdown", action="store_true",
                           help="Render the scoped wire and witnessed source range as a Markdown brief")
    candidate.add_argument("--with-prior-attempt", action="store_true",
                           help="Move the captured prior attempt into a separate historical field")
    args = parser.parse_args()
    if args.include_scoped_control and not args.with_verification_range:
        parser.error("--include-scoped-control requires --with-verification-range")
    if args.range_control and not args.with_verification_action:
        parser.error("--range-control requires --with-verification-action")
    if args.verify_brief_order_only and not args.baseline_binary:
        parser.error("--verify-brief-order-only requires --baseline-binary")
    args.binary = args.binary.resolve(strict=True)
    if args.baseline_binary:
        args.baseline_binary = args.baseline_binary.resolve(strict=True)
    args.fixtures = args.fixtures.resolve(strict=True)
    args.out = args.out.resolve()
    args.out.mkdir(mode=0o700)
    with ((args.out / "metrics.jsonl").open("x") as progress,
          (args.out / "sessions.jsonl").open("x") as sessions_log):
        run(args, progress, sessions_log)


if __name__ == "__main__":
    main()
