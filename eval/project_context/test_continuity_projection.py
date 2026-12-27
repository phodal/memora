import unittest

from continuity_projection import verify_brief_order_only


class BriefOrderingTests(unittest.TestCase):
    workspace = "\n## Workspace at resume\n\nFreshness: Ahead\n"
    steps = "\n## Pending steps\n\n- Check the behavior.\n"

    def response(self, body, status="ahead"):
        return {"brief": body, "workspace_status": status}

    def test_paired_wire_differs_only_in_order(self):
        verify_brief_order_only(self.response(self.workspace + self.steps),
                                self.response(self.steps + self.workspace))

    def test_changed_or_removed_content_fails(self):
        baseline = self.response(self.workspace + self.steps)
        for altered in (self.response(self.workspace),
                        self.response((self.steps + self.workspace).replace("behavior", "inputs")),
                        self.response(self.steps + self.workspace, status="aligned")):
            with self.subTest(altered=altered), self.assertRaises(ValueError):
                verify_brief_order_only(baseline, altered)

    def test_same_late_order_does_not_test_pending_first(self):
        response = self.response(self.workspace + self.steps)
        with self.assertRaises(ValueError):
            verify_brief_order_only(response, response)


if __name__ == "__main__":
    unittest.main()
