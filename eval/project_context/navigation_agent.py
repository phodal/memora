"""Paired loopback Agent check for source navigation and verification."""
import argparse
from contextlib import ExitStack
import csv
import hashlib
import json
from pathlib import Path
import re
import sys
import time

from adr_recall import checkout
from agent_continuity import parse_object
from local_agent import READ_MAX_LINES, agent
from navigation import rank
from navigation_structural import MANIFEST, anchored_cases
from protocol import server


def target_was_read(case, reads):
    prefix = f"{case['start']}: "
    return any(
        path == case["path"] and row.startswith(prefix) and case["anchor"] in row[len(prefix):]
        for path, content in reads for row in content.splitlines()
    )


def answer_metrics(case, answer, reads, valid):
    path = answer.get("path")
    line = answer.get("line")
    quote = answer.get("quote")
    labeled = path == case["path"] and type(line) is int and line == case["start"]
    verified = isinstance(quote, str) and bool(quote.strip()) and any(
        actual_path == path and type(line) is int and row.startswith(f"{line}: ")
        and re.sub(r"^\d+: ", "", row).strip() == quote.strip()
        for actual_path, content in reads for row in content.splitlines()
    )
    return dict(labeled_site=int(labeled), evidence_verified=int(verified),
                native_labeled_line=int(target_was_read(case, reads)),
                passed=int(valid and labeled and verified))


def read_windows(payload, *, native, cap):
    """Serialize the same ranked evidence under one shared wire limit."""
    evidence = []
    for record in payload["evidence"]:
        item = dict(record)
        if native and "handle" in item:
            start, end = item["start"], item["end"]
            if 1 <= start <= end and end - start < READ_MAX_LINES:
                item["read"] = {
                    "path": item.pop("path"), "start": item.pop("start"),
                    "count": item.pop("end") - start + 1,
                }
        evidence.append(item)
    converted = {**payload, "evidence": evidence, "limit_bytes": cap}
    while True:
        wire = json.dumps(converted, ensure_ascii=False, separators=(",", ":"))
        size = len(wire.encode())
        if converted["used_bytes"] == size:
            if size > cap:
                raise ValueError("paired navigation evidence exceeds its shared wire limit")
            return wire
        converted["used_bytes"] = size


