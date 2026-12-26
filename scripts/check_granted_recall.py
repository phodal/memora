"""Compare two binaries on the same approved synthetic grants, then revoke them."""
import argparse
import csv
import json
import sqlite3
import statistics
import subprocess
import tempfile
import time
from contextlib import ExitStack
from pathlib import Path

from check_pattern_discovery import cases, discover
from check_shared_recall import client, workbench


def paired(suite, data, project, db, binaries, index):
    def labels(text):
        return ",".join(str(i) for i, row in enumerate(data, 1) if row["summary"] in text) or "-"

    rows = []
    with ExitStack() as stack:
        calls = [stack.enter_context(client(project, db, "codex", binary=exe, recall_only=True))
                 for exe in binaries]
        for kind in ("query", "unrelated"):
            for i, case in enumerate(data, 1):
                query = case[kind]
                row = dict(suite=suite, case=i, type=kind, expected=str(i) if kind == "query" else "-")
                for j in ((0, 1) if (i + index) % 2 else (1, 0)):
                    arm = ("before", "after")[j]
                    for stage in ("cold", "repeat"):
                        start = time.perf_counter()
                        result = calls[j]("memory.recall", task=query)
                        row[f"{stage}_{arm}_ms"] = round((time.perf_counter() - start) * 1000, 2)
                        actual = labels(result["text"])
                        assert not result["selected"]
                        if actual == "-" and not result.get("follow_up"):
                            raise RuntimeError(f"Incomplete lookup in {suite} {kind} {i} ({arm}, {stage})")
                        assert len(result.get("shared_context", [])) == sum(
                            c["summary"] in result["text"] for c in data)
                        assert row.setdefault(arm, actual) == actual, row
                rows.append(row)
    if index:
        return rows
    # Hook processes are deliberately outside the timed comparison.
    for row in rows:
        task = data[row["case"] - 1][row["type"]]
        for exe, arm in zip(binaries, ["before", "after"]):
            hook = subprocess.check_output(
                [exe, "--db", db, "--project", project, "hook", "prompt-submit"],
                text=True, input=json.dumps(dict(prompt=task, cwd=str(project),
                                                 hook_event_name="UserPromptSubmit")))
            assert labels(hook) == row[arm], (row, arm, labels(hook))
    return rows


def check_confirmed_miss(binary, data, project, db, results):
    """Verify that an indexed miss can skip a duplicate, without hiding another scope."""
    def submit(database, prompt):
        return subprocess.check_output(
            [binary, "--db", database, "--project", project, "hook", "prompt-submit"],
            text=True, input=json.dumps(dict(prompt=prompt, cwd=str(project),
                                             hook_event_name="UserPromptSubmit")))

    with sqlite3.connect(db) as source:
        before = source.execute("SELECT count(*) FROM shared_receipt").fetchone()
        for row in results:
            if row["type"] != "unrelated" or row["after"] != "-":
                continue
            task = data[row["case"] - 1]["unrelated"]
            output = submit(db, task)
            if output:
                text = json.loads(output)["hookSpecificOutput"]["additionalContext"]
                assert "memory.recall" in text and "[shared:" not in text
                break
        else:
            raise RuntimeError("No completed indexed miss to verify")
        assert source.execute("SELECT count(*) FROM shared_receipt").fetchone() == before
        clone = db.with_name("scope.db")
        with sqlite3.connect(clone) as cx:
            for change in (
                "UPDATE shared_grant SET summary='different' WHERE channel='mcp'",
                "DELETE FROM shared_facets WHERE grant_id IN (SELECT id FROM shared_grant WHERE channel='mcp')",
                "UPDATE shared_facets SET data=zeroblob(17)",
                "UPDATE shared_policy SET semantic=0",
            ):
                source.backup(cx)
                cx.execute(change)
                cx.commit()
                assert not submit(clone, task), change


def run(args):
    data = cases(args.suite)
    fixed = "source" in data[0]
    if args.index and (not fixed or not args.chat_port):
        raise ValueError("--index requires a fixed-summary suite and --chat-port")
    if not fixed and not args.chat_port:
        raise ValueError("Previous discovery suites require --chat-port")
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp).resolve()
        db, project = root / "local.db", root / "consumer"
        matches = discover(args.binary if args.index else args.baseline, root, db, project, data,
                           args.embedding_port, args.rerank_port, not fixed,
                           args.chat_port if args.index or not fixed else None, index=args.index)
        if fixed:
            assert matches == list(range(len(data)))
        rows = []
        for index in range(args.rounds):
            trial = paired(args.suite, data, project, db, [args.baseline, args.binary], index)
            if index:
                for first, current in zip(rows, trial):
                    for key in ("case", "type", "before", "after"):
                        assert first[key] == current[key], (index, first, current)
            if args.rounds > 1:
                for record in trial:
                    record["round"] = index + 1
                    del record["suite"]
            rows.extend(trial)
        for arm in ("before", "after"):
            positive = [r["case"] for r in trial if r["type"] == "query" and r[arm] == r["expected"]]
            wrong = [r["case"] for r in trial if r["type"] == "unrelated" and r[arm] != "-"]
            print(arm, "correct", positive, "false positives", wrong,
                  "median ms", *[statistics.median(r[f"{stage}_{arm}_ms"] for r in rows)
                                  for stage in ("cold", "repeat")])
        if args.index:
            check_confirmed_miss(args.binary, data, project, db, trial)
        if args.output:
            columns = ("suite case type expected before after cold_before_ms cold_after_ms "
                       "repeat_before_ms repeat_after_ms").split()
            if args.rounds > 1:
                columns[0] = "round"
            with args.output.open("w", encoding="utf-8", newline="") as dest:
                writer = csv.DictWriter(dest, columns, delimiter="\t", lineterminator="\n")
                writer.writeheader()
                writer.writerows(rows)
        # Keep the MCP service warm across revocation to catch stale score reuse.
        with client(project, db, "codex", binary=args.binary, recall_only=True) as call:
            probe = next((data[r["case"] - 1]["query"] for r in rows
                         if r["type"] == "query" and r["after"] == r["expected"]
                         and all(c["topic"].lower() not in data[r["case"] - 1]["query"].lower()
                                 for c in data)), None)
            if probe is None:
                raise RuntimeError("No correct nonliteral hit to verify warm revocation")
            result = call("memory.recall", task=probe)
            assert result.get("shared_context") and "follow_up" in result
            assert "follow_up" not in call("memory.recall", task=probe, budget=1)
            with workbench(args.binary, root, db) as api:
                for item in api("saved_patterns")["items"]:
                    api("revoke_pattern", key=item["key"])
                assert not api("saved_patterns")["grants"]
            assert not call("memory.recall", task=probe).get("shared_context")
            with sqlite3.connect(db) as cx:
                assert not cx.execute("SELECT 1 FROM shared_vectors LIMIT 1").fetchone()
                if args.index:
                    assert not cx.execute("SELECT 1 FROM shared_facets LIMIT 1").fetchone()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--embedding-port", type=int, required=True)
    parser.add_argument("--rerank-port", type=int, required=True)
    parser.add_argument("--chat-port", type=int)
    parser.add_argument("--suite", choices=["discovery", "equivalence", "holdout", "granted", "transfer", "alignment",
                                           "facets", "parallel", "property", "attribute"],
                        default="transfer")
    parser.add_argument("--index", action="store_true", help="Build bilingual grant vectors before comparison")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--rounds", type=int, default=1, help="Reopen both MCP servers and alternate order")
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("--rounds must be positive")
    run(args)
