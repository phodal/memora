"""Verify bounded ADR clause delivery and invalidation through stdio."""
import argparse
import csv
import json
from pathlib import Path
import sys
import tempfile

from adr_recall import canonical_ref, checkout
from protocol import init_repo, server


def refs(pack):
    return {(ref["path"], ref["line"])
            for finding in pack["findings"] for ref in finding["source_refs"]
            if isinstance(ref, dict) and isinstance(ref.get("line"), int)}


def check(binary, root):
    repo = root / "repo"
    prior = "docs/adr/001-snapshot.md"
    successor = "docs/adr/002-retention.md"
    source = (
        "# Snapshot pipeline\n\n"
        "Status: Accepted; decision 2 is superseded by [two](002-retention.md)\n\n"
        "## Decision\n\n"
        "1. **Replica replay.** Test recovery on an isolated replica.\n"
        "2. **Snapshot duration.** Retain artifacts for one hour.\n"
        "3. **Readback digest.** Compare the digest after the readback.\n"
    )
    init_repo(repo, {
        prior: source,
        successor: "# Snapshot duration\n\nStatus: Accepted\n\n## Decision\n\n"
                   "Retain artifacts for one week.\n",
    })
    db, home = root / "index.sqlite", root / "home"
    with server(binary, repo, db, home, "--pin-tool", "knowledge.build", code=False) as build:
        build("knowledge.build")
        with server(binary, repo, db, home, "--memory-only", code=False) as call:
            def recall(query, *, compact=True):
                pack, size = call("knowledge.recall", query=query, budget=32768, compact=compact)
                assert pack["budget"]["used_bytes"] == size <= 32768
                return pack

            def has_prior(pack):
                return any(path == prior for path, _ in refs(pack))

            for compact in (False, True):
                pack = recall("replica replay and readback digest", compact=compact)
                if compact:
                    assert {line for path, line in refs(pack) if path == prior} == {7, 9}, pack
                else:
                    assert any(f"doc:{prior}:7" in f["source_refs"] for f in pack["findings"]), pack
                assert "one hour" not in str(pack)

            pack = recall("snapshot duration artifacts retention")
            assert any(path == successor for path, _ in refs(pack))
            assert "one hour" not in str(pack)
            assert (prior, 8) not in refs(pack)

            # A newly withdrawn source cannot authorize stale index entries.
            (repo / prior).write_text(source.replace("Accepted;", "Withdrawn;"))
            assert not has_prior(recall("replica replay and readback digest"))
            build("knowledge.build")
            assert not has_prior(recall("replica replay and readback digest"))

            (repo / prior).write_text(source.replace("decision 2", "the snapshot duration"))
            build("knowledge.build")
            assert not has_prior(recall("replica replay and readback digest"))


def replay(binary, manifest, fixtures):
    writer = csv.DictWriter(sys.stdout, delimiter="\t", lineterminator="\n", fieldnames=(
        "repo", "case", "cap", "exact_clause", "current_source", "invalidated_clause", "bytes",
    ))
    writer.writeheader()
    for entry in json.loads(manifest.read_bytes()):
        with tempfile.TemporaryDirectory(prefix="memora-clause-public-") as directory:
            root = Path(directory).resolve()
            repo, db, home = root / "repo", root / "index.sqlite", root / "home"
            checkout(entry, repo, fixtures)
            with server(binary, repo, db, home, "--pin-tool", "knowledge.build", code=False) as build:
                build("knowledge.build")
            with server(binary, repo, db, home, "--memory-only", code=False) as call:
                for case in entry["cases"]:
                    for budget in (5120, 8192, 32768):
                        pack, size = call("knowledge.recall", query=case["query"], budget=budget,
                                          compact=True)
                        assert size == pack["budget"]["used_bytes"] <= budget
                        sources = refs(pack)
                        writer.writerow(dict(
                            repo=entry["name"], case=case["id"], cap=budget,
                            exact_clause=int(tuple(case["clause"]) in sources),
                            current_source=int(any(path in case["current"] for path, _ in sources)),
                            invalidated_clause=int(tuple(case["invalidated_clause"]) in sources or
                                any(case["invalidated_marker"].casefold() in finding["statement"].casefold()
                                    for finding in pack["findings"] if finding.get("statement"))),
                            bytes=size,
                        ))


def check_scoped_history(binary, root):
    repo = root / "repo"
    original = "docs/architecture/014-file-delivery.md"
    replacement = "docs/architecture/021-delivery-retention.md"
    scope = (
        "# File delivery contract\n\n"
        "Status: Partially superseded by Decision 21\n\n"
        "## Status history\n\n"
        "- Accepted.\n"
        "- Partially superseded by Decision 21: in clause 2, change the expiry.\n"
        "  All other clauses remain unchanged.\n\n"
        "## Decision outcome\n\n"
        "1. **Delivery receipts track correlation.** Include the request identifier.\n"
        "2. **Delivery expiry is fifteen minutes.** Delete the buffered file.\n"
        "3. **A retry keeps its destination.** Reuse the same destination.\n\n"
        "## Consequences\n\n"
        "Receipts can be used for later reconciliation.\n"
    )
    init_repo(repo, {original: scope, replacement: (
        "# Delivery expiry\n\nStatus: Accepted\n\n## Decision\n\n"
        "Expire buffered file delivery after forty minutes.\n"
    )})
    db, home = root / "index.sqlite", root / "home"
    pins = ("--pin-tool", "knowledge.build", "--pin-tool", "knowledge.query",
            "--pin-tool", "knowledge.recall", "--pin-tool", "code.task")
    with server(binary, repo, db, home, *pins) as call:
        def recall(query, compact, forbidden="fifteen minutes"):
            pack, count = call("knowledge.recall", query=query, budget=8192, compact=compact)
            assert count == pack["budget"]["used_bytes"] <= 8192
            assert forbidden not in json.dumps(pack)
            return {canonical_ref(ref) for item in pack["findings"] for ref in item["source_refs"]}

        query = "file delivery receipts correlation request identifier"
        call("knowledge.build")
        for compact in (True, False):
            assert f"doc:{original}:13" in recall(query, compact)
            assert any(ref.startswith(f"doc:{replacement}:")
                       for ref in recall("file delivery expiry buffered minutes", compact))
            task, _ = call("code.task", query=query, lexical=True, sources=["knowledge"],
                           budget_bytes=8192, budget_tokens=2048, locations_only=compact)
            assert "Delivery receipts track correlation." in json.dumps(task)
            assert "fifteen minutes" not in json.dumps(task)

        for modified, forbidden in (
            (scope.replace("All other clauses remain unchanged.", "The other decisions need review."),
             "fifteen minutes"),
            (scope.replace("in clause 2,", "in clause 1,"), "Delivery receipts track correlation."),
            (scope.replace("Status: Partially superseded by Decision 21", "Status: Withdrawn"),
             "fifteen minutes"),
        ):
            (repo / original).write_text(modified)
            assert f"doc:{original}:13" not in recall(query, True, forbidden)
            call("knowledge.build")
            assert f"doc:{original}:13" not in recall(query, False, forbidden)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--manifest", type=Path)
    parser.add_argument("--fixtures", type=Path)
    parser.add_argument("--scoped-history", action="store_true")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    if args.manifest:
        replay(binary, args.manifest, args.fixtures)
    else:
        with tempfile.TemporaryDirectory(prefix="memora-clause-protocol-") as tmp:
            verify = check_scoped_history if args.scoped_history else check
            verify(binary, Path(tmp).resolve())
        print("scoped decision protocol passed")
