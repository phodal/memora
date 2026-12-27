import json
import unittest

from adr_verification_windows import document, encode_pack, excerpt_window, project


class VerificationWindowTests(unittest.TestCase):
    path = "decisions/one.md"
    lines = ["# Snapshot scheduling", "", "Status: accepted", "", "## Decision",
             "", "1. **Replica.** Retry on a different worker.",
             "   Confirm recovery before the next update.", "",
             "2. **Digest.** Verify each manifest.", "## Consequences", "More IO."]

    def pack(self, statement="**Replica.** Retry on a different worker.\nConfirm recovery"):
        return {"budget": {"used_bytes": 0}, "findings": [
            {"kind": "decision", "review_state": "approved", "statement": statement,
             "source_refs": [{"path": self.path, "line": 7}]}
        ]}

    def test_adds_exact_ranges_without_changing_selection_or_statement(self):
        before = self.pack()
        encode_pack(before)
        wire, checks = project(before, lambda _: self.lines, 4096)
        self.assertEqual(checks, [{"finding": 1, "path": self.path, "status_line": 3,
                                   "decision_start": 7, "decision_end": 8}])
        after = json.loads(wire)
        self.assertEqual(after["findings"], before["findings"])
        self.assertEqual(after["budget"]["used_bytes"], len(wire.encode()))
        self.assertNotIn("source_checks", before)

    def test_abstains_on_unknown_source_unrecognized_excerpt_or_no_space(self):
        before = self.pack()
        initial = encode_pack(before)
        self.assertEqual(project(before, lambda _: self.lines, len(initial.encode())), (initial, []))
        self.assertEqual(project(self.pack("A synthetic answer"), lambda _: self.lines, 4096)[1], [])

        def missing(_):
            raise ValueError("Untracked source")

        self.assertEqual(project(before, missing, 4096)[1], [])

    def test_native_read_actions_keep_same_candidates_and_count_inclusive(self):
        before = self.pack()
        initial = encode_pack(before)
        _, windows = project(before, lambda _: self.lines, 4096)
        wire, checks = project(before, lambda _: self.lines, 4096, native_actions=True)
        after = json.loads(wire)
        self.assertEqual(windows, checks)
        self.assertEqual(after["findings"], before["findings"])
        self.assertEqual(after["budget"]["used_bytes"], len(wire.encode()))
        self.assertEqual(after["source_checks"], [{
            "finding": 1,
            "verify_status": {"tool": "Read", "arguments": {
                "path": self.path, "start": 3, "count": 1}},
            "verify_decision": {"tool": "Read", "arguments": {
                "path": self.path, "start": 7, "count": 2}},
        }])
        self.assertEqual(project(before, lambda _: self.lines, len(initial.encode()),
                                 native_actions=True), (initial, []))

    def test_native_read_actions_abstain_when_read_would_cap_the_span(self):
        lines = self.lines[:7] + [""] * 300 + self.lines[7:]
        before = self.pack()
        initial = encode_pack(before)
        self.assertEqual(project(before, lambda _: lines, 4096, native_actions=True), (initial, []))
        self.assertEqual(len(project(before, lambda _: lines, 4096)[1]), 1)

    def test_document_locator_preserves_rank_and_labels_its_scope(self):
        before = self.pack("Reference to a related design note.")
        before["findings"] *= 2
        old, exact = project(before, lambda _: self.lines, 4096, native_actions=True)
        wire, checks = project(before, lambda _: self.lines, 4096, native_actions=True,
                               document_locators=True)
        self.assertFalse(exact)
        self.assertEqual(len(checks), 1)
        self.assertEqual(checks[0]["scope"], "document_decision")
        self.assertEqual((checks[0]["decision_start"], checks[0]["decision_end"]), (7, 10))
        after = json.loads(wire)
        self.assertEqual(after["findings"], json.loads(old)["findings"])
        self.assertEqual(after["source_checks"][0]["scope"], "document_decision")
        self.assertEqual(after["source_checks"][0]["verify_decision"]["arguments"]["count"], 4)

    def test_document_locator_yields_to_an_exact_check_for_the_same_document(self):
        before = self.pack("Reference to a related design note.")
        before["findings"].extend(self.pack()["findings"])
        plain = project(before, lambda _: self.lines, 4096, native_actions=True)
        extra = project(before, lambda _: self.lines, 4096, native_actions=True,
                        document_locators=True)
        self.assertEqual(plain, extra)

    def test_document_locator_does_not_expand_a_qualified_or_multi_part_decision(self):
        before = self.pack("Reference to a related design note.")
        for lines in (
            self.lines[:2] + ["Status: accepted; partially superseded by an amendment"]
            + self.lines[3:],
            self.lines + ["## Decision Outcome", "The standby uses independent disks."],
        ):
            with self.subTest(lines=lines):
                _, checks = project(before, lambda _: lines, 4096, native_actions=True,
                                    document_locators=True)
                self.assertFalse(checks)

    def test_document_locator_only_uses_unspent_reply_budget(self):
        before = self.pack("Reference to a related design note.")
        initial = encode_pack(before)
        got = project(before, lambda _: self.lines, len(initial.encode()), native_actions=True,
                      document_locators=True)
        self.assertEqual(got, (initial, []))

    def test_disambiguates_repeated_text_from_existing_source_coordinates(self):
        blocks = [[(6, "Keep the replica."), (8, "Keep the replica.")]]
        self.assertIsNone(excerpt_window(blocks, "Keep the replica.", {1}))
        self.assertEqual(excerpt_window(blocks, "Keep the replica.", {8}), (8, 8))

    def test_never_uses_fenced_templates_or_explicit_revocation(self):
        self.assertEqual(document(["```", "Status: accepted", "```", "## Decision", "Keep it."]),
                         (None, []))
        self.assertEqual(document(["Status: Accepted", "## Status", "Superseded by 9.",
                                   "## Decision", "Keep it."]), (None, []))

    def test_keeps_status_and_statement_separate_for_retained_numbered_clause(self):
        lines = self.lines.copy()
        lines[2] = "Status: accepted; decision 2 is superseded by [ADR 9](9.md)"
        before = self.pack()
        _, checks = project(before, lambda _: lines, 4096)
        self.assertEqual((checks[0]["status_line"], checks[0]["decision_start"]), (3, 7))


if __name__ == "__main__":
    unittest.main()
