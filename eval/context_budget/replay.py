"""Replay saved CodeSearchNet questions through the current lexical MCP task tool."""

import argparse
import csv
import json
from pathlib import Path
import shutil
import sqlite3
import statistics
import subprocess
import tempfile
import time

from progressive_symbols import auggie_prefix, has_visible_lines


def datasets(root):
    for name in ("dev", "blind"):
        yield name, root / name, root / f"{name}.json"
    independent = root / "independent"
    for case_path in sorted(independent.glob("*.json")):
        if (independent / case_path.stem).is_dir():
            yield case_path.stem, independent / case_path.stem, case_path


def copy_database(source, destination):
    uri = f"file:{source.resolve()}?mode=ro"
    with sqlite3.connect(uri, uri=True) as src, sqlite3.connect(destination) as dst:
        src.backup(dst)


def task_server(binary, project, database, home, extra_options=(),
                *, env=None, stderr=subprocess.DEVNULL, code=True):
    code_options = ["--code", "--pin-tool", "code.task"] if code else []
    process = subprocess.Popen(
        [str(binary), "--project", str(project), "--db", str(database), "--home", str(home),
         "mcp", *code_options, *extra_options],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=stderr,
        env=env,
        text=True,
    )
    sequence = 0

    def rpc(method, **params):
        nonlocal sequence
        sequence += 1
        request = {"jsonrpc": "2.0", "id": sequence, "method": method, "params": params}
        process.stdin.write(json.dumps(request) + "\n")
        process.stdin.flush()
        for line in process.stdout:
            reply = json.loads(line)
            if reply.get("id") != sequence:
                continue
            if "error" in reply:
                raise RuntimeError(reply["error"])
            return reply["result"]
        raise RuntimeError("MCP server exited")

    rpc("initialize", protocolVersion="2025-06-18", capabilities={},
        clientInfo={"name": "progressive-replay", "version": "1"})
    process.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized",
                                    "params": {}}) + "\n")
    process.stdin.flush()
    rpc("tools/list")
    return process, rpc


def source_lines(project, case):
    lines = (project / case["path"]).read_text(errors="replace").splitlines()
    return {
        line
        for line in range(int(case["start"]), int(case["end"]) + 1)
        if line <= len(lines) and lines[line - 1].strip()
    }


def inspect_response(text, project, case, budget):
    wire = json.loads(text)
    size = len(text.encode())
    if int(wire["used_bytes"]) != size or size > budget:
        raise ValueError(f"wire budget mismatch {size}/{wire['used_bytes']} > {budget}")
    visible = set()
    records = 0
    for item in wire["evidence"]:
        if not all(key in item for key in ("path", "start", "end", "excerpt")):
            continue
        records += 1
        lines = item["excerpt"].split("\n")
        if int(item["end"]) != int(item["start"]) + len(lines) - 1:
            raise ValueError(f"range length mismatch in {case['key']}: {item['path']}")
        source = (project / item["path"]).read_text(errors="replace").split("\n")
        for number, line in enumerate(lines, int(item["start"])):
            if line.strip() != "[redacted]" and line.strip() != source[number - 1].strip():
                raise ValueError(f"source mismatch in {case['key']}: {item['path']}:{number}")
            coord = (item["path"], number)
            if coord in visible:
                raise ValueError(f"duplicate source coordinate in {case['key']}: {coord}")
            visible.add(coord)
    target = source_lines(project, case)
    target_present = sum((case["path"], line) in visible for line in target)
    return {
        "used_bytes": size,
        "records": records,
        "source_lines": len(visible),
        "files": len({path for path, _ in visible}),
        "target_complete": target_present == len(target),
        "target_lines_present": target_present,
        "target_lines": len(target),
    }


def write_tsv(path, rows):
    with path.open("w", newline="") as stream:
        writer = csv.DictWriter(stream, fieldnames=list(rows[0]), delimiter="\t",
                                lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)


