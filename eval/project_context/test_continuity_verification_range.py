import shutil
import tempfile
import unittest
from pathlib import Path

from audit_continuity_stages import verification_locator
from continuity_verification_range import (
    current_range, markdown, moved_source_range, witnessed_line, with_prior_attempt, with_verification,
)
from protocol import git, init_repo


class VerificationRangeTests(unittest.TestCase):
    path = "module[1].py"
    old = "    value = first_policy()"

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.repo = Path(self.temp.name) / "repo"
        init_repo(self.repo, {
            self.path: f"def run():\n{self.old}\n    return value\n",
            "neighbor.py": "default_policy = None\n",
        })
        self.before = git(self.repo, "rev-parse", "HEAD")
        self.events = [("read-1", {"path": self.path}, f"2: {self.old}")]

    def edit(self, text):
        (self.repo / self.path).write_text(text)
        git(self.repo, "add", "--", self.path)
        git(self.repo, "commit", "-qm", "Change file")
        return git(self.repo, "rev-parse", "HEAD")

    def anchor(self):
        return witnessed_line(self.repo, self.before, self.path, self.old.strip(), self.events)

    def test_locates_replacement_after_unrelated_line_shift(self):
        anchor = self.anchor()
        after = self.edit("# module\n\ndef run():\n    value = second_policy()\n    return value\n")
        result = current_range(self.repo, anchor, after)
        self.assertEqual(result, {"path": self.path, "start": 4, "count": 1})
        wire = with_verification({"previous_session": {"source": self.old}}, result)
        self.assertEqual(wire["verify_current_source"]["status"], "unverified")
        self.assertEqual(wire["previous_session"]["source"], self.old)
        self.assertNotIn("second_policy", str(wire))

    def test_rejects_unwitnessed_forged_or_truncated_prior_line(self):
        self.assertIsNone(witnessed_line(self.repo, self.before, self.path, self.old, []))
        self.assertIsNone(witnessed_line(self.repo, self.before, self.path, "value",
                                        [("read-1", {"path": self.path}, "2:     value")]))
        self.assertIsNone(witnessed_line(self.repo, self.before, self.path, self.old,
                                        [("read-1", {"path": "neighbor.py"}, f"2: {self.old}")]))

    def test_does_not_infer_correspondence_for_deletion_or_other_edit(self):
        anchor = self.anchor()
        after = self.edit(f"def run():\n{self.old}\n    return value + 1\n")
        self.assertIsNone(current_range(self.repo, anchor, after))
        after = self.edit("def run():\n    return value\n")
        self.assertIsNone(current_range(self.repo, anchor, after))

    def test_refuses_current_checkout_with_overlay(self):
        anchor = self.anchor()
        after = self.edit("def run():\n    value = second_policy()\n    return value\n")
        (self.repo / self.path).write_text("value = overlay\n")
        self.assertIsNone(current_range(self.repo, anchor, after))

    def test_checks_blob_bytes_when_index_assumes_file_is_unchanged(self):
        anchor = self.anchor()
        edit = "def run():\n    value = second_policy()\n    return value\n"
        after = self.edit(edit)
        git(self.repo, "--literal-pathspecs", "update-index", "--assume-unchanged", "--", self.path)
        (self.repo / self.path).write_text("# overlay\n" + edit)
        self.assertEqual(git(self.repo, "status", "--porcelain"), "")
        self.assertIsNone(current_range(self.repo, anchor, after))
        self.assertIsNone(witnessed_line(self.repo, after, self.path, "def run():",
                                        [("read-2", {"path": self.path}, "2: def run():")]))

    def test_refuses_diff_and_native_reader_with_different_line_numbering(self):
        anchor = self.anchor()
        after = self.edit("def run():\n    # block\f    value = second_policy()\n    return value\n")
        self.assertIsNone(current_range(self.repo, anchor, after))
        self.assertIsNone(witnessed_line(self.repo, after, self.path, "value = second_policy()",
                                        [("read-2", {"path": self.path},
                                          "3:     value = second_policy()")]))

    def test_refuses_unrelated_revision(self):
        anchor = self.anchor()
        self.edit("def run():\n    value = second_policy()\n    return value\n")
        git(self.repo, "checkout", "--quiet", "--orphan", "unrelated")
        git(self.repo, "commit", "-qm", "Unrelated root")
        self.assertIsNone(current_range(self.repo, anchor, git(self.repo, "rev-parse", "HEAD")))

    def move(self, destination="moved [1].py"):
        git(self.repo, "mv", "--", self.path, destination)
        git(self.repo, "commit", "-qm", "Move source")
        return git(self.repo, "rev-parse", "HEAD")

    def test_exact_relocation_is_a_locator_with_no_source_text(self):
        anchor = self.anchor()
        after = self.move()
        self.assertIsNone(current_range(self.repo, anchor, after))
        self.assertEqual(moved_source_range(self.repo, anchor, after),
                         {"path": "moved [1].py", "start": 2, "count": 1})

    def test_relocation_rejects_duplicate_targets(self):
        anchor = self.anchor()
        self.move()
        shutil.copyfile(self.repo / "moved [1].py", self.repo / "copy.py")
        git(self.repo, "add", "--", "copy.py")
        git(self.repo, "commit", "-qm", "Record a duplicate")
        self.assertIsNone(moved_source_range(self.repo, anchor, git(self.repo, "rev-parse", "HEAD")))

    def test_relocation_rejects_an_existing_copy(self):
        shutil.copyfile(self.repo / self.path, self.repo / "copy.py")
        git(self.repo, "add", "--", "copy.py")
        git(self.repo, "commit", "-qm", "Existing copy")
        self.before = git(self.repo, "rev-parse", "HEAD")
        anchor = self.anchor()
        self.assertIsNotNone(anchor)
        git(self.repo, "rm", "--", self.path)
        git(self.repo, "commit", "-qm", "Remove the original file")
        self.assertIsNone(moved_source_range(self.repo, anchor, git(self.repo, "rev-parse", "HEAD")))

    def test_relocation_rejects_edited_or_dirty_targets(self):
        anchor = self.anchor()
        after = self.move("moved.py")
        (self.repo / "moved.py").write_text("def new(): pass\n")
        self.assertIsNone(moved_source_range(self.repo, anchor, after))
        git(self.repo, "commit", "-qam", "Change the moved file")
        self.assertIsNone(moved_source_range(self.repo, anchor, git(self.repo, "rev-parse", "HEAD")))

    def test_relocation_rejects_reused_source_path(self):
        anchor = self.anchor()
        self.move()
        (self.repo / self.path).write_text("different file")
        git(self.repo, "add", "--", self.path)
        git(self.repo, "commit", "-qm", "Replace the old file")
        self.assertIsNone(moved_source_range(self.repo, anchor, git(self.repo, "rev-parse", "HEAD")))

    def test_markdown_keeps_task_state_below_workspace_and_locator(self):
        wire = markdown({
            "handoff_id": "handoff",
            "captured_at": 34,
            "workspace": {"status": "ahead", "local_head": "new", "expected_head": "old"},
            "previous_session": {"objective": "Review", "summary": "What happened and why",
                                 "decisions": ["Keep the name"], "pending_steps": ["Check call site"],
                                 "blockers": ["Input missing"], "changed_files": [self.path],
                                 "artifact_refs": ["report://prior"]},
        }, {"path": self.path, "start": 4, "count": 2})
        brief = wire["brief"]
        self.assertLess(brief.index("Workspace at resume"), brief.index("Current source to verify"))
        self.assertLess(brief.index("Current source to verify"), brief.index("At handoff"))
        self.assertIn("What happened and why", brief)
        self.assertIn('Unverified: "module[1].py", lines 4–5.', brief)
        self.assertIn("report://prior", brief)
        self.assertEqual(verification_locator(wire), {"path": self.path, "start": 4, "count": 2})

    def test_moves_note_to_prior_attempt_without_changing_workspace(self):
        original = {
            "previous_session": {"objective": "Review", "summary": "Progress\nFailed: inspect log"},
            "verify_current_source": {"status": "unverified", "read": {"path": self.path}},
        }
        wire = with_prior_attempt(original, "Progress", "inspect log")
        self.assertEqual(wire["previous_session"]["summary"], "Progress")
        self.assertEqual(wire["previous_session"]["failed_attempts"], ["inspect log"])
        self.assertEqual(wire["verify_current_source"], original["verify_current_source"])


if __name__ == "__main__":
    unittest.main()
