"""Audit sealed evidence, locator coverage, native verification and final citations."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
from subprocess import check_output
import sys

from audit_continuity_stages import inspect, matches, verification_locator
from protocol import git


MODES = {"exact_text", "coordinate"}


def source_line(repo, revision, tree, path, line):
    if git(repo, "--no-replace-objects", "rev-parse", f"{revision}^{{tree}}") != tree:
        raise ValueError(f"pinned tree does not match {revision}")
    blob = check_output(["git", "--no-replace-objects", "cat-file", "blob", f"{revision}:{path}"], cwd=repo)
    return blob.decode("utf-8").splitlines()[line - 1]


def audit(manifest, results, run):
    frozen = manifest.read_bytes()
    digest = hashlib.sha256(frozen).hexdigest()
    cases = {case["id"]: case for case in json.loads(frozen)}
    with results.open() as stream:
        rows = list(csv.DictReader(stream, delimiter="\t"))
    stages = {(row["scenario"], row["mode"]) for row in rows}
    scenarios = {scenario for scenario, _ in stages}
    if not rows or len(rows) != len(stages) or stages != {(s, m) for s in scenarios for m in MODES}:
        raise ValueError("missing or duplicate paired results")
    with (run / "sessions.tsv").open() as stream:
        ledger = list(csv.reader(stream, delimiter="\t"))
    identities = {session for _, _, session, _ in ledger}
    visits = {(scenario, stage, revision) for scenario, stage, _, revision in ledger}
    expected = {(s, mode, cases[s]["after"]) for s, mode in stages}
    expected.update((s, "predecessor", cases[s]["before"]) for s in scenarios)
    if "" in identities or len(ledger) != len(identities) or len(ledger) != len(visits) or visits != expected:
        raise ValueError("expected one distinct predecessor and two successors per timeline")

    for row in rows:
        scenario, mode = row["scenario"], row["mode"]
        case = cases[scenario]
        if (row["manifest_sha256"], row["before"], row["after"]) != (digest, case["before"], case["after"]):
            raise ValueError(f"result pins do not match the manifest for {scenario}")
        folder = run / scenario
        old_path, target_path = case["old_path"], case["new_path"]
        old_line, target_line = case["old_line"], case["new_line"]
        repo = folder / "repo"
        old = source_line(repo, case["before"], case["before_tree"], old_path, old_line)
        current = source_line(repo, case["after"], case["after_tree"], target_path, target_line)
        answer, resume, steps, read_path, read_line = inspect(
            folder / f"{mode}.events", target_path, target_line, current, exact_read_bytes=True)
        source = resume.get("previous_session", {}).get("source_observation", {})
        exact_history = matches(source, "path", old_path) and matches(source, "observed_line", old.strip())
        sealed = (exact_history and source.get("provenance") == "historical_read"
                  and source.get("source_commit") == case["before"] and source.get("start_line") == old_line)
        locator = verification_locator(resume) or {}
        covered = (locator.get("path") == target_path
                   and locator["start"] <= target_line < locator["start"] + locator["count"])
        final_path = matches(answer, "current_path", target_path)
        final_line = matches(answer, "current_line", current.strip())
        if (int(sealed), int(covered), int(read_line), int(final_path)) != tuple(
            int(row[key]) for key in ("sealed_target", "hint_target", "native_current", "current_path")
        ):
            raise ValueError(f"trace and summary disagree for {scenario}/{mode}")
        yield dict(
            scenario=scenario, mode=mode, sealed_history=int(sealed),
            historical_source_recovered=int(matches(answer, "path", old_path)
                                            and matches(answer, "observed_line", old.strip())),
            correct_locator=int(covered), stopped_after_resume=int(steps == ["resume"]),
            any_native_tool=int(any(t in {"Glob", "Grep", "Read"} for t in steps)),
            current_file_read=int(read_path), current_range_read=int(read_line),
            final_current_path=int(final_path), final_current_line=int(final_line),
            grounded_current_answer=int(read_line and final_path and final_line),
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--results", type=Path, required=True)
    parser.add_argument("--run", type=Path, required=True)
    args = parser.parse_args()
    rows = list(audit(args.manifest, args.results, args.run))
    writer = csv.DictWriter(sys.stdout, rows[0].keys(), delimiter="\t", lineterminator="\n")
    writer.writeheader()
    writer.writerows(rows)


if __name__ == "__main__":
    main()
