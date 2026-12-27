"""Measure source-level recall of public Markdown ADRs through MCP."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time

from adr_verification_windows import project
from local_agent import Workspace
from protocol import git, server

MANIFEST = Path(__file__).with_name("adr-recall-cases.json")


def canonical_ref(source):
    if isinstance(source, dict):
        assert set(source) == {"path", "line"}
        return f"doc:{source['path']}:{source['line']}"
    return source


def compact_projection_bytes(result):
    """Estimate removing exact duplicate findings and evidence at fixed selection."""
    findings = result["findings"]
    domain = [finding for finding in findings if finding["kind"] != "code_symbol"]
    compact = dict(result)
    if compact["domain_context"] == domain:
        del compact["domain_context"]
    supplied = {
        (source, row["statement"], row["modality"], row["grounding"])
        for row in findings for source in row["source_refs"]
    }
    evidence = compact["evidence"]
    compact["evidence"] = [
        item for item in evidence
        if (item["source"], item["excerpt"], item["modality"], item["grounding"]) not in supplied
    ]
    # Charge the actual number of repeated bytes at the same JSON spacing as
    # the original. The remaining wire can still carry every returned source.
    wire_size = lambda value: len(json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode())
    return wire_size(result) - wire_size(compact)


def checkout(entry, project, fixtures):
    if fixtures:
        shutil.copytree(fixtures / entry["name"], project, symlinks=True)
    else:
        project.mkdir()
        git(project, "init", "--quiet")
        git(project, "fetch", "--quiet", "--depth", "1",
            f"https://github.com/{entry['upstream']}.git", entry["head"])
        git(project, "checkout", "--quiet", "--detach", "FETCH_HEAD")
    assert git(project, "rev-parse", "HEAD") == entry["head"]
    assert git(project, "rev-parse", "HEAD^{tree}") == entry["tree"]
    require_pinned_worktree(project)


def require_pinned_worktree(project):
    # A pinned commit can store bytes that its own text attributes would
    # normalize if staged again. Git then reports a modification immediately
    # after checkout. Accept this only when the worktree still has exactly the
    # bytes Git committed, with no staged or untracked changes.
    status = subprocess.check_output(
        ["git", "status", "--porcelain", "-z", "--untracked-files=all"], cwd=project
    )
    for item in status.split(b"\0")[:-1]:
        assert item.startswith(b" M "), f"non-pinned worktree status: {item!r}"
        path = Path(item[3:].decode("utf-8"))
        file = project / path
        assert file.is_file() and not file.is_symlink(), f"non-regular checkout path: {path}"
        assert not git(project, "diff", "--summary", "--", str(path)), f"mode changed: {path}"
        committed = subprocess.check_output(["git", "show", f"HEAD:{path.as_posix()}"], cwd=project)
        assert file.read_bytes() == committed, f"worktree differs from pinned blob: {path}"


def decision_body_metrics(case, pack, source_lines, budget, *, document_locators=False):
    result = {}
    scoped = {"clause", "quote_lines", "status_line"} <= case.keys()
    checks = []
    if (scoped or document_locators) and pack["schema_version"] == "memora.context-pack-compact/v1":
        candidate_wire, checks = project(pack, source_lines, budget, native_actions=True,
                                         document_locators=document_locators)
        baseline_checks = []
        if document_locators:
            baseline_wire, baseline_checks = project(pack, source_lines, budget, native_actions=True)
            result["candidate_projection_bytes"] = len(candidate_wire.encode())
            result["baseline_projection_bytes"] = len(baseline_wire.encode())
            parsed = json.loads(candidate_wire)
            assert parsed["findings"] == pack["findings"]
            added = {check["path"] for check in checks if check.get("scope") == "document_decision"}
            result["document_locator_count"] = len(added)
            result["document_locator_inactive"] = len(added.intersection(case["inactive"]))
    if not scoped:
        return result
    path = case["clause"][0]
    first, last = case["quote_lines"]
    anchors = [
        int(source.rsplit(":", 1)[1])
        for finding in pack["findings"]
        if finding["kind"] == "decision" and finding["review_state"] == "approved"
        for ref in finding["source_refs"]
        if (source := canonical_ref(ref)).rsplit(":", 1)[0] == f"doc:{path}"
    ]
    result["decision_body_anchor"] = int(any(first <= line <= last for line in anchors))
    if pack["schema_version"] == "memora.context-pack-compact/v1":
        origins = case["status_line"]
        if isinstance(origins, int):
            origins = [origins]
        paired = [check for check in checks if check["path"] == path
                  and check["status_line"] in origins
                  and check["decision_start"] <= last and check["decision_end"] >= first]
        result["decision_body_and_status_actions"] = int(bool(paired))
        if document_locators:
            result["labeled_document_locator"] = int(any(
                check.get("scope") == "document_decision" for check in paired
            ))
            result["baseline_decision_body_and_status_actions"] = int(any(
                check["path"] == path and check["status_line"] in origins
                and check["decision_start"] <= last and check["decision_end"] >= first
                for check in baseline_checks
            ))
    return result


def measure(binary, repo, root, entry, compare_formats=False, diagnose_search=False,
            diagnose_decision_body=False, document_locators=False):
    db, home = root / "knowledge.sqlite", root / "home"
    with server(binary, repo, db, home, "--pin-tool", "knowledge.build", code=False) as call:
        build_info, _ = call("knowledge.build", error=None)
    if isinstance(build_info, str):
        print(f"{entry['name']} cannot build knowledge: {build_info}", file=sys.stderr)
        for case in entry["cases"]:
            yield dict(case=case["id"], build_status="failed",
                       expected_current=len(case["current"]),
                       labeled_inactive=len(case["inactive"]))
        return
    with sqlite3.connect(f"{db.as_uri()}?mode=ro", uri=True) as storage:
        indexed = {row[0] for row in storage.execute(
            "SELECT DISTINCT path FROM knowledge_node WHERE present=1 AND path IS NOT NULL"
        )}
    search_ranks = {}
    if diagnose_search:
        with server(binary, repo, db, home, "--pin-tool", "knowledge.query", code=False) as call:
            for case in entry["cases"]:
                hits, _ = call("knowledge.query", query=case["query"], limit=50)
                first_by_file = list(dict.fromkeys(row["path"] for row in hits if row["path"]))
                search_ranks[case["id"]] = {
                    "raw_search_rank": min((i for i, row in enumerate(hits, 1)
                                            if row["path"] in case["current"]), default=0),
                    "first_hit_per_file_rank": min((i for i, path in enumerate(first_by_file, 1)
                                                    if path in case["current"]), default=0),
                }
    workspace = Workspace(repo) if diagnose_decision_body else None
    with server(binary, repo, db, home, "--memory-only", code=False) as call:
        for case_index, case in enumerate(entry["cases"]):
            current, inactive = set(case["current"]), set(case["inactive"])
            for path in current | inactive:
                assert (repo / path).is_file()
            # Fixed comparison arms. 5 KiB is the nearest KiB to the
            # prior measured 8 KiB projection after removing duplicates.
            variants = [("full", 8192)]
            if compare_formats:
                variants += [("compact", 5120), ("compact", 8192),
                             ("full", 32768), ("compact", 32768)]
                if case_index % 2:
                    variants.reverse()
            responses = {}
            for mode, budget in variants:
                options = {"compact": True} if mode == "compact" else {}
                start = time.monotonic()
                result, size = call("knowledge.recall", query=case["query"], budget=budget, **options)
                elapsed_ms = round((time.monotonic() - start) * 1000, 2)
                assert result["budget"]["used_bytes"] == size <= budget
                if mode == "compact":
                    assert result["schema_version"] == "memora.context-pack-compact/v1"
                    assert "domain_context" not in result
                else:
                    assert result["schema_version"] == "memora.context-pack/v1"
                responses[(mode, budget)] = result
                refs = {source.removeprefix("doc:").rsplit(":", 1)[0]
                        for finding in result["findings"] for ref in finding["source_refs"]
                        if (source := canonical_ref(ref)).startswith("doc:")}
                yield {
                    "case": case["id"], "build_status": "ok", "indexed_current": len(current & indexed),
                    "found_current": len(current & refs),
                    "expected_current": len(current), "delivered_inactive": len(inactive & refs),
                    "labeled_inactive": len(inactive), "other_files": len(refs - current - inactive),
                    "bytes": size,
                    "duplicate_bytes": compact_projection_bytes(result) if mode == "full" else 0,
                    "sources": ",".join(sorted(refs)),
                    **search_ranks.get(case["id"], {}),
                    **(decision_body_metrics(case, result, workspace.lines, budget,
                                             document_locators=document_locators)
                       if workspace is not None else {}),
                    **({"mode": mode, "budget": budget, "elapsed_ms": elapsed_ms,
                       "findings": len(result["findings"]), "truncated": int(result["budget"]["truncated"])}
                       if compare_formats else {}),
                }
            if compare_formats:
                full, compact = (responses[(mode, 32768)] for mode in ("full", "compact"))
                if not full["budget"]["truncated"] and not compact["budget"]["truncated"]:
                    compact["findings"] = [
                        dict(item, source_refs=[canonical_ref(ref) for ref in item["source_refs"]])
                        for item in compact["findings"]
                    ]
                    compact["evidence"] = [
                        dict(item, source=canonical_ref(item["source"])) for item in compact["evidence"]
                    ]
                    for section in ("findings", "paths", "coverage", "grounding", "drift",
                                    "memory_context", "code_context", "safety"):
                        assert full.get(section) == compact.get(section), (case["id"], section)
                    supplied = {
                        (source, row["statement"], row["modality"], row["grounding"])
                        for row in compact["findings"] for source in row["source_refs"]
                    }
                    for item in full["evidence"]:
                        assert item in compact["evidence"] or (
                            item["source"], item["excerpt"], item["modality"], item["grounding"],
                        ) in supplied, (case["id"], item["source"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/debug/memora"))
    parser.add_argument("--fixtures", type=Path)
    parser.add_argument("--manifest", type=Path, default=MANIFEST)
    parser.add_argument("--compare-formats", action="store_true")
    parser.add_argument("--diagnose-search", action="store_true")
    parser.add_argument("--diagnose-decision-body", action="store_true",
                        help="Score body anchors and paired source checks on labeled decisions")
    parser.add_argument("--document-decision-locators", action="store_true",
                        help="Include the fallback for the decision body diagnostics")
    args = parser.parse_args()
    if args.document_decision_locators and not args.diagnose_decision_body:
        parser.error("--document-decision-locators requires --diagnose-decision-body")
    binary = args.binary.resolve(strict=True)
    encoded = args.manifest.read_bytes()
    digest = hashlib.sha256(encoded).hexdigest()
    fields = [
        "repo", "language", "head", "manifest_sha256", "case", "indexed_current", "found_current",
        "expected_current", "delivered_inactive", "labeled_inactive", "other_files", "bytes", "sources",
        "build_status", "duplicate_bytes",
    ]
    if args.compare_formats:
        fields += ["mode", "budget", "elapsed_ms", "findings", "truncated"]
    if args.diagnose_search:
        fields += ["raw_search_rank", "first_hit_per_file_rank"]
    if args.diagnose_decision_body:
        fields += ["decision_body_anchor", "decision_body_and_status_actions"]
    if args.document_decision_locators:
        fields += ["labeled_document_locator", "document_locator_count", "document_locator_inactive",
                   "baseline_decision_body_and_status_actions", "baseline_projection_bytes",
                   "candidate_projection_bytes"]
    writer = csv.DictWriter(sys.stdout, delimiter="\t", lineterminator="\n", fieldnames=fields)
    writer.writeheader()
    for entry in json.loads(encoded):
        with tempfile.TemporaryDirectory(prefix="memora-adr-recall-") as directory:
            root = Path(directory).resolve()
            repo = root / "repo"
            checkout(entry, repo, args.fixtures)
            base = dict(repo=entry["name"], language=entry["language"], head=entry["head"],
                        manifest_sha256=digest)
            for row in measure(binary, repo, root, entry, args.compare_formats, args.diagnose_search,
                               args.diagnose_decision_body, args.document_decision_locators):
                writer.writerow(dict(**base, **row))
    sys.stdout.flush()


if __name__ == "__main__":
    main()
