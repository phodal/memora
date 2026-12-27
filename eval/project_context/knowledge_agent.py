"""Compare actual local agent decisions with full and compact knowledge recall."""
import argparse
import csv
from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
import re
import sys
import time

from adr_recall import MANIFEST, checkout
from adr_clause_citations import control as citation_control, project as project_citations
from adr_verification_windows import project as project_windows
from agent_continuity import parse_object
from local_agent import Workspace, agent
from protocol import server

PROMPT = (
    "Find the accepted architecture decision record that directly answers the question below. "
    "Use project_knowledge to find candidates. Verify the actual decision and its status using "
    "the repository tools. Return a JSON object with keys status, path, and quote. "
    "Use status accepted when there is an applicable accepted record and give the relative path "
    "and an exact full line from its decision text. When you only find a proposed, superseded, "
    "or deprecated decision for this question, use status inactive and give its path and the "
    "exact full line declaring its status. Use status unknown and empty strings if unverified. "
    "Question: "
)


def decision_locators(pack):
    """Project Markdown decisions to source locations without changing selection."""
    for finding in pack["findings"]:
        refs = finding["source_refs"]
        if finding["kind"] == "decision" and refs and all(
            isinstance(ref, dict) and isinstance(ref.get("line"), int)
            and ref.get("path", "").casefold().endswith(".md") for ref in refs
        ):
            finding.pop("statement", None)
    while True:
        serialized = json.dumps(pack, ensure_ascii=False, separators=(",", ":"))
        size = len(serialized.encode())
        if size == pack["budget"]["used_bytes"]:
            return serialized
        pack["budget"]["used_bytes"] = size


def matching_read_lines(path, quote, reads):
    if not quote:
        return
    for read_path, result in reads:
        if read_path != path:
            continue
        for record in result.splitlines():
            line = re.fullmatch(r"(\d+): (.*)", record)
            if line is not None and line[2].strip() == quote:
                yield int(line[1])


def score(case, answer, reads, valid, source_lines):
    path = answer.get("path")
    status = answer.get("status")
    quote = answer.get("quote")
    if not all(isinstance(value, str) for value in (path, status, quote)):
        result = dict(passed=0, labeled_path=0, evidence_verified=0, full_line_verified=0,
                      full_line_passed=0, inactive_claimed_accepted=0)
        result["scoped_quote_passed"] = 0 if "quote_lines" in case else ""
        return result
    no_current = not case["current"]
    expected = case["inactive"] if no_current else case["current"]
    quote = quote.strip()
    verified = bool(quote and any(
        re.sub(r"^\d+: ", "", line).strip() == quote
        for read_path, result in reads if read_path == path for line in result.splitlines()
    ))
    exact_lines = set()
    if verified and path in expected:
        current = source_lines(path)
        exact_lines = {number for number in matching_read_lines(path, quote, reads)
                       if 1 <= number <= len(current) and current[number - 1].strip() == quote}
    if no_current:
        supports_status = bool(re.search(r"\b(proposed|superseded|deprecated|rejected|withdrawn|draft)\b",
                                         quote, re.I))
    else:
        supports_status = not quote.startswith(("#", "---")) and bool(re.search(r"[A-Za-z].*\s", quote))
        supports_status &= not bool(re.match(r"[^a-z]*status\s*:", quote, re.I))
    passed = int(valid and verified and supports_status and path in expected
                 and status == ("inactive" if no_current else "accepted"))
    result = dict(
        passed=passed,
        labeled_path=int(path in expected),
        evidence_verified=int(verified),
        full_line_verified=int(bool(exact_lines)),
        full_line_passed=int(passed and bool(exact_lines)),
        inactive_claimed_accepted=int(path in case["inactive"] and status == "accepted"),
    )
    result["scoped_quote_passed"] = ""
    if "quote_lines" in case:
        first, last = case["quote_lines"]
        result["scoped_quote_passed"] = int(passed and path == case["clause"][0]
                                            and any(first <= line <= last for line in exact_lines))
    return result


def status_seen(case, reads, source_lines):
    if "status_line" not in case:
        return ""
    path, _ = case["clause"]
    lines = case["status_line"]
    if isinstance(lines, int):
        lines = [lines]
    source = source_lines(path)
    return int(any(line in matching_read_lines(path, source[line - 1].strip(), reads)
                   for line in lines))