def evaluate(root, binary):
    detail = []
    for name, project, case_path in datasets(root):
        cases = json.loads(case_path.read_text())
        aug_path = project.parent / f"{name}.aug.jsonl"
        aug = [json.loads(line) for line in aug_path.read_text().splitlines()]
        if len(aug) != len(cases):
            raise ValueError(f"Auggie count mismatch for {name}")
        saved_db = project.parent / f"{name}.db"
        with tempfile.TemporaryDirectory(prefix="memora-progressive-replay-") as temp:
            temp = Path(temp)
            database = temp / f"{name}.db"
            copy_database(saved_db, database)
            process, rpc = task_server(binary, project.resolve(), database, temp / "home")
            try:
                for index, case in enumerate(cases):
                    target = source_lines(project, case)
                    for budget in (2048, 4096):
                        started = time.perf_counter()
                        result = rpc("tools/call", name="code.task", arguments={
                            "query": case["q"], "lexical": True, "budget_bytes": budget,
                        })
                        elapsed = (time.perf_counter() - started) * 1000
                        if result.get("isError"):
                            raise RuntimeError(f"task failed for {name}/{case['key']}: {result}")
                        measured = inspect_response(result["content"][0]["text"], project, case, budget)
                        aug_visible = auggie_prefix(aug[index]["body"], budget)
                        detail.append({
                            "dataset": name,
                            "key": case["key"],
                            "budget": budget,
                            **measured,
                            "auggie_target_complete": has_visible_lines(
                                aug_visible, case["path"], target
                            ),
                            "elapsed_ms": round(elapsed, 2),
                        })
                    if (index + 1) % 12 == 0:
                        print(f"{name}: {index + 1}/{len(cases)}", flush=True)
            finally:
                process.stdin.close()
                process.wait(timeout=30)

    summary = []
    for dataset in sorted({row["dataset"] for row in detail}):
        for budget in (2048, 4096):
            rows = [r for r in detail if r["dataset"] == dataset and r["budget"] == budget]
            summary.append({
                "dataset": dataset,
                "budget": budget,
                "queries": len(rows),
                "memora_target_complete": sum(r["target_complete"] for r in rows),
                "auggie_target_complete": sum(r["auggie_target_complete"] for r in rows),
                "mean_used_bytes": round(statistics.mean(r["used_bytes"] for r in rows), 1),
                "mean_source_lines": round(statistics.mean(r["source_lines"] for r in rows), 1),
                "p50_elapsed_ms": round(statistics.median(r["elapsed_ms"] for r in rows), 2),
            })
    for budget in (2048, 4096):
        rows = [r for r in detail if r["budget"] == budget]
        summary.append({
            "dataset": "all",
            "budget": budget,
            "queries": len(rows),
            "memora_target_complete": sum(r["target_complete"] for r in rows),
            "auggie_target_complete": sum(r["auggie_target_complete"] for r in rows),
            "mean_used_bytes": round(statistics.mean(r["used_bytes"] for r in rows), 1),
            "mean_source_lines": round(statistics.mean(r["source_lines"] for r in rows), 1),
            "p50_elapsed_ms": round(statistics.median(r["elapsed_ms"] for r in rows), 2),
        })
    return detail, summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path("target/csn-230"))
    parser.add_argument("--binary", type=Path, default=Path("target/debug/memora"))
    parser.add_argument("--output-dir", type=Path, default=Path("eval/context_budget/results"))
    args = parser.parse_args()
    detail, summary = evaluate(args.root.resolve(), args.binary.resolve())
    args.output_dir.mkdir(parents=True, exist_ok=True)
    write_tsv(args.output_dir / "production-lexical-details.tsv", detail)
    write_tsv(args.output_dir / "production-lexical-summary.tsv", summary)
    for row in summary:
        print("\t".join(str(row[key]) for key in summary[0]))


if __name__ == "__main__":
    main()
