#!/usr/bin/env python3
"""Measure cold-start, RSS and query P95 on a synthetic repository."""
from __future__ import annotations

import argparse
import json
import os
import resource
import statistics
import subprocess
import tempfile
import time
from pathlib import Path


def percentile(values: list[float], p: float) -> float:
    if not values:
        return 0.0
    ordered = sorted(values)
    index = min(len(ordered) - 1, max(0, int((len(ordered) * p + 0.999999) - 1)))
    return ordered[index]


def write_repo(root: Path, files: int) -> None:
    src = root / "src"
    src.mkdir(parents=True)
    (root / "Cargo.toml").write_text(
        "[package]\nname='scale'\nversion='0.0.0'\nedition='2021'\n", encoding="utf-8"
    )
    for i in range(files):
        (src / f"mod_{i:05d}.rs").write_text(
            f"pub fn item_{i:05d}(x: usize) -> usize {{ x + {i} }}\n"
            f"pub fn caller_{i:05d}() -> usize {{ item_{i:05d}(1) }}\n",
            encoding="utf-8",
        )
    subprocess.check_call(["git", "init", "-q"], cwd=root)
    subprocess.check_call(["git", "add", "."], cwd=root)
    subprocess.check_call(
        ["git", "-c", "user.email=scale@example.com", "-c", "user.name=scale", "commit", "-qm", "init"],
        cwd=root,
    )


def rss_kb() -> int:
    return resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss


def run(binary: Path, project: Path, db: Path, home: Path, args: list[str]) -> subprocess.CompletedProcess[str]:
    env = os.environ.copy()
    env.setdefault("MEMORA_SIDECAR", "off")
    return subprocess.run(
        [str(binary), "--project", str(project), "--db", str(db), "--home", str(home), *args],
        check=True,
        capture_output=True,
        text=True,
        env=env,
    )


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--files", type=int, default=400)
    parser.add_argument("--queries", type=int, default=20)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp)
        project = tmp_path / "repo"
        db = tmp_path / "index.db"
        home = tmp_path / "home"
        home.mkdir()
        write_repo(project, args.files)
        started = time.perf_counter()
        run(args.binary, project, db, home, ["code-index"])
        ready_s = time.perf_counter() - started
        queries = [f"item_{i:05d}" for i in range(min(args.queries, args.files))]
        run(args.binary, project, db, home, ["code", "--lexical", queries[0]])
        samples = []
        hits = 0
        for query in queries:
            t0 = time.perf_counter()
            result = run(args.binary, project, db, home, ["code", "--lexical", "--limit", "5", query])
            samples.append((time.perf_counter() - t0) * 1000)
            payload = json.loads(result.stdout)
            paths = [hit.get("path", "") for hit in payload.get("hits", [])]
            hits += int(any(query.replace("item_", "mod_") in path or query in json.dumps(payload) for path in paths) or query in result.stdout)
        report = {
            "files": args.files,
            "first_ready_s": round(ready_s, 3),
            "query_p50_ms": round(statistics.median(samples), 2),
            "query_p95_ms": round(percentile(samples, 0.95), 2),
            "rss_kb": rss_kb(),
            "lexical_hits": hits,
            "queries": len(queries),
        }
        text = json.dumps(report, indent=2)
        print(text)
        if args.out:
            args.out.write_text(text + "\n", encoding="utf-8")
        if args.files >= 10000 and ready_s > 5:
            raise SystemExit(f"first-ready {ready_s:.3f}s exceeds 5s")
        if report["query_p95_ms"] > 80 and args.files >= 10000:
            raise SystemExit(f"query P95 {report['query_p95_ms']} ms exceeds 80 ms")


if __name__ == "__main__":
    main()
