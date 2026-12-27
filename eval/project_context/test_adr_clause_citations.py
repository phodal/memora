import json
import unittest

from adr_clause_citations import control, document, project, strongest_line, terms
from adr_clause_citation_replay import historical_claim
from adr_verification_windows import encode_pack


class CitationsTests(unittest.TestCase):
    def test_extracts_nested_localized_clauses_with_original_line_numbers(self):
        lines = [
            "---", "decision-status: accepted", "delivery-status: planned", "---",
            "# 作业", "## 裁决", "### 规则", "  - 重试时保留相同的任务标识。",
            "### 后果", "这会影响监控。", "### 其他规则", "- 必须校验任务状态。",
        ]
        self.assertEqual(document(lines), (2, [(8, lines[7]), (12, lines[11])]))
        self.assertEqual(strongest_line(document(lines)[1], terms("重试时用什么任务标识")), (8, lines[7]))

    def test_does_not_offer_evidence_from_proposals_or_partial_replacements(self):
        body = ["## Decision", "Store logs."]
        for prefix in [
            ["Status: Proposed"],
            ["---", "status: accepted", "partially-superseded-by:", "  - next.md", "---"],
            ["Status: Accepted", "> **Superseded in part by** [a newer ADR](next.md)"],
            ["Status: Accepted", "## Status", "Superseded by the applicable decision."],
        ]:
            self.assertEqual(document(prefix + body), (None, []), prefix)

    def test_skips_code_examples_comments_and_unresolved_lexical_matches(self):
        text = ["Status: Accepted", "## Decision", "```md", "Store durable event journal.",
                "```", "<!--",
                "Use a durable event journal for all retries.", "-->",
                "No change is required.", "## Context", "The event journal."]
        status, body = document(text)
        self.assertEqual((status, body), (1, [(9, text[8])]))
        self.assertIsNone(strongest_line(body, terms("durable event journal")))
        self.assertIsNone(strongest_line([(1, "Use queue A."), (2, "Use queue B.")], terms("queue")))

    def test_same_findings_and_only_whole_lines_under_the_budget(self):
        pack = {"findings": [
            {"id": "one", "kind": "decision", "review_state": "approved",
             "source_refs": [{"path": "design.md", "line": 1}]},
            {"id": "duplicate", "kind": "decision", "review_state": "approved",
             "source_refs": [{"path": "design.md", "line": 5}]},
            {"id": "pending", "kind": "decision", "review_state": "pending",
             "source_refs": [{"path": "pending.md", "line": 1}]},
        ], "budget": {"used_bytes": 0, "limit_bytes": 2048}}
        encode_pack(pack)
        source = ["# Logs", "Status: Accepted", "## Decision",
                  "  - Retain the event journal.", "- Send a notification instead."]
        read = lambda path: source if path == "design.md" else self.fail("unapproved source")
        payload, checks = project(pack, "event journal", read, 2048)
        parsed = json.loads(payload)
        self.assertEqual(parsed["findings"], pack["findings"])
        self.assertEqual(parsed["budget"]["used_bytes"], len(payload.encode()))
        self.assertEqual(checks, [{"finding": 1, "path": "design.md", "status_line": 2,
                                  "decision_line": 4, "exact_line": source[3]}])
        cap = len(control(pack, 2048).encode())
        limited, checks = project(pack, "event journal", read, cap)
        self.assertEqual(limited, control(pack, cap))
        self.assertEqual(checks, [])

    def test_retired_claim_matches_approved_text_from_its_frozen_source(self):
        evidence = {"path": "old.md", "lines": [2, 3], "retired_text": "sync after every operation"}
        file = ["# Ledger", "Append in order; sync", "after every operation; use UTF-8."]
        hit = {"kind": "decision", "review_state": "approved",
               "statement": "Sync after every\noperation", "source_refs": [{"path": "old.md", "line": 2}]}
        pack = {"findings": [hit, {**hit, "source_refs": [{"path": "new.md", "line": 3}]},
                             {**hit, "review_state": "revoked"}, {**hit, "statement": "Use UTF-8."}]}
        self.assertEqual(historical_claim(pack, lambda _: file, evidence), 1)
        self.assertEqual(historical_claim({"findings": pack["findings"][1:]}, lambda _: file, evidence), 0)


if __name__ == "__main__":
    unittest.main()
