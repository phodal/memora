import csv
import hashlib
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from audit_continuity_read_capture import audit
from protocol import git, init_repo


class ReadCaptureAuditTests(unittest.TestCase):
    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        self.run = root / "run"
        self.folder = self.run / "case"
        self.folder.mkdir(parents=True)
        repo = self.folder / "repo"
        init_repo(repo, {"src.py": "  old_value()\n"})
        before = git(repo, "rev-parse", "HEAD")
        (repo / "src.py").write_text("  new_value()\n")
        git(repo, "commit", "-qam", "Update")
        after = git(repo, "rev-parse", "HEAD")
        case = dict(id="case", before=before, after=after, old_path="src.py", new_path="src.py",
                    old_line=1, new_line=1, before_tree=git(repo, "rev-parse", f"{before}^{{tree}}"),
                    after_tree=git(repo, "rev-parse", f"{after}^{{tree}}"))
        self.manifest = root / "manifest.json"
        self.manifest.write_text(json.dumps([case]))
        self.results = root / "results.tsv"
        self.ledger = self.run / "sessions.tsv"
        self.ledger.write_text(f"case\tpredecessor\ta\t{before}\ncase\texact_text\tb\t{after}\n"
                               f"case\tcoordinate\tc\t{after}\n")
        location = dict(path="src.py", start=1, count=1)
        payload = dict(previous_session={"source_observation": {
            "path": "src.py", "observed_line": "old_value()", "source_commit": before,
            "start_line": 1, "provenance": "historical_read",
        }}, current_workspace={"verify_current_source": {"read": location}})

        def tool(name, args, result):
            return [
                {"choices": [{"finish_reason": "tool_calls", "message": {"tool_calls": [
                    {"id": name, "function": {"name": name, "arguments": json.dumps(args)}}]}}]},
                {"role": "tool", "tool_call_id": name, "content": result},
            ]

        rows = []
        for mode, have_read, finish_value in (
            ("exact_text", False, "new_value()"),
            ("coordinate", True, "old_value()"),
        ):
            events = tool("resume", {}, json.dumps(payload))
            if have_read:
                events.extend(tool("Read", location, "1:   new_value()"))
            events.append({"choices": [{"finish_reason": "stop", "message": {"content": json.dumps(
                dict(path="src.py", observed_line="old_value()", current_path="src.py", current_line=finish_value)
            )}}]})
            (self.folder / f"{mode}.events").write_text("".join(json.dumps(e) + "\n" for e in events))
            rows.append(dict(scenario="case", mode=mode, manifest_sha256=hashlib.sha256(
                self.manifest.read_bytes()).hexdigest(), before=before, after=after, sealed_target=1, hint_target=1,
                native_current=int(have_read), current_path=1))
        with self.results.open("w") as stream:
            writer = csv.DictWriter(stream, rows[0].keys(), delimiter="\t")
            writer.writeheader()
            writer.writerows(rows)

    def test_delivery_reading_and_citation_are_separate(self):
        baseline, candidate = audit(self.manifest, self.results, self.run)
        self.assertEqual((baseline["correct_locator"], candidate["correct_locator"]), (1, 1))
        self.assertEqual((baseline["current_range_read"], candidate["current_range_read"]), (0, 1))
        self.assertEqual((baseline["final_current_line"], candidate["final_current_line"]), (1, 0))
        self.assertEqual((baseline["grounded_current_answer"], candidate["grounded_current_answer"]), (0, 0))

    def test_duplicate_session_does_not_count_as_independent(self):
        self.ledger.write_text(self.ledger.read_text().replace("\tc\t", "\tb\t"))
        with self.assertRaisesRegex(ValueError, "distinct predecessor and two successors"):
            list(audit(self.manifest, self.results, self.run))
