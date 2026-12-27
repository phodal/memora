"""Measure an agent's ability to verify and quote a known ADR, without recall."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import sys
import time

from adr_recall import checkout
from agent_continuity import parse_object
from knowledge_agent import PROMPT, score, status_seen
from local_agent import Workspace, agent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--fixtures", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--model", required=True)
    args = parser.parse_args()
    args.out.mkdir(mode=0o700)
    manifest = args.manifest.read_bytes()
    digest = hashlib.sha256(manifest).hexdigest()
    writer = None
    sessions = set()
    for entry in json.loads(manifest):
        run = args.out / entry["name"]
        run.mkdir()
        repo = run / "repo"
        checkout(entry, repo, args.fixtures)
        workspace = Workspace(repo)
        for index, case in enumerate(entry["cases"]):
            if (len(case["current"]) != 1 or "quote_lines" not in case
                    or not isinstance(case.get("status_line"), int)):
                raise ValueError("calibration requires one current ADR, one status line and a quote range")
            target = case["current"][0]
            assert target == case["clause"][0]
            question = PROMPT.replace(
                "Use project_knowledge to find candidates. ",
                f"The candidate document is {target}. ",
            )
            if target not in question or not question.endswith("Question: "):
                raise ValueError("candidate path or question marker missing")
            forms = ["original_quote", "single_native_line", "native_locations"]
            if index % 2:
                forms.reverse()
            for mode in forms:
                prompt = question
                if mode == "single_native_line":
                    prompt = prompt.replace(
                        "Question: ",
                        "Copy one complete numbered line from Read into quote. "
                        "Omit the line number and keep the source wording and punctuation intact. "
                        "Choose one supporting line if the decision spans several lines. Question: ",
                    )
                if mode == "native_locations":
                    start, stop = case["quote_lines"]
                    status = case["status_line"]
                    prompt = prompt.replace(
                        "Question: ",
                        f"Read {target} at start {status} count 1 for the status. "
                        f"Read {target} at start {start} count {stop - start + 1} for the decision. "
                        "Use one complete numbered source line for the quote and omit its number. "
                        "Question: ",
                    )
                if mode != "original_quote" and prompt == question:
                    raise ValueError("identical calibration prompts")
                reads = []
                started = time.monotonic()
                with (run / f"{case['id']}-{mode}.events").open("x") as stream:
                    response, session, _, stats = agent(
                        repo, args.port, args.model, prompt + case["query"], stream,
                        read_observer=lambda path, text: reads.append((path, text)),
                        complete_read_lines=True,
                    )
                assert session not in sessions
                sessions.add(session)
                outcomes = score(case, parse_object(response), reads, stats["valid"], workspace.lines)
                row = dict(repo=entry["name"], case=case["id"], mode=mode, manifest_sha256=digest,
                           **outcomes, status_read=status_seen(case, reads, workspace.lines),
                           read_calls=len(reads), seconds=round(time.monotonic() - started, 3), **stats)
                if writer is None:
                    writer = csv.DictWriter(sys.stdout, row.keys(), delimiter="\t", lineterminator="\n")
                    writer.writeheader()
                writer.writerow(row)
                sys.stdout.flush()


if __name__ == "__main__":
    main()
