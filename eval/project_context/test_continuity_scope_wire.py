import unittest

from continuity_scope_wire import scoped


class ScopedWireTests(unittest.TestCase):
    def setUp(self):
        self.repeated_note = "local HEAD current is ahead of handoff head earlier"
        self.pack = {
            "handoff": {
                "portable_id": "handoff", "created_at": 1, "objective": "Check behavior",
                "summary": "Run the smallest reproduction first.", "decisions": ["Keep the old format"],
                "pending_steps": ["Check the new code"], "blockers": ["Awaiting scope confirmation"],
                "changed_files": ["item.py"], "artifact_refs": ["report://prior"],
            },
            "workspace": {
                "status": "ahead", "local_branch": "work", "local_head": "current",
                "expected_branch": "work", "expected_head": "earlier", "dirty_files": ["item.py"],
                "notes": [self.repeated_note, "Additional warning"],
                "committed_delta": {"paths": ["item.py", "other_file.py"], "omitted_paths": 3},
            },
            "context_pack": {"warnings": [self.repeated_note, "Other warning"]},
            "landing": {"target": "local", "workspace_ref": ".", "branch": "work",
                        "head": "current", "worktree": None, "stash": None, "notes": ["Idle landing"]},
        }

    def test_scope_uses_files_recorded_by_the_handoff(self):
        result = scoped(self.pack)
        self.assertEqual(result["workspace"]["committed_delta"], {
            "task_paths": ["item.py"], "other_listed_paths": 1, "omitted_paths": 3,
        })
        self.assertEqual(result["workspace"]["dirty_files"], ["item.py"])
        self.assertEqual(result["previous_session"]["blockers"], ["Awaiting scope confirmation"])

    def test_exact_revision_summary_is_the_only_removed_warning(self):
        result = scoped(self.pack, collapse_revision_note=True)
        self.assertEqual(result["warnings"], ["Additional warning", "Other warning"])
        self.assertEqual(result["workspace"]["status"], "ahead")
        self.assertEqual(result["workspace"]["expected_head"], "earlier")
        self.assertEqual(result["workspace"]["local_head"], "current")

    def test_active_landing_details_are_preserved(self):
        self.pack["landing"].update(worktree="working", stash="stash-ref")
        self.assertEqual(scoped(self.pack)["landing"], self.pack["landing"])


if __name__ == "__main__":
    unittest.main()
