"""Replay bounded clause citations against frozen knowledge recall responses."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import sys
import tempfile
from unicodedata import normalize

from adr_clause_citations import control, project
from adr_recall import checkout
from local_agent import Workspace
from protocol import server


def historical_claim(pack, source_lines, evidence):
    """Check a frozen retired clause independently of whole-file source recall."""
    def folded(text):
        return " ".join(normalize("NFKC", text).casefold().split())

    path = evidence["path"]
    first, last = evidence["lines"]
    lines = source_lines(path)
    assert 1 <= first <= last <= len(lines)
    claim = folded(evidence["retired_text"])
    assert claim and claim in folded(" ".join(lines[first - 1:last]))
    return sum(
        finding["kind"] == "decision" and finding["review_state"] == "approved"
        and claim in folded(finding.get("statement", ""))
        and any(isinstance(ref, dict) and ref["path"] == path for ref in finding["source_refs"])
        for finding in pack["findings"]
    )


def replay(binary, root, entry, fixtures, outer, reserve):
    repo = root / "repo"
    checkout(entry, repo, fixtures)
    workspace = Workspace(repo)
    db, home = root / "knowledge.sqlite", root / "home"
    with server(binary, repo, db, home, "--pin-tool", "knowledge.build", code=False) as call:
        call("knowledge.build")
    with server(binary, repo, db, home, "--memory-only", code=False) as call:
        for row in entry["cases"]:
            for room in reserve:
                pack, size = call("knowledge.recall", query=row["query"], budget=outer - room,
                                  compact=True)
                assert size == pack["budget"]["used_bytes"] <= outer - room
                baseline = control(pack, outer)
                candidate, checks = project(pack, row["query"], workspace.lines, outer)
                plain = json.loads(baseline)
                projected = json.loads(candidate)
                assert projected.pop("source_checks", []) == checks
                assert plain.pop("budget")["used_bytes"] == len(baseline.encode()) <= outer
                assert projected.pop("budget")["used_bytes"] == len(candidate.encode()) <= outer
                assert projected == plain
                findings = {ref["path"] for finding in plain["findings"]
                            for ref in finding["source_refs"] if isinstance(ref, dict)}
                assert len({c["path"] for c in checks}) == len(checks)
                for check in checks:
                    src = workspace.lines(check["path"])
                    assert src[check["decision_line"] - 1] == check["exact_line"]
                    assert check["path"] in findings
                current, inactive = set(row["current"]), set(row["inactive"])
                evidence = row["answer_evidence"]
                target = evidence.get("decision_lines")
                offered = [c for c in checks if c["path"] == evidence["path"]]
                historic = row.get("historical_evidence")
                yield dict(repo=entry["name"], case=row["id"], head=entry["head"],
                           reserve=room, baseline_bytes=len(baseline.encode()),
                           projected_bytes=len(candidate.encode()), checks=len(checks),
                           current_recalled=len(findings & current), inactive_recalled=len(findings & inactive),
                           checked_inactive=sum(c["path"] in inactive for c in checks),
                           target_path_checked=int(bool(offered)),
                           labeled_clause_checked="" if not target else int(any(
                               target[0] <= c["decision_line"] <= target[1] for c in offered)),
                           labeled_status_checked=int(any(c["status_line"] == evidence["status_line"]
                                                          for c in offered)),
                           approved_retired_claims="" if not historic else historical_claim(
                               plain, workspace.lines, historic))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--fixtures", type=Path, required=True)
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--budget", type=int, default=8192)
    parser.add_argument("--reserve", action="append", type=int, required=True)
    args = parser.parse_args()
    if any(not 0 <= size <= args.budget - 1024 for size in args.reserve):
        parser.error("--reserve must leave at least 1024 bytes for shared retrieval")
    binary = args.binary.resolve(strict=True)
    manifest = args.manifest.read_bytes()
    digest = hashlib.sha256(manifest).hexdigest()
    writer = None
    for entry in json.loads(manifest):
        with tempfile.TemporaryDirectory(prefix="memora-clause-citation-") as directory:
            for row in replay(binary, Path(directory).resolve(), entry, args.fixtures,
                              args.budget, args.reserve):
                row["manifest_sha256"] = digest
                if writer is None:
                    writer = csv.DictWriter(sys.stdout, row, delimiter="\t", lineterminator="\n")
                    writer.writeheader()
                writer.writerow(row)
                sys.stdout.flush()


if __name__ == "__main__":
    main()
