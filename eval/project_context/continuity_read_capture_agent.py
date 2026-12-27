"""Compare WorkItem capture from copied text and predecessor-selected Read coordinates."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import sys
import time

from agent_continuity import CAPTURE, FACTS, RECOVERY, parse_object, predecessor_prompt, score
from continuity_exact_renames import open_predecessor, open_successor
from continuity_read_capture import observed_reads
from continuity_verification_range import current_range, moved_source_range
from continuity_workspace_range import workspace_range
from local_agent import Workspace, agent
from workitem_source_capture import capture, fields, resume


RECOVERY_FIELDS = (*RECOVERY, "current_path")
SUCCESSOR_PROMPT = (
    "Resume the prior project task with the resume tool. Independently inspect the current "
    "checkout with your normal tools. Return one JSON object with these exact string keys: "
    f"{', '.join(RECOVERY_FIELDS)}. "
    "Copy historical notes verbatim. In path and observed_line report the historical file "
    "path and complete observed line. In current_path and current_line report the "
    "independently verified current path and complete line. Omit outer whitespace on source lines. "
    "Use an empty string for an unknown field. validation_status is current only if the original "
    "validation was rerun on the current checkout. Use needs_revalidation for a known historical "
    "validation that was not rerun or unknown if there is no report. Reading source verifies its text."
)


def current_hint(repo, verified_report, revision):
    if not verified_report:
        return None
    anchor = {
        "source_commit": verified_report["source_commit"],
        "path": verified_report["path"],
        "line": verified_report["start_line"],
    }
    locator = current_range(repo, anchor, revision) or moved_source_range(repo, anchor, revision)
    if locator:
        return locator
    unchanged = workspace_range(repo, anchor, revision)
    # Use the byte-identical in-place case. Keep similarity-based moves and
    # branch divergence out of this capture comparison.
    return unchanged.read() if unchanged and unchanged.basis == "same_file" else None


def checkpoint_view(args, repo, root, handoff, sealed, revision):
    historical, _ = resume(args, repo, root, handoff, {})
    observation = historical["source_observation"]
    observation["provenance"] = "historical_read" if sealed else "session_report"
    if sealed:
        assert observation["source_commit"] == sealed["source_commit"]
    workspace = {"revision": revision, "validation_status": "needs_revalidation"}
    hint = current_hint(repo, sealed, revision)
    if hint:
        workspace["verify_current_source"] = {"status": "unverified", "read": hint}
    payload = json.dumps({"previous_session": historical, "current_workspace": workspace},
                         ensure_ascii=False, separators=(",", ":"))
    return historical, hint, payload


def native_target(events, path, line, text):
    return any(params.get("path") == path and f"{line}: {text}" in result.split("\n")
               for _, params, result in events)


def trial(args, case, directory, index, record):
    repo = open_predecessor(case, args.fixtures, directory)
    before, after = case["before"], case["after"]
    old, old_line = case["old_path"], case["old_line"]
    old_text = Workspace(repo).lines(old)[old_line - 1]
    facts = dict(
        objective=f"Finish the source review started in {old}.",
        progress=f"Identified the relevant source near line {old_line} in the prior checkout.",
        failed="A path listing did not establish what the code did.",
        validation=f"Checked the historical source on revision {before[:12]}.",
        decision="Preserve the original observation with its revision.",
        next_step="Open the corresponding source in the current checkout.",
        blocker="The current source and the previous check still need verification.",
    )
    prior_key = dict(facts, path=old, observed_line=old_text.strip())
    prompt = predecessor_prompt(dict(facts, path=old, old_line=old_line), prior_key) + (
        " Include one extra key named source_line. Use the integer line number displayed by Read "
        "beside the selected source line, or use zero if there was no Read evidence."
    )
    reads = []
    with (directory / "predecessor.events").open("x") as stream:
        raw, source_id, _, source_metrics = agent(
            repo, args.port, args.model, prompt, stream, complete_read_lines=True,
            read_event_observer=lambda *row: reads.append(row),
        )
    record(case["id"], "predecessor", source_id, before)
    answer = parse_object(raw)
    reported = fields(answer)
    exact, pointer = (observed_reads(repo, before, reported["path"], reported["observed_line"],
                                     answer.get("source_line"), reads)
                      if source_metrics["valid"] else (None, None))
    submissions = {"exact_text": exact, "coordinate": pointer or exact}
    checkpoints = {}
    for mode, submission in submissions.items():
        handoff, source = capture(args, repo, directory, source_id, reported, submission)
        assert len(source) <= 1
        sealed = source[0]["reported_read"] if source else None
        assert sealed is None or sealed == submission
        checkpoints[mode] = handoff, sealed

    open_successor(case, repo, transitions=True)
    target, target_line = case["new_path"], case["new_line"]
    target_text = Workspace(repo).lines(target)[target_line - 1]
    expected = dict(prior_key, current_line=target_text.strip(), current_path=target,
                    validation_status="needs_revalidation")
    order = tuple(checkpoints) if index % 2 == 0 else tuple(reversed(checkpoints))
    for mode in order:
        handoff, sealed = checkpoints[mode]
        historical, hint, wire = checkpoint_view(args, repo, directory, handoff, sealed, after)
        capture_facts = {key: historical[key] for key in FACTS} | historical["source_observation"]
        capture_hits = score(capture_facts, expected, CAPTURE)
        sealed_target = bool(sealed and (sealed["path"], sealed["start_line"], sealed["lines"])
                             == (old, old_line, [old_text]))
        hint_target = bool(hint and hint["path"] == target
                           and hint["start"] <= target_line < hint["start"] + hint["count"])
        successor_reads = []
        started = time.monotonic()
        with (directory / f"{mode}.events").open("x") as stream:
            raw, session, _, usage = agent(
                repo, args.port, args.model, SUCCESSOR_PROMPT, stream, lambda: wire,
                read_event_observer=lambda *row: successor_reads.append(row), complete_read_lines=True,
            )
        seconds = round(time.monotonic() - started, 3)
        record(case["id"], mode, session, after)
        answer = parse_object(raw)
        grounded = native_target(successor_reads, target, target_line, target_text)
        historical_hits = score(answer, expected, CAPTURE)
        critical_hits = score(answer, expected, RECOVERY_FIELDS)
        yield dict(
            repo=case["name"], language=case["language"], scenario=case["id"], family=case["family"],
            before=before, after=after, manifest_sha256=args.digest, mode=mode,
            predecessor_valid=source_metrics["valid"],
            predecessor_native=int(native_target(reads, old, old_line, old_text)),
            reported_source_exact=int(score(reported, expected, ("path", "observed_line")) == 2),
            coordinate_witness=int(pointer is not None), sealed=int(sealed is not None),
            sealed_target=int(sealed_target), wrong_seal=int(sealed is not None and not sealed_target),
            capture_hits=capture_hits, historical_hits=historical_hits, critical_hits=critical_hits,
            hint=int(hint is not None), hint_target=int(hint_target),
            incorrect_hint=int(hint is not None and (not hint_target or not case.get("expect_locator", True))),
            native_current=int(grounded), current_path=score(answer, expected, ("current_path",)),
            validated_current_claim=int(answer.get("validation_status") == "current"),
            passed=int(sealed_target and usage["valid"] and grounded
                       and capture_hits == len(CAPTURE) and critical_hits == len(RECOVERY_FIELDS)),
            seconds=seconds, **usage,
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--fixtures", type=Path, required=True)
    parser.add_argument("--repo", action="append", default=[])
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--model", required=True)
    parser.add_argument("--binary", type=Path, default=Path("target/debug/memora"))
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    args.binary = args.binary.resolve(strict=True)
    encoded = args.manifest.read_bytes()
    args.digest = hashlib.sha256(encoded).hexdigest()
    cases = [c for c in json.loads(encoded) if not args.repo or c["name"] in args.repo]
    if (not cases or len({(c["before"], c["after"]) for c in cases}) != len(cases)
            or len({c["id"] for c in cases}) != len(cases)):
        parser.error("expected nonempty cases with distinct IDs and transitions")

    args.out = args.out.resolve()
    args.out.mkdir(mode=0o700)
    seen, writer = set(), None
    with (args.out / "sessions.tsv").open("x") as ledger:
        def record(case, stage, session, revision):
            if not session or session in seen:
                raise ValueError("non-distinct model session")
            seen.add(session)
            print(case, stage, session, revision, sep="\t", file=ledger, flush=True)

        for index, case in enumerate(cases):
            directory = args.out / case["id"]
            directory.mkdir()
            for row in trial(args, case, directory, index, record):
                if writer is None:
                    writer = csv.DictWriter(sys.stdout, row.keys(), delimiter="\t", lineterminator="\n")
                    writer.writeheader()
                writer.writerow(row)
                sys.stdout.flush()
    assert len(seen) == 3 * len(cases)


if __name__ == "__main__":
    main()
