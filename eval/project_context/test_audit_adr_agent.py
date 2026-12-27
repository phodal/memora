import json
from pathlib import Path
import tempfile
import unittest

from audit_adr_agent import annotated_answer, audit, citation_audit, document_read_spans


class ScopedReadAuditTests(unittest.TestCase):
    def test_citation_copied_from_memora_without_native_status_does_not_count(self):
        case = {"answer_evidence": {"path": "adr.md", "status_line": 2, "decision_lines": [4, 4]}}
        lines = ["# Decision", "Status: Accepted", "## Decision", "  - Keep the queue."]
        citation = ("adr.md", 2, 4, lines[3])
        answer = {"path": "adr.md", "status": "accepted", "quote": lines[3].strip()}
        seen = {("adr.md", 4, lines[3].strip())}
        check = lambda reads: citation_audit(case, {citation}, answer, lambda _: lines, reads)
        self.assertEqual(check(seen)["labeled_citation_offered"], 1)
        self.assertEqual(check(seen)["labeled_citation_reused"], 0)
        seen.add(("adr.md", 2, lines[1]))
        self.assertEqual(check(seen)["labeled_citation_reused"], 1)

    def test_annotated_answer_requires_correct_status_and_full_labeled_line(self):
        source = ["# 决策", "状态：Accepted", "## 决定", "仅在重试时使用队列。", "只用于开发模式。"]
        expected = {"path": "adr.md", "status_line": 2, "decision_lines": [4, 4]}
        case = {"current": ["adr.md"], "inactive": [], "answer_evidence": expected}
        answer = {"path": "adr.md", "status": "accepted", "quote": source[3]}
        seen = {("adr.md", i, line) for i, line in enumerate(source, 1)}
        checked = lambda response, reads: annotated_answer(case, response, lambda _: source, reads)
        self.assertEqual(checked(answer, seen)["annotated_answer_verified"], 1)
        self.assertEqual(checked(answer, {r for r in seen if r[1] != 2})["annotated_answer_verified"], 0)
        self.assertEqual(checked(answer, {r for r in seen if r[1] != 4})["annotated_answer_verified"], 0)
        self.assertEqual(checked({**answer, "quote": source[4]}, seen)["annotated_answer_verified"], 0)
        self.assertEqual(checked({**answer, "status": "inactive"}, seen)["annotated_answer_verified"], 0)

        source[1] = "状态：Deferred"
        case = {"current": [], "inactive": ["adr.md"],
                "answer_evidence": {"path": "adr.md", "status_line": 2}}
        answer = {"path": "adr.md", "status": "inactive", "quote": source[1]}
        self.assertEqual(checked(answer, {("adr.md", 2, source[1])})["annotated_answer_verified"], 1)
        self.assertEqual(checked(answer, {("adr.md", 3, source[1])})["annotated_answer_verified"], 0)

    def test_document_audit_counts_nested_decision_text_and_checks_actual_source(self):
        source = ["# ADR", "Status: Accepted", "## Decision", "### Scope",
                  "Buffer retries.", "## Consequences", "More latency."]
        found = lambda records: document_read_spans(
            {"adr.md"}, lambda _: source, {("adr.md", i, line) for i, line in records}
        )
        status = (2, "Status: Accepted")
        assert found([status, (5, "Buffer retries.")])["document_status_and_decision_body_read"] == 1
        assert found([status, (5, "Buffer ..."), (7, "More latency.")])["document_decision_body_read"] == 0
        assert found([(5, "Buffer retries.")])["document_status_and_decision_body_read"] == 0

    def test_exact_lines_in_both_scopes_count_even_when_answer_omits_quote(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            target = "decision.md"
            (root / target).write_text("Accepted\n\nUse a shared queue for retries.\n")
            trace = root / "run.events"
            labels = {"clause": [target, 3], "quote_lines": [3, 3], "status_line": [1]}

            def replay(returned):
                call = {"id": "r", "function": {"name": "Read",
                                               "arguments": json.dumps({"path": target})}}
                events = [
                    {"choices": [{"message": {"tool_calls": [call]}, "finish_reason": "tool_calls"}]},
                    {"role": "tool", "tool_call_id": "r", "content": returned},
                    {"choices": [{"message": {"content": json.dumps({"path": target, "quote": ""})},
                                  "finish_reason": "stop"}]},
                ]
                trace.write_text("\n".join(json.dumps(item) for item in events))
                return audit(trace, {target}, root, labels)

            full = replay("1: Accepted\n3: Use a shared queue for retries.")
            self.assertEqual(full["both_scopes_read"], 1)
            self.assertEqual(full["quote_matches_full_native_line"], 0)
            incomplete = replay("1: Accepted\n3: Use a shared queue\n4: Use a shared queue for retries.")
            self.assertEqual(incomplete["labeled_status_line_read"], 1)
            self.assertEqual(incomplete["scoped_decision_line_read"], 0)
            self.assertEqual(incomplete["both_scopes_read"], 0)


    def test_native_action_requires_same_arguments_and_source_result(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            path = "adr.md"
            (root / path).write_text("Accepted\n\nEnable buffering.\n")
            trace = root / "run.events"
            labels = {"clause": [path, 3], "quote_lines": [3, 3], "status_line": 1}
            status = {"path": path, "start": 1, "count": 1}
            decision = {"path": path, "start": 3, "count": 1}

            def trace_call(tool, id, args, output):
                return [
                    {"choices": [{"message": {"tool_calls": [{"id": id, "function": {
                        "name": tool, "arguments": json.dumps(args)}}]}, "finish_reason": "tool_calls"}]},
                    {"role": "tool", "tool_call_id": id, "content": output},
                ]

            events = trace_call("project_knowledge", "pack", {}, json.dumps({
                "findings": [],
                "source_checks": [{
                    "verify_status": {"tool": "Read", "arguments": status},
                    "verify_decision": {"tool": "Read", "arguments": decision},
                }],
            }))
            events += trace_call("Read", "status", status, "1: Accepted")
            events += trace_call("Read", "decision", decision, "Tool error: unavailable")
            events += trace_call("Read", "alternate", {**decision, "count": 2}, "3: Enable buffering.")
            trace.write_text("\n".join(json.dumps(event) for event in events))
            result = audit(trace, {path}, root, labels, native_actions=True)
            self.assertEqual(result["both_labeled_actions_offered"], 1)
            self.assertEqual(result["actions_offered"], 2)
            self.assertEqual(result["actions_followed"], 1)
            self.assertEqual(result["both_scopes_read"], 1)


if __name__ == "__main__":
    unittest.main()
