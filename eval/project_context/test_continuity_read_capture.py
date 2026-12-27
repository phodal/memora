from pathlib import Path
import json
import tempfile
import unittest

from continuity_read_capture import observed_reads
from local_agent import READ_LIMIT_NOTICE
from protocol import git, init_repo


class ContinuityReadCaptureTests(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.repo = Path(root.name) / "repo"
        self.path = "src/worker.py"
        self.text = "class Handler:\n    enabled = True\n    enabled = True\n    other = 1\n"
        init_repo(self.repo, {self.path: self.text, "src/neighbor.py": self.text})
        self.head = git(self.repo, "rev-parse", "HEAD")
        self.read = ("event", {"path": self.path}, "1: class Handler:\n2:     enabled = True")

    def capture(self, observation, line, *reads, path=None, head=None):
        return observed_reads(self.repo, head or self.head, path or self.path, observation,
                              line, reads)

    def test_coordinate_preserves_complete_event_without_model_transcription(self):
        exact, pointer = self.capture("class Handler", 1, self.read)
        self.assertIsNone(exact)
        self.assertEqual(pointer["lines"], ["class Handler:"])
        self.assertEqual(pointer["path"], self.path)
        self.assertEqual(pointer["start_line"], 1)
        self.assertEqual(pointer["source_commit"], self.head)
        self.assertNotIn("class Handler", pointer["read_ref"])

    def test_requires_same_path_and_an_observed_number(self):
        self.assertEqual(self.capture("enabled = True", 2), (None, None))
        self.assertEqual(self.capture("enabled = True", 2, self.read, path="src/neighbor.py"),
                         (None, None))
        exact, pointer = self.capture("enabled = True", 3, self.read)
        self.assertEqual(exact["start_line"], 2)
        self.assertIsNone(pointer)
        self.assertEqual(self.capture("class Handler:", 1, self.read, path="../worker.py"),
                         (None, None))

    def test_coordinate_cannot_override_a_different_witnessed_quote(self):
        exact, pointer = self.capture("enabled = True", 1, self.read)
        self.assertEqual(exact["start_line"], 2)
        self.assertIsNone(pointer)
        self.assertIsNone(self.capture("", True, self.read)[1])
        self.assertIsNone(self.capture("", "1", self.read)[1])

    def test_repeated_quoted_line_can_be_disambiguated_by_its_coordinate(self):
        other = ("second", {"path": self.path, "start": 3}, "3:     enabled = True")
        exact, pointer = self.capture("enabled = True", 3, self.read, other)
        self.assertIsNone(exact)
        self.assertEqual(pointer["start_line"], 3)

    def test_abstains_on_malformed_out_of_range_and_conflicting_rows(self):
        for fabricated in (
            ("bad", {"path": self.path}, "1: class Handler"),
            ("bad", {"path": self.path, "count": 1},
             "1: class Handler:\n2:     enabled = True"),
            ("bad", {"path": self.path, "start": 2}, "1: class Handler:"),
            ("bad", {"path": self.path}, "Tool error: file disappeared"),
        ):
            self.assertEqual(self.capture("", 1, fabricated), (None, None))
        conflicting = ("other", {"path": self.path}, "1: incompatible bytes")
        self.assertEqual(self.capture("class Handler:", 1, self.read, conflicting), (None, None))

    def test_byte_limit_notice_leaves_prior_complete_rows_available(self):
        read = ("event", {"path": self.path}, f"1: class Handler:\n{READ_LIMIT_NOTICE}")
        exact, pointer = self.capture("class Handler:", 1, read)
        self.assertEqual(exact, pointer)
        self.assertEqual(pointer["start_line"], 1)

    def test_requires_clean_source_bytes_at_the_declared_checkout(self):
        file = self.repo / self.path
        file.write_text(self.text.replace("Handler", "Replacement"))
        self.assertEqual(self.capture("class Handler:", 1, self.read), (None, None))
        git(self.repo, "add", "--", self.path)
        git(self.repo, "commit", "-qm", "Advance source")
        self.assertEqual(self.capture("class Handler:", 1, self.read), (None, None))
        self.assertEqual(self.capture("class Handler:", 1, self.read,
                                      head=git(self.repo, "rev-parse", "HEAD")), (None, None))

    def test_complete_multibyte_line_must_fit_the_source_observation_budget(self):
        value = "注" * 682
        file = self.repo / self.path
        file.write_text(f"{value}\n{value}注\n")
        git(self.repo, "add", "--", self.path)
        git(self.repo, "commit", "-qm", "Record multibyte source")
        head = git(self.repo, "rev-parse", "HEAD")
        read = ("event", {"path": self.path}, f"1: {value}\n2: {value}注")
        accepted = self.capture("", 1, read, head=head)[1]
        self.assertEqual(accepted["lines"], [value])
        self.assertEqual(self.capture("", 2, read, head=head), (None, None))


class ReadCaptureManifestTests(unittest.TestCase):
    def test_validation_timelines_are_independent_of_development_and_prior_runs(self):
        root = Path(__file__).parent
        validation = json.loads((root / "continuity-read-capture-validation.json").read_bytes())
        development = {"afero", "cobra", "fastify", "itsdangerous", "log", "p-limit"}
        self.assertEqual(len({c["name"] for c in validation}), 5)
        self.assertGreaterEqual(len({c["language"] for c in validation}), 3)
        self.assertTrue(development.isdisjoint(c["name"] for c in validation))
        revisions = {oid for c in validation for oid in (c["before"], c["after"])}
        self.assertEqual(len(revisions), len(validation) * 2)
        for manifest in (
            "continuity-history-100.json", "continuity-pending-first-validation.json",
            "continuity-workspace-transitions.json",
        ):
            known = json.loads((root / manifest).read_bytes())
            self.assertTrue(revisions.isdisjoint(
                c[k] for c in known for k in ("before", "after", "head", "after_head") if k in c
            ), manifest)


if __name__ == "__main__":
    unittest.main()
