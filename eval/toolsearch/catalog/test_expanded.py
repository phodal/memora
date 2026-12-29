"""Offline tests for English study event classification."""

import json
import subprocess
import unittest

from expanded import events

CASE = {"repo": "sample", "file": "src/planet.py", "expected": "Orbit"}


def finish(reason="stop", tokens=1):
    return {"type": "step_finish", "part": {"reason": reason, "tokens": {"output": tokens, "reasoning": 0}}}


def call(text="Orbit in planet.py", status="completed"):
    return {
        "type": "tool_use", "part": {"tool": "memora_code_search", "state": {"status": status, "output": text}}
    }


def text(value):
    return {"type": "text", "part": {"text": value}}


def score(*steps):
    raw = "\n".join(json.dumps(step) for step in steps)
    return events(CASE, subprocess.CompletedProcess([], 0, stdout=raw), 1)


class Outcomes(unittest.TestCase):
    def test_silent_stop_is_independent_of_evidence(self):
        row = score(call(), finish("tool-calls"), finish())
        self.assertEqual(
            (row["category"], row["evidence"], row["output_tokens"]), ("stop_empty", 1, "1,1")
        )
        self.assertEqual(score(call(status="error"), finish())["evidence"], 0)

    def test_budget_and_explicit_length_are_distinct(self):
        steps = [{"type": "step_start"}, call(), finish("tool-calls")]
        self.assertEqual(score(*steps)["category"], "tool_stop")
        self.assertEqual(score(*(steps * 4))["category"], "tool_limit")
        self.assertEqual(score(*steps, finish("length", 384))["category"], "length")

    def test_a_preface_does_not_count_as_terminal_text(self):
        row = score(text("Searching"), call(), finish())
        self.assertEqual((row["empty"], row["final_empty"], row["strict"]), (0, 1, 0))

    def test_answer_must_be_supported_and_have_boundaries(self):
        self.assertEqual(score(call("OrbitName in planet.py"), text("Orbit planet.py"))["strict"], 0)
        self.assertEqual(score(call(), text("Orbit planet.py"), finish())["final_strict"], 1)
        self.assertEqual(score(call("Orbit"), call("planet.py"), text("Orbit planet.py"))["strict"], 0)

    def test_error_and_timeout_are_retained(self):
        self.assertEqual(score({"type": "error"})["category"], "error")
        self.assertEqual(events(CASE, subprocess.TimeoutExpired([], 90), 90)["category"], "timeout")
        self.assertEqual(score()["category"], "unknown")


if __name__ == "__main__":
    unittest.main()
