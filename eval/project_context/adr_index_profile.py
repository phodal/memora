"""Measure knowledge index build time and coverage on frozen public projects."""
import argparse
from contextlib import contextmanager
import csv
import hashlib
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import time

from adr_recall import checkout
from protocol import task_server


@contextmanager
def build_server(binary, repo, run, phase_trace):
    with (run / "stderr").open("w+") as stderr:
        process, rpc = task_server(binary, repo, run / "db.sqlite", run / "home",
                                   ("--pin-tool", "knowledge.build"),
                                   stderr=stderr if phase_trace else subprocess.DEVNULL,
                                   code=False)
        try:
            yield rpc, stderr
        finally:
            process.stdin.close()
            assert process.wait(timeout=20) == 0


def terms_digest(db):
    digest = hashlib.sha256()
    with sqlite3.connect(f"{db.as_uri()}?mode=ro", uri=True) as storage:
        for row in storage.execute("SELECT rowid, id, body FROM knowledge_terms ORDER BY rowid"):
            digest.update(json.dumps(row, ensure_ascii=False).encode() + b"\n")
    return digest.hexdigest()


def profile(entry, fixtures, binaries, samples, directory, rebuild=False, check_terms=False,
            phase_trace=False, edit_one=False):
    repo = directory / "repo"
    checkout(entry, repo, fixtures)
    edited_file = original = None
    if edit_one:
        path = next(path for case in reversed(entry["cases"]) for path in case["current"])
        edited_file = (repo / path).resolve(strict=True)
        edited_file.relative_to(repo)
        original = edited_file.read_bytes()
    for index in range(samples):
        order = binaries if index % 2 == 0 else binaries[::-1]
        for arm, binary in order:
            with tempfile.TemporaryDirectory(dir=directory) as scratch:
                run = Path(scratch)
                with build_server(binary, repo, run, phase_trace) as (rpc, stderr):
                    trace_offset = 0
                    phases = ["cold"]
                    if rebuild:
                        phases.append("unchanged")
                    if edit_one:
                        phases.append("one_source_edit")
                    for phase in phases:
                        edited = phase == "one_source_edit"
                        if edited:
                            edited_file.write_bytes(original + b"\n<!-- rebuild profile marker -->\n")
                        started = time.monotonic()
                        try:
                            reply = rpc("tools/call", name="knowledge.build", arguments={})
                            assert not reply.get("isError"), reply
                            report = json.loads(reply["content"][0]["text"])
                            elapsed = round((time.monotonic() - started) * 1000, 3)
                        finally:
                            if edited:
                                edited_file.write_bytes(original)
                        row = dict(repo=entry["name"], language=entry["language"],
                                   head=entry["head"], sample=index + 1, arm=arm,
                                   sources=report["sources"], nodes=report["nodes"],
                                   relations=report["relations"], pending=report["pending"],
                                   build_ms=elapsed)
                        if check_terms:
                            row["terms_sha256"] = terms_digest(run / "db.sqlite")
                        if rebuild or phase_trace:
                            row["phase"] = phase
                        if phase_trace:
                            stderr.seek(trace_offset)
                            stages = {}
                            for line in stderr:
                                if line.startswith("knowledge_build_phase\t"):
                                    _, stage, milliseconds = line.rstrip("\n").split("\t")
                                    assert stage not in stages, stages
                                    stages[stage] = float(milliseconds)
                            trace_offset = stderr.tell()
                            assert len(stages) == 7, stages
                            for stage, elapsed in stages.items():
                                yield dict(row, stage=stage, stage_ms=elapsed)
                        else:
                            yield row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--fixtures", type=Path, required=True)
    parser.add_argument("--binary", action="append", required=True, metavar="NAME=PATH")
    parser.add_argument("--samples", type=int, default=3)
    parser.add_argument("--rebuild", action="store_true",
                        help="also build the same unchanged workspace in the same database")
    parser.add_argument("--check-terms", action="store_true",
                        help="hash the persisted FTS rowids, IDs and term bodies after timing")
    parser.add_argument("--phase-trace", action="store_true",
                        help="require stage timings from binaries built with the profiling patch")
    parser.add_argument("--edit-one", action="store_true",
                        help="also rebuild after a reversible comment edit to one current source")
    args = parser.parse_args()
    binaries, names = [], set()
    for item in args.binary:
        name, sep, path = item.partition("=")
        if not sep or not name or not path or name in names:
            parser.error("use a unique NAME=PATH for each --binary")
        names.add(name)
        binaries.append((name, Path(path).resolve(strict=True)))
    if args.samples < 1:
        parser.error("--samples must be positive")
    if args.edit_one and not args.rebuild:
        parser.error("--edit-one requires --rebuild")
    fixtures = args.fixtures.resolve(strict=True)
    content = args.manifest.read_bytes()
    digest = hashlib.sha256(content).hexdigest()
    fields = ("manifest_sha256", "repo", "language", "head", "sample", "arm", "sources",
              "nodes", "relations", "pending", "build_ms")
    if args.rebuild or args.phase_trace:
        fields += ("phase",)
    if args.check_terms:
        fields += ("terms_sha256",)
    if args.phase_trace:
        fields += ("stage", "stage_ms")
    writer = csv.DictWriter(sys.stdout, fields, delimiter="\t", lineterminator="\n")
    writer.writeheader()
    for entry in json.loads(content):
        with tempfile.TemporaryDirectory(prefix="memora-adr-index-profile-") as directory:
            for row in profile(entry, fixtures, binaries, args.samples, Path(directory).resolve(),
                               rebuild=args.rebuild, check_terms=args.check_terms,
                               phase_trace=args.phase_trace, edit_one=args.edit_one):
                writer.writerow(dict(manifest_sha256=digest, **row))


if __name__ == "__main__":
    main()
