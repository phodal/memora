import json
import unittest

from navigation_agent import answer_metrics, read_windows


class NavigationAgentTests(unittest.TestCase):
    case = {"path": "src/task.go", "start": 3, "anchor": "func locate("}

    def test_distinguishes_target_read_from_final_answer(self):
        reads = [("src/task.go", "3: func locate() {\n4:     return")]
        metrics = answer_metrics(self.case, {"path": "src/task.go", "line": 4, "quote": "return"},
                                 reads, True)
        self.assertEqual(metrics, {"labeled_site": 0, "evidence_verified": 1,
                                   "native_labeled_line": 1, "passed": 0})

    def test_rejects_matching_numbers_or_fragments_outside_the_target(self):
        reads = [("src/other.go", "3: func locate() {"),
                 ("src/task.go", "3: func other() {\n13: func locate() {")]
        self.assertEqual(answer_metrics(self.case, {}, reads, True)["native_labeled_line"], 0)

    def test_equivalent_windows_keep_revision_handle_order_and_byte_accounting(self):
        records = [
            {"path": "src/任务.go", "start": 5, "end": 9, "source": "test", "handle": "r1"},
            {"path": "src/wide.go", "start": 1, "end": 250, "source": "code", "handle": "r2"},
        ]
        original = {"head": "rev", "untrusted": True, "evidence": records, "used_bytes": 0}
        control, native = [read_windows(original, native=mode, cap=4096) for mode in (False, True)]
        assert_native = json.loads(native)
        self.assertEqual(assert_native["head"], "rev")
        self.assertTrue(assert_native["untrusted"])
        self.assertEqual(assert_native["used_bytes"], len(native.encode()))
        self.assertEqual(assert_native["evidence"], [
            {"source": "test", "handle": "r1",
             "read": {"path": "src/任务.go", "start": 5, "count": 5}},
            records[1],
        ])
        self.assertEqual(json.loads(control)["evidence"], records)
        with self.assertRaises(ValueError):
            read_windows(original, native=True, cap=32)


if __name__ == "__main__":
    unittest.main()
