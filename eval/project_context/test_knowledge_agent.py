import unittest

from knowledge_agent import score
from local_agent import READ_COMPLETE_MAX_BYTES, READ_LIMIT_NOTICE, numbered_read


class QuoteEvidenceTests(unittest.TestCase):
    case = {"current": ["decision.md"], "inactive": []}
    path = "decision.md"

    def evaluate(self, quote, native_read, actual):
        answer = {"status": "accepted", "path": self.path, "quote": quote}
        return score(self.case, answer, [(self.path, native_read)], True, lambda _: actual)

    def test_matching_native_line_is_complete(self):
        quote = "Use the durable event journal."
        result = self.evaluate(quote, f"3: {quote}", ["# Journal", "", quote])
        self.assertEqual((result["passed"], result["full_line_passed"]), (1, 1))

    def test_read_adapter_limit_is_distinct_from_full_line(self):
        quote = "Use a journal with " + "x" * 381
        self.assertEqual(len(quote), 400)
        result = self.evaluate(quote, f"1: {quote}", [quote + " additional conditions."])
        self.assertEqual((result["passed"], result["full_line_passed"]), (1, 0))

    def test_native_line_number_must_match_the_worktree(self):
        quote = "Use the durable event journal."
        result = self.evaluate(quote, f"2: {quote}", [quote, "Use an unrelated policy."])
        self.assertEqual((result["passed"], result["full_line_passed"]), (1, 0))

    def test_complete_reader_keeps_long_lines_and_caps_whole_utf8_records(self):
        line = "A decision with an exact quote " + "雪" * 451
        self.assertEqual(numbered_read([line], 1, 1, complete_lines=True), f"1: {line}")
        self.assertEqual(numbered_read([line], 1, 1), f"1: {line[:400]}")
        lines = ["ignored", line, "雪" * READ_COMPLETE_MAX_BYTES, "another line"]
        reply = numbered_read(lines, 2, 3, complete_lines=True)
        self.assertEqual(reply, f"2: {line}\n{READ_LIMIT_NOTICE}")
        self.assertLessEqual(len(reply.encode()), READ_COMPLETE_MAX_BYTES)

    def test_scoped_audit_preserves_original_score_and_rejects_other_clauses(self):
        quote = "Use the durable event journal."
        case = {**self.case, "clause": [self.path, 3], "quote_lines": [3, 4]}
        answer = {"status": "accepted", "path": self.path, "quote": quote}
        contents = [quote, "", quote, ""]
        for line, expected in ((1, 0), (3, 1)):
            result = score(case, answer, [(self.path, f"{line}: {quote}")], True, lambda _: contents)
            self.assertEqual(result["full_line_passed"], 1)
            self.assertEqual(result["scoped_quote_passed"], expected)


if __name__ == "__main__":
    unittest.main()