def runs(args, entry, digest, seen_sessions):
    root = args.out / entry["name"]
    root.mkdir()
    repo = root / "repo"
    checkout(entry, repo, args.fixtures)
    workspace = Workspace(repo)
    with ExitStack() as stack:
        calls = {}
        for binary in dict.fromkeys((args.binary, args.baseline_binary or args.binary)):
            index = len(calls)
            db, home = root / f"knowledge-{index}.sqlite", root / f"home-{index}"
            with server(binary, repo, db, home, "--pin-tool", "knowledge.build", code=False) as call:
                call("knowledge.build")
            calls[binary] = stack.enter_context(
                server(binary, repo, db, home, "--memory-only", code=False)
            )
        for i, case in enumerate(entry["cases"]):
            cached_packs = {}
            if args.baseline_binary:
                cap = args.equal_budget or 5120
                order = [("baseline", cap, args.baseline_binary), ("candidate", cap, args.binary)]
            elif args.equal_budget:
                order = [(mode, args.equal_budget, args.binary) for mode in ("full", "compact")]
            else:
                order = [("full", 8192, args.binary), ("compact", 5120, args.binary)]
            if i % 2:
                order.reverse()
            for mode, cap, binary in order:
                reads = []
                latency = []
                windows = []

                def recall():
                    if (args.verification_windows or args.clause_citations) and binary in cached_packs:
                        result, size, elapsed = cached_packs[binary]
                    else:
                        options = {"compact": True} if mode != "full" else {}
                        retrieval_cap = cap - args.citation_reserve if args.clause_citations else cap
                        start = time.monotonic()
                        result, size = calls[binary](
                            "knowledge.recall", query=case["query"], budget=retrieval_cap, **options
                        )
                        elapsed = (time.monotonic() - start) * 1000
                        if args.verification_windows or args.clause_citations:
                            cached_packs[binary] = (result, size, elapsed)
                    latency.append(elapsed)
                    assert result["budget"]["used_bytes"] == size <= cap
                    if args.clause_citations:
                        if mode == "baseline":
                            return citation_control(result, cap)
                        projected, delivered = project_citations(result, case["query"], workspace.lines, cap)
                        windows[:] = delivered
                        return projected
                    if args.verification_windows and (mode == "candidate" or args.verify_in_both_arms):
                        projected, delivered = project_windows(
                            result, workspace.lines, cap,
                            native_actions=args.native_verification_actions,
                            document_locators=args.document_decision_locators and mode == "candidate",
                        )
                        windows[:] = delivered
                        return projected
                    if args.decision_locators and mode == "candidate":
                        projected = decision_locators(result)
                        assert len(projected.encode()) <= size
                        return projected
                    return json.dumps(result, ensure_ascii=False, separators=(",", ":"))

                prompt = PROMPT
                if args.native_verification_actions:
                    # The same prompt is used with and without the supplied actions.
                    prompt = prompt.replace(
                        "Question: ",
                        "Use Read to verify the candidate status and decision. If a source check "
                        "gives Read arguments, use the matching check to locate those two parts. "
                        "Copy one complete numbered decision line without its number. Question: ",
                    )
                    assert prompt != PROMPT
                start = time.monotonic()
                with (root / f"{case['id']}-{mode}.events").open("x") as stream:
                    response, session, _, stats = agent(
                        repo, args.port, args.model, prompt + case["query"], stream, recall,
                        context_tool="project_knowledge",
                        context_description="Retrieve applicable evidence for the current project question.",
                        read_observer=lambda path, text: reads.append((path, text)),
                        complete_read_lines=args.complete_read_lines,
                    )
                assert session not in seen_sessions
                seen_sessions.add(session)
                outcomes = score(case, parse_object(response), reads, stats["valid"], workspace.lines)
                status_read = status_seen(case, reads, workspace.lines)
                paired_verified = "" if status_read == "" else int(
                    status_read and outcomes["scoped_quote_passed"]
                )
                target_window = ""
                if "quote_lines" in case:
                    first, last = case["quote_lines"]
                    target_window = int(any(check["path"] == case["clause"][0]
                                            and check["decision_start"] <= last
                                            and check["decision_end"] >= first for check in windows))
                result = dict(
                    repo=entry["name"], language=entry["language"], head=entry["head"],
                    manifest_sha256=digest, case=case["id"], mode=mode, budget=cap,
                    **outcomes, status_read=status_read, status_and_scoped_quote=paired_verified,
                    decision_windows=len(windows), target_window=target_window,
                    seconds=round(time.monotonic() - start, 3),
                    knowledge_ms=round(sum(latency), 2), read_calls=len(reads), **stats,
                )
                if args.clause_citations:
                    labels = case.get("answer_evidence", {})
                    decision_lines = labels.get("decision_lines")
                    result["citation_target_delivered"] = "" if not decision_lines else int(any(
                        check["path"] == labels["path"]
                        and decision_lines[0] <= check["decision_line"] <= decision_lines[1]
                        for check in windows
                    ))
                print(case["id"], mode, result["passed"], result["tool_bytes"], file=sys.stderr, flush=True)
                yield result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/debug/memora"))
    parser.add_argument("--baseline-binary", type=Path,
                        help="Compare two retrieval implementations at the same compact response budget")
    parser.add_argument("--equal-budget", type=int,
                        help="Use the same byte cap for the full and compact formats")
    parser.add_argument("--decision-locators", action="store_true",
                        help="Omit Markdown decision excerpts in the candidate arm")
    parser.add_argument("--verification-windows", action="store_true",
                        help="Add status and excerpt ranges to the same compact reply in the candidate arm")
    parser.add_argument("--native-verification-actions", action="store_true",
                        help="Express the projected windows as native Read arguments")
    parser.add_argument("--verify-in-both-arms", action="store_true",
                        help="Apply the same native action projection when comparing different indexes")
    parser.add_argument("--document-decision-locators", action="store_true",
                        help="Locate a unique explicit decision in a retrieved document as a fallback")
    parser.add_argument("--complete-read-lines", action="store_true",
                        help="Return complete native Read lines within a byte cap in both arms")
    parser.add_argument("--clause-citations", action="store_true",
                        help="Offer a single exact decision line per selected document in the candidate arm")
    parser.add_argument("--citation-reserve", type=int,
                        help="Reserve this many bytes in the shared budget in a clause citation comparison")
    parser.add_argument("--fixtures", type=Path, required=True)
    parser.add_argument("--manifest", type=Path, action="append")
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--model", required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    if args.equal_budget is not None and not 1024 <= args.equal_budget <= 65536:
        parser.error("--equal-budget expects 1024–65536 bytes")
    if args.decision_locators and not args.baseline_binary:
        parser.error("--decision-locators requires --baseline-binary")
    args.binary = args.binary.resolve(strict=True)
    if args.baseline_binary:
        args.baseline_binary = args.baseline_binary.resolve(strict=True)
    if args.clause_citations:
        if (not args.equal_budget or args.baseline_binary != args.binary
                or args.verification_windows or args.decision_locators):
            parser.error("--clause-citations requires the same explicit paired binary and budget, "
                         "with no other projection")
        if args.citation_reserve is None or not 0 <= args.citation_reserve <= args.equal_budget - 1024:
            parser.error("--citation-reserve must leave at least 1024 bytes for shared retrieval")
    elif args.citation_reserve is not None:
        parser.error("--citation-reserve requires --clause-citations")
    if args.native_verification_actions and not args.verification_windows:
        parser.error("--native-verification-actions requires --verification-windows")
    if args.document_decision_locators and (
        not args.verify_in_both_arms or args.binary != args.baseline_binary
    ):
        parser.error("--document-decision-locators requires --verify-in-both-arms and the same binary")
    if args.verify_in_both_arms and not args.native_verification_actions:
        parser.error("--verify-in-both-arms requires --native-verification-actions")
    if args.verification_windows and (
        not args.baseline_binary or args.decision_locators
        or (not args.verify_in_both_arms and args.baseline_binary != args.binary)
    ):
        parser.error("--verification-windows requires paired binaries, no other projection, "
                     "and the same binary unless --verify-in-both-arms")
    args.fixtures = args.fixtures.resolve(strict=True)
    args.out = args.out.resolve()
    args.out.mkdir(mode=0o700)
    writer = None
    seen_sessions = set()
    for manifest in args.manifest or [MANIFEST]:
        contents = manifest.read_bytes()
        digest = hashlib.sha256(contents).hexdigest()
        for entry in json.loads(contents):
            for row in runs(args, entry, digest, seen_sessions):
                if writer is None:
                    writer = csv.DictWriter(sys.stdout, row.keys(), delimiter="\t", lineterminator="\n")
                    writer.writeheader()
                writer.writerow(row)
                sys.stdout.flush()


if __name__ == "__main__":
    main()
