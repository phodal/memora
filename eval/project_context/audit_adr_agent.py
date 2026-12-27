"""Classify retrieval, source reads and quote failures in saved ADR runs."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import re
import sys

from agent_continuity import parse_object
from adr_verification_windows import DECISION_SECTIONS, HEADING, document, visible


def ref_path(ref):
    if isinstance(ref, dict):
        return ref.get("path")
    if isinstance(ref, str) and ref.startswith("doc:"):
        return ref[4:].rsplit(":", 1)[0]
    return None


def action_key(action):
    args = action.get("arguments", {})
    if (action.get("tool") == "Read" and isinstance(args.get("path"), str)
            and type(args.get("start")) is int and type(args.get("count")) is int):
        return args["path"], args["start"], args["count"]
    return None


def document_read_spans(expected, lines_for, matches):
    status_read = decision_body_read = both = False
    for path in expected.intersection(name for name, _, _ in matches):
        lines = lines_for(path)
        status, _ = document(lines)
        if status is None:
            continue
        observed = {
            n for name, n, value in matches
            if name == path and 1 <= n <= len(lines) and value and lines[n - 1].strip() == value
        }
        found_status = status in observed
        depth = None
        found_body = False
        for number, line in visible(lines):
            if heading := HEADING.fullmatch(line):
                mark = line.lstrip().split(maxsplit=1)[0]
                if heading[1].casefold() in DECISION_SECTIONS:
                    depth = len(mark)
                elif depth and len(mark) <= depth:
                    depth = None
            elif depth and number in observed:
                found_body = True
        status_read |= found_status
        decision_body_read |= found_body
        both |= found_status and found_body
    return dict(document_accepted_status_read=int(status_read),
                document_decision_body_read=int(decision_body_read),
                document_status_and_decision_body_read=int(both))


def annotated_answer(case, response, lines_for, matches):
    """Check labeled source lines without assuming English evidence or status field names."""
    evidence = case["answer_evidence"]
    path = evidence["path"]
    current = bool(case["current"])
    assert path in (case["current"] if current else case["inactive"])
    assert current == ("decision_lines" in evidence)
    status = evidence["status_line"]
    first, last = evidence.get("decision_lines", (status, status))
    lines = lines_for(path)
    assert 1 <= status <= len(lines) and 1 <= first <= last <= len(lines)
    assert lines[status - 1].strip()

    seen = {
        line: text for target, line, text in matches
        if target == path and 1 <= line <= len(lines) and text and text == lines[line - 1].strip()
    }
    observed = {line: text for line, text in seen.items() if first <= line <= last}
    quote = response.get("quote")
    status_seen = status in seen
    verified = (status_seen and response.get("path") == path
                and response.get("status") == ("accepted" if current else "inactive")
                and isinstance(quote, str) and quote.strip() in observed.values())
    return dict(annotated_status_read=int(status_seen), annotated_clause_read=int(bool(observed)) if current else "",
                annotated_answer_verified=int(verified))


def citation_audit(case, citations, response, lines_for, matches):
    evidence = case.get("answer_evidence", {})
    span = evidence.get("decision_lines")
    path = evidence.get("path")
    labeled = [] if not span else [
        (target, status, line, quote) for target, status, line, quote in citations
        if target == path and evidence["status_line"] == status and span[0] <= line <= span[1]
    ]
    native = []
    if labeled:
        source = lines_for(path)
        for target, status, line, quote in labeled:
            if not (1 <= status <= len(source) and 1 <= line <= len(source)
                    and quote == source[line - 1]):
                continue
            if ((target, status, source[status - 1].strip()) in matches
                    and (target, line, quote.strip()) in matches):
                native.append(quote)
    answer = response.get("quote")
    reused = (response.get("path") == path and response.get("status") == "accepted"
              and isinstance(answer, str) and any(q.strip() == answer.strip() for q in native))
    return dict(citations_offered=len(citations), labeled_citation_offered=int(bool(labeled)),
                labeled_citation_natively_verified=int(bool(native)), labeled_citation_reused=int(reused))


def recall_digest(pack):
    core = {key: value for key, value in pack.items() if key not in {"source_checks", "budget"}}
    core["budget"] = {key: value for key, value in pack["budget"].items() if key != "used_bytes"}
    return hashlib.sha256(json.dumps(core, sort_keys=True, ensure_ascii=False).encode()).hexdigest()


def audit(path, expected, root, case=None, *, native_actions=False, document_spans=False,
          clause_citations=False):
    calls = {}
    recalled = set()
    read = set()
    matches = set()
    response = {}
    proposed = set()
    followed = set()
    exact_source_actions = False
    document_actions = set()
    document_target = False
    citations = set()
    recalled_packs = set()
    for line in path.read_text().splitlines():
        event = json.loads(line)
        if event.get("choices"):
            message = event["choices"][0]["message"]
            for call in message.get("tool_calls") or ():
                try:
                    args = json.loads(call["function"]["arguments"])
                except json.JSONDecodeError:
                    continue
                calls[call["id"]] = (call["function"]["name"], args)
            if event["choices"][0]["finish_reason"] == "stop":
                response = parse_object(message.get("content"))
        elif event.get("role") == "tool":
            tool, args = calls.get(event["tool_call_id"], (None, {}))
            if tool == "project_knowledge":
                pack = json.loads(event["content"])
                recalled.update(ref_path(ref) for finding in pack["findings"]
                                for ref in finding["source_refs"])
                if clause_citations:
                    recalled_packs.add(recall_digest(pack))
                    for check in pack.get("source_checks", []):
                        citations.add((check["path"], check["status_line"], check["decision_line"],
                                       check["exact_line"]))
                if native_actions:
                    for check in pack.get("source_checks", []):
                        status = action_key(check.get("verify_status", {}))
                        decision = action_key(check.get("verify_decision", {}))
                        actions = {action for action in (status, decision) if action}
                        proposed.update(actions)
                        document_scope = check.get("scope") == "document_decision"
                        if document_scope:
                            document_actions.update(actions)
                        if (case and {"clause", "quote_lines", "status_line"} <= case.keys()
                                and status and decision and status[0] == decision[0] == case["clause"][0]):
                            statuses = case["status_line"]
                            statuses = [statuses] if isinstance(statuses, int) else statuses
                            first, last = case["quote_lines"]
                            labeled = (status[1] in statuses and decision[1] <= last
                                       and decision[1] + decision[2] > first)
                            exact_source_actions |= labeled
                            document_target |= labeled and document_scope
            if native_actions and tool == "Read":
                request = action_key({"tool": tool, "arguments": args})
                # Credit only a matching request whose result contains numbered source.
                if request in proposed and re.match(r"\d+: ", event["content"]):
                    followed.add(request)
            if tool == "Read" and args.get("path") in expected:
                for line in event["content"].splitlines():
                    parsed = re.fullmatch(r"(\d+): (.*)", line)
                    if parsed is not None:
                        read.add(args["path"])
                        matches.add((args["path"], int(parsed[1]), parsed[2].strip()))
    answer_path = response.get("path")
    quote = response.get("quote")
    quote = quote.strip() if isinstance(quote, str) else ""
    native_matches = [number for path, number, returned in matches
                      if path == answer_path and quote and quote == returned]
    actual_lines = (root / answer_path).read_text().splitlines() if answer_path in expected else []
    exact = any(actual_lines[i - 1].strip() == quote for i in native_matches
                if 1 <= i <= len(actual_lines))
    prefix = any(path == answer_path and len(returned) == 400
                 and 1 <= number <= len(actual_lines) and len(actual_lines[number - 1]) > 400
                 for path, number, returned in matches)
    result = dict(source_recalled=int(bool(recalled & expected)),
                  relevant_native_read=int(bool(read)), labeled_path_in_answer=int(answer_path in expected),
                  quote_matches_native_response=int(bool(native_matches)),
                  quote_matches_full_native_line=int(exact), read_contains_clipped_line=int(prefix))
    if case and "quote_lines" in case:
        target, _ = case["clause"]
        lines = (root / target).read_text().splitlines()
        observed = {
            n for name, n, value in matches
            if name == target and 1 <= n <= len(lines)
            and value and lines[n - 1].strip() == value
        }
        start, end = case["quote_lines"]
        decision_read = any(start <= number <= end for number in observed)
        status = case.get("status_line", [])
        status_read = bool(observed.intersection([status] if isinstance(status, int) else status))
        result.update(scoped_decision_line_read=int(decision_read),
                      labeled_status_line_read=int(status_read),
                      both_scopes_read=int(decision_read and status_read))
    elif case is not None:
        result.update(scoped_decision_line_read="", labeled_status_line_read="", both_scopes_read="")
    if case and "answer_evidence" in case:
        result.update(annotated_answer(
            case, response, lambda name: (root / name).read_text().splitlines(), matches
        ))
    if native_actions:
        result.update(actions_offered=len(proposed), actions_followed=len(followed),
                      both_labeled_actions_offered=int(exact_source_actions),
                      document_action_count=len(document_actions),
                      document_actions_followed=len(followed & document_actions),
                      labeled_document_actions_offered=int(document_target))
    if document_spans:
        result.update(document_read_spans(
            expected, lambda name: (root / name).read_text().splitlines(), matches
        ))
    if clause_citations:
        result.update(citation_audit(
            case or {}, citations, response, lambda name: (root / name).read_text().splitlines(), matches
        ))
        result["core_reply_sha256"] = ",".join(sorted(recalled_packs))
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, action="append", required=True)
    parser.add_argument("--metrics", type=Path, required=True)
    parser.add_argument("--runs", type=Path, required=True)
    parser.add_argument("--scoped", action="store_true",
                        help="Audit exact native decision and status lines separately from the answer")
    parser.add_argument("--native-actions", action="store_true",
                        help="Count which suggested Read requests actually returned source")
    parser.add_argument("--document-read-spans", action="store_true",
                        help="Check whether native responses cover accepted metadata and any decision text")
    parser.add_argument("--clause-citations", action="store_true",
                        help="Audit whether labeled offered clauses were read and reused")
    args = parser.parse_args()
    cases = {
        (repo["name"], case["id"]): case
        for manifest in args.manifest for repo in json.loads(manifest.read_bytes())
        for case in repo["cases"]
    }
    writer = None
    with args.metrics.open() as source:
        for row in csv.DictReader(source, delimiter="\t"):
            repo, case, mode = (row[key] for key in ("repo", "case", "mode"))
            labels = cases[repo, case]
            expected = set(labels["current"] or labels["inactive"])
            data = {"repo": repo, "case": case, "mode": mode, "strict_pass": row["passed"],
                    **audit(args.runs / repo / f"{case}-{mode}.events", expected,
                            args.runs / repo / "repo", labels if args.scoped else None,
                            native_actions=args.native_actions, document_spans=args.document_read_spans,
                            clause_citations=args.clause_citations)}
            if args.scoped:
                for field in ("annotated_status_read", "annotated_clause_read", "annotated_answer_verified"):
                    data.setdefault(field, "")
                if data["annotated_answer_verified"] != "":
                    data["annotated_answer_verified"] &= int(row["valid"])
            if writer is None:
                writer = csv.DictWriter(sys.stdout, data.keys(), delimiter="\t", lineterminator="\n")
                writer.writeheader()
            writer.writerow(data)


if __name__ == "__main__":
    main()
