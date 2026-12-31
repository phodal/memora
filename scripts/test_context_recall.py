"""Check the source-coordinate and per-question invariants of the MCP replay."""

from collections import Counter, defaultdict
from contextlib import redirect_stderr
from io import StringIO
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock, patch

from benchmark_context_latency import paired_order
from benchmark_context_variations import report, variants
from check_context_recall import check_excerpt, measure, quantity_queries


class ContextRecall(unittest.TestCase):
    def test_quantities_preserve_the_question_and_keep_controls_separate(self):
        row = dict(original='6 KiB', equivalents='6KiB|6144', controls='6000')
        for q in ('Where is the 6 KiB buffer?', '哪里有 6 KiB 的缓冲区？'):
            cases = list(quantity_queries(q, row))
            self.assertEqual(len(cases), 8)
            self.assertEqual(sum(control for *_, control in cases), 2)
            for label, form, query, control in cases:
                self.assertEqual(control, form == '6000')
                self.assertEqual(query.replace(form, '6 KiB'), dict(variants(q))[label])
        with self.assertRaisesRegex(SystemExit, 'Expected one'):
            list(quantity_queries('6 KiB or 6 KiB?', row))
        with self.assertRaisesRegex(SystemExit, 'Duplicate'):
            list(quantity_queries('6 KiB?', dict(row, controls='6144')))

    def test_paired_timing_balances_each_questions_execution_order(self):
        schedule = list(paired_order(5, 4))
        self.assertEqual(schedule, list(paired_order(5, 4)))
        self.assertEqual(len(schedule), 5 * 4 * 2)
        for i in range(5):
            first = Counter(label for _, case, pos, label in schedule if case == i and pos == 1)
            self.assertEqual(first, {'baseline': 2, 'candidate': 2})
        for left, right in zip(schedule[::2], schedule[1::2], strict=True):
            self.assertEqual(left[:2], right[:2])
            self.assertEqual((left[2], right[2]), (1, 2))
            self.assertNotEqual(left[3], right[3])
        with self.assertRaisesRegex(SystemExit, 'positive even'):
            list(paired_order(5, 3))

    def test_unicode_separators_are_not_source_line_breaks(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            text = 'a\u0085b\u2028c\rd'
            (root / 'example').write_bytes(f'{text}\r\nsecond\r\n'.encode())
            item = dict(path='example', start=1, end=2, snippet=f'{text}\r\nsecond\r\n')
            self.assertEqual(check_excerpt(root, item, 1), [text, 'second'])
            with self.assertRaisesRegex(SystemExit, 'mismatched source'):
                check_excerpt(root, dict(item, snippet='a\nsecond'), 1)
            with self.assertRaisesRegex(SystemExit, 'invalid source coordinates'):
                check_excerpt(root, dict(item, end=3), 1)

    def test_overlaps_redaction_and_tests_do_not_inflate_coverage(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            (root / 'example').write_text('first\nsecond\nthird\n', encoding='utf-8')
            hit = dict(path='example', start=1, end=2, snippet='first\n[redacted]')
            test = dict(path='example', start=3, end=3, snippet='third')
            ctx = dict(targets=[hit, hit], related_definitions=[hit], relevant_tests=[test])
            encoder = Mock()
            encoder.encode_ordinary.return_value = range(4096)
            with patch('check_context_recall.call', return_value=('response', ctx)):
                args = (None, root, encoder, 'query', 'example', {1, 2, 3}, 1)
                self.assertEqual(measure(*args)[:3], (1, {1}, 4096))
                encoder.encode_ordinary.return_value = range(4097)
                with self.assertRaisesRegex(SystemExit, '4096 tokens'):
                    measure(*args)

    def test_every_phrasing_must_cover_the_same_line_of_the_same_question(self):
        before, after = {}, {}
        for label, question in variants('在哪里读取文件？'):
            self.assertIn('在哪里读取文件？', question)
            before[label] = defaultdict(set, lines={(1, 10 if label == 'base' else 11)})
            after[label] = defaultdict(set, lines={(1, 10)})
        output = StringIO()
        with redirect_stderr(output):
            report(before, after)
        self.assertIn('all lines 0 1 +1 -0', output.getvalue())


if __name__ == '__main__':
    unittest.main()