def run(args, entry, digest, out, sessions):
    root = out / entry["name"]
    root.mkdir()
    repo = root / "repo"
    checkout(entry, repo, args.fixtures)
    with ExitStack() as stack:
        calls = {
            binary: stack.enter_context(
                server(binary, repo, root / f"index-{i}.sqlite", root / f"home-{i}")
            )
            for i, binary in enumerate(dict.fromkeys((args.baseline or args.binary, args.binary)))
        }
        cases = [case for case in anchored_cases(repo, entry)
                 if not args.family or case["family"] in args.family]
        for i, case in enumerate(cases):
            shared = None
            if args.compare_read_windows:
                # Select once at the ordinary compact budget and reuse the
                # same spans, order, revision and handles in both sessions.
                shared, size = calls[args.binary]("code.task", query=case["query"], lexical=True,
                                                 budget_bytes=2048, locations_only=True)
                assert shared["used_bytes"] == size <= 2048 and shared["untrusted"]
                assert all("excerpt" not in row for row in shared["evidence"] if "handle" in row)
                arms = [("locations", args.binary, 4096, True), ("read_windows", args.binary, 4096, True)]
                wires = {mode: read_windows(shared, native=mode == "read_windows", cap=cap)
                         for mode, _, cap, _ in arms}
            elif args.baseline:
                arms = [("baseline", args.baseline, 2048, True), ("candidate", args.binary, 2048, True)]
            else:
                arms = [("full", args.binary, 4096, False), ("locations", args.binary, 2048, True)]
            if i % 2:
                arms.reverse()
            for mode, binary, cap, locations in arms:
                reads = []
                ranked = []

                def locate():
                    if shared is not None:
                        ranked.append(shared)
                        return wires[mode]
                    reply, size = calls[binary](
                        "code.task", query=case["query"], lexical=True,
                        budget_bytes=cap, locations_only=locations,
                    )
                    assert reply["used_bytes"] == size <= cap and reply["untrusted"]
                    assert not locations or all(
                        "excerpt" not in item for item in reply["evidence"] if "handle" in item
                    )
                    ranked.append(reply)
                    return json.dumps(reply, ensure_ascii=False, separators=(",", ":"))

                prompt = (
                    "Use the source_locations tool to find candidates, then use your repository tools "
                    "to verify the specific source line. "
                )
                if args.compare_read_windows:
                    prompt += (
                        "Inspect ranked candidate windows with Read. You can use Glob and Grep "
                        "to find more candidates. "
                    )
                elif args.verify_ranked_ranges:
                    prompt += (
                        "Inspect the ranked candidate blocks with Read, passing their path and start line. "
                        "You can also use Glob and Grep to find more candidates. "
                    )
                prompt += (
                    "Return a JSON object with path, line, and quote. "
                    "Use the repository-relative path, integer line number, and the exact line from Read "
                    "with indentation removed. Give the line most directly answering the question. "
                    "Use empty strings and zero if unavailable. Question: " + case["query"]
                )
                now = time.monotonic()
                with (root / f"{case['id']}-{mode}.events").open("x") as stream:
                    response, session, _, stats = agent(
                        repo, args.port, args.model, prompt, stream, locate,
                        context_tool="source_locations",
                        context_description="Find ranked source ranges in the current workspace.",
                        read_observer=lambda path, content: reads.append((path, content)),
                    )
                assert session and session not in sessions
                sessions.add(session)
                result = dict(
                    repo=entry["name"], language=entry["language"], head=entry["head"],
                    manifest_sha256=digest, case=case["id"], family=case["family"],
                    mode=mode, budget=cap, offline_rank=rank(ranked[0], case) if ranked else 0,
                    read_guidance=int(args.verify_ranked_ranges or args.compare_read_windows),
                    **answer_metrics(case, parse_object(response), reads, stats["valid"]),
                    seconds=round(time.monotonic() - now, 3), read_calls=len(reads), **stats,
                )
                print(case["id"], mode, result["passed"], result["tool_bytes"], file=sys.stderr, flush=True)
                yield result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/debug/memora"))
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--fixtures", type=Path, required=True)
    parser.add_argument("--manifest", type=Path, default=MANIFEST)
    parser.add_argument("--family", action="append")
    parser.add_argument("--verify-ranked-ranges", action="store_true",
                        help="Prompt both arms to inspect ranked ranges with the built-in Read")
    parser.add_argument("--compare-read-windows", action="store_true",
                        help="Compare ordinary intervals with native Read arguments on identical ranges")
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--model", required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    if args.compare_read_windows and (args.baseline or args.verify_ranked_ranges):
        parser.error("--compare-read-windows uses one binary and a shared verification prompt")
    args.binary = args.binary.resolve(strict=True)
    if args.baseline:
        args.baseline = args.baseline.resolve(strict=True)
    args.fixtures = args.fixtures.resolve(strict=True)
    args.out = args.out.resolve()
    args.out.mkdir(mode=0o700)
    contents = args.manifest.read_bytes()
    digest = hashlib.sha256(contents).hexdigest()
    sessions = set()
    writer = None
    for entry in json.loads(contents):
        for row in run(args, entry, digest, args.out, sessions):
            if writer is None:
                writer = csv.DictWriter(sys.stdout, row.keys(), delimiter="\t", lineterminator="\n")
                writer.writeheader()
            writer.writerow(row)
            sys.stdout.flush()
    if writer is None:
        parser.error("no matching cases")


if __name__ == "__main__":
    main()
