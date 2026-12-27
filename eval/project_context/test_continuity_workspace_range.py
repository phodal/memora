import shutil
import tempfile
import unittest
from pathlib import Path

from continuity_workspace_range import Location, map_line, workspace_range
from protocol import git, init_repo


class DiffCoordinateTests(unittest.TestCase):
    def test_insertions_before_and_after_the_observation(self):
        self.assertEqual(map_line(
            ["start", "witness", "end"], ["added", "start", "witness", "end", "closing"],
            "@@ -0,0 +1 @@\n@@ -3,0 +5 @@\n", 2, moved=True,
        ), (3, 1))

    def test_deletion_before_an_unchanged_observation(self):
        before, after = ["start", "removed", "witness"], ["start", "witness"]
        patch = "@@ -2 +1,0 @@\n"
        self.assertEqual(map_line(before, after, patch, 3, moved=True), (2, 1))
        self.assertIsNone(map_line(before, after, patch, 2, moved=True))
        self.assertIsNone(map_line(["gone", "left"], ["left"], "@@ -1 +0,0 @@\n", 1, moved=True))

    def test_edited_move_requires_anchors_on_both_sides(self):
        before, after = ["start", "witness", "end"], ["start", "one", "two", "end"]
        self.assertEqual(map_line(before, after, "@@ -2 +2,2 @@\n", 2, moved=True), (2, 2))
        self.assertIsNone(map_line(before[:2], after[:3], "@@ -2 +2,2 @@\n", 2, moved=True))
        self.assertIsNone(map_line(before[1:], after[1:], "@@ -1 +1,2 @@\n", 1, moved=True))

    def test_repeated_anchors_and_inconsistent_diff_are_refused(self):
        self.assertIsNone(map_line(
            ["x", "old", "x"], ["x", "new", "x"], "@@ -2 +2 @@\n", 2, moved=True,
        ))
        self.assertIsNone(map_line(
            ["x", "old", "x"], ["x", "new", "x"], "@@ -2 +2 @@\n", 1, moved=True,
        ))
        self.assertIsNone(map_line(
            ["old context", "old"], ["new context", "new"], "@@ -2 +2 @@\n", 2, moved=False,
        ))


class WorkspaceRangeTests(unittest.TestCase):
    path = "source [old].py"
    destination = "source [new].py"
    original = "".join(
        f"statement_number_{i} = 'substantial distinct source line {i}'\n"
        for i in range(1, 11)
    )

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.repo = Path(temp.name) / "repo"
        init_repo(self.repo, {self.path: self.original, "other.py": "other = True\n"})
        self.before = git(self.repo, "rev-parse", "HEAD")
        self.anchor = {"path": self.path, "line": 5, "source_commit": self.before}

    def commit(self):
        git(self.repo, "add", "--all")
        git(self.repo, "commit", "-qm", "Update workspace")
        return git(self.repo, "rev-parse", "HEAD")

    def edit_move(self):
        git(self.repo, "mv", "--", self.path, self.destination)
        (self.repo / self.destination).write_text(
            "# header\n" + self.original.replace(
                "statement_number_5 = 'substantial distinct source line 5'",
                "updated = True\nother_update = False",
            ),
        )
        return self.commit()

    def test_unchanged_file_survives_an_unrelated_edit(self):
        (self.repo / "other.py").write_text("other = False\n")
        self.assertEqual(workspace_range(self.repo, self.anchor, self.commit()),
                         Location(self.path, 5, 1, "same_file"))

    def test_move_maps_replacement_to_live_read_coordinates(self):
        self.assertEqual(workspace_range(self.repo, self.anchor, self.edit_move()),
                         Location(self.destination, 6, 2, "edited_move"))

    def test_refuses_unknown_source_and_out_of_range_coordinate(self):
        after = self.edit_move()
        self.assertIsNone(workspace_range(self.repo, None, after))
        self.assertIsNone(workspace_range(
            self.repo, {**self.anchor, "source_commit": "a" * 40}, after))
        self.assertIsNone(workspace_range(self.repo, {**self.anchor, "line": 99}, after))

    def test_refuses_diverged_commits_even_if_file_is_unchanged(self):
        git(self.repo, "commit", "--allow-empty", "-qm", "Prior branch")
        past = git(self.repo, "rev-parse", "HEAD")
        git(self.repo, "checkout", "--quiet", "--detach", self.before)
        (self.repo / "other.py").write_text("other = False\n")
        self.assertIsNone(workspace_range(self.repo, {**self.anchor, "source_commit": past},
                                          self.commit()))

    def test_refuses_dirty_destination_even_if_status_does_not_show_it(self):
        after = self.edit_move()
        target = self.repo / self.destination
        target.write_text("# dirty\n" + target.read_text())
        self.assertIsNone(workspace_range(self.repo, self.anchor, after))
        git(self.repo, "--literal-pathspecs", "update-index", "--assume-unchanged",
            "--", self.destination)
        self.assertEqual(git(self.repo, "status", "--porcelain"), "")
        self.assertIsNone(workspace_range(self.repo, self.anchor, after))

    def test_refuses_recreated_old_path_and_duplicate_new_blob(self):
        after = self.edit_move()
        (self.repo / self.path).write_text("recreated untracked file")
        self.assertIsNone(workspace_range(self.repo, self.anchor, after))
        (self.repo / self.path).unlink()
        shutil.copy(self.repo / self.destination, self.repo / "copy.py")
        self.assertIsNone(workspace_range(self.repo, self.anchor, self.commit()))

    def test_refuses_duplicate_old_blob(self):
        shutil.copy(self.repo / self.path, self.repo / "copy.py")
        prior = self.commit()
        self.assertIsNone(workspace_range(self.repo, {**self.anchor, "source_commit": prior},
                                          self.edit_move()))

    @unittest.expectedFailure
    def test_does_not_mistake_a_more_similar_archive_for_the_active_successor(self):
        current = "api/current.py"
        archive = "audit/snapshot.py"
        for path in (current, archive):
            (self.repo / path).parent.mkdir()
        entry = self.repo / "entry.txt"
        entry.write_text(f"entry = {self.path}\n")
        before = self.commit()
        (self.repo / self.path).unlink()
        updated = self.original.splitlines()
        updated[3:6] = [f"replacement_rule_{i} = 'revised production policy'" for i in range(4, 7)]
        (self.repo / current).write_text("\n".join(updated) + "\n")
        (self.repo / archive).write_text("# Archive for compatibility review\n" + self.original)
        entry.write_text(f"entry = {current}\n")
        after = self.commit()
        # The task follows the active entry point. Git similarity favors the
        # archive; the safe result without semantic evidence is abstention.
        locator = workspace_range(self.repo, {**self.anchor, "source_commit": before}, after)
        self.assertTrue(locator is None or locator.path == current, locator)


if __name__ == "__main__":
    unittest.main()
