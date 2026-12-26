#!/usr/bin/env python3
"""Measure cold-start, RSS and query P95 on a synthetic repository."""
from __future__ import annotations

import argparse
import json
import os
import resource
import select
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

INDEX_TIMEOUT = 120
QUERY_TIMEOUT = 15
GIT_TIMEOUT = 30
MCP_TIMEOUT = 20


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
    subprocess.check_call(["git", "init", "-q"], cwd=root, timeout=GIT_TIMEOUT)
    subprocess.check_call(["git", "add", "."], cwd=root, timeout=GIT_TIMEOUT)
    subprocess.check_call(
        ["git", "-c", "user.email=scale@example.com", "-c", "user.name=scale", "commit", "-qm", "init"],
        cwd=root,
        timeout=GIT_TIMEOUT,
    )


def rss_kb() -> int:
    return resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss


def run(
    binary: Path,
    project: Path,
    db: Path,
    home: Path,
    args: list[str],
    timeout: float,
) -> subprocess.CompletedProcess[str]:
    env = os.environ.copy()
    env.setdefault("MEMORA_SIDECAR", "off")
    return subprocess.run(
        [str(binary), "--project", str(project), "--db", str(db), "--home", str(home), *args],
        check=True,
        capture_output=True,
        text=True,
        env=env,
        timeout=timeout,
    )


def hit_path(payload: dict, query: str) -> bool:
    expected = f"src/mod_{query.removeprefix('item_')}.rs"
    for hit in payload.get("hits", []):
        path = hit.get("path") or ""
        if path == expected or path.endswith("/" + expected):
            return True
    return False


class McpClient:
    def __init__(self, binary: Path, project: Path, db: Path, home: Path):
        env = os.environ.copy()
        env.setdefault("MEMORA_SIDECAR", "off")
        self.proc = subprocess.Popen(
            [
                str(binary),
                "--project",
                str(project),
                "--db",
                str(db),
                "--home",
                str(home),
                "mcp",
                "--code",
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
        )
        self.seq = 0
        self.rpc(
            "initialize",
            protocolVersion="2025-06-18",
            capabilities={},
            clientInfo={"name": "scale-bench", "version": "1"},
        )
        assert self.proc.stdin is not None
        self.proc.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
        self.proc.stdin.flush()
        self.rpc("tools/list")

    def rpc(self, method: str, **params):
        self.seq += 1
        seq = self.seq
        assert self.proc.stdin is not None and self.proc.stdout is not None
        self.proc.stdin.write(json.dumps({"jsonrpc": "2.0", "id": seq, "method": method, "params": params}) + "\n")
        self.proc.stdin.flush()
        deadline = time.monotonic() + MCP_TIMEOUT
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                self.close()
                raise TimeoutError(f"MCP {method} exceeded {MCP_TIMEOUT}s")
            ready, _, _ = select.select([self.proc.stdout], [], [], remaining)
            if not ready:
                self.close()
                raise TimeoutError(f"MCP {method} exceeded {MCP_TIMEOUT}s")
            line = self.proc.stdout.readline()
            if not line:
                err = self.proc.stderr.read() if self.proc.stderr else ""
                raise RuntimeError(f"MCP server exited: {err}")
            reply = json.loads(line)
            if reply.get("id") != seq:
                continue
            if "error" in reply or reply.get("result", {}).get("isError"):
                raise RuntimeError(reply)
            return reply["result"]

    def search(self, query: str, limit: int = 5) -> dict:
        result = self.rpc("tools/call", name="code.search", arguments={"query": query, "limit": limit})
        return json.loads(result["content"][0]["text"])

    def close(self) -> None:
        if self.proc.stdin:
            try:
                self.proc.stdin.close()
            except BrokenPipeError:
                pass
            self.proc.stdin = None
        if self.proc.poll() is None:
            try:
                self.proc.wait(timeout=2)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=2)


def measure_cli(binary: Path, project: Path, db: Path, home: Path, queries: list[str], expect_hit) -> tuple[list[float], int]:
    run(binary, project, db, home, ["code", "--lexical", queries[0]], QUERY_TIMEOUT)
    samples = []
    hits = 0
    for query in queries:
        t0 = time.perf_counter()
        result = run(
            binary,
            project,
            db,
            home,
            ["code", "--lexical", "--limit", "5", query],
            QUERY_TIMEOUT,
        )
        samples.append((time.perf_counter() - t0) * 1000)
        payload = json.loads(result.stdout)
        if not expect_hit(payload, query):
            raise SystemExit(f"CLI query {query} missed expected source file")
        hits += 1
    return samples, hits


def measure_mcp(binary: Path, project: Path, db: Path, home: Path, queries: list[str], expect_hit) -> tuple[list[float], int]:
    client = McpClient(binary, project, db, home)
    try:
        client.search(queries[0])
        samples = []
        hits = 0
        for query in queries:
            t0 = time.perf_counter()
            payload = client.search(query)
            samples.append((time.perf_counter() - t0) * 1000)
            if not expect_hit(payload, query):
                raise SystemExit(f"MCP query {query} missed expected source file")
            hits += 1
        return samples, hits
    finally:
        client.close()


def live_hit(payload: dict, query: str) -> bool:
    needle = query.lower()
    for hit in payload.get("hits", []):
        blob = " ".join(
            str(hit.get(key) or "") for key in ("path", "name", "qualified")
        ).lower()
        if needle in blob:
            return True
    return False


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--files", type=int, default=400)
    parser.add_argument("--queries", type=int, default=20)
    parser.add_argument("--live-project", type=Path)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp)
        home = tmp_path / "home"
        home.mkdir()
        if args.live_project:
            project = args.live_project.resolve()
            db = tmp_path / "index.db"
            started = time.perf_counter()
            run(args.binary, project, db, home, ["code-index"], INDEX_TIMEOUT)
            ready_s = time.perf_counter() - started
            queries = [
                "promote_before_cut",
                "lexical_accelerator",
                "AnnIndex",
                "rank_graph",
                "parse_files",
                "disable_maxscore",
                "Visibility",
                "replace_file",
                "search_bilingual",
                "TrackedTree",
                "CodeIndex",
                "graph_rank",
                "expand_calls",
                "recall_lexical",
                "definition_ids",
                "passage_rows",
                "stage_recall",
                "refresh_inner",
                "FileChecks",
                "IndexTimer",
                "extract_path_with",
                "link_scope",
                "search_inner",
                "run_search_pipeline",
                "rank_file_adjacency",
                "current_symbol_file",
                "verified_source",
                "IndexProfile",
                "ParsedFile",
                "refresh_modules",
                "with_maxscore",
                "refresh_and_optimize",
                "refresh_watched",
                "assign_ids",
                "with_expansion",
                "link_calls",
                "extract_new",
                "legacy_body_hashes",
                "fingerprint",
                "token_count",
            ][: max(1, args.queries)]
            expect = live_hit
        else:
            project = tmp_path / "repo"
            db = tmp_path / "index.db"
            write_repo(project, args.files)
            started = time.perf_counter()
            run(args.binary, project, db, home, ["code-index"], INDEX_TIMEOUT)
            ready_s = time.perf_counter() - started
            queries = [f"item_{i:05d}" for i in range(min(args.queries, args.files))]
            expect = hit_path
        cli_samples, cli_hits = measure_cli(args.binary, project, db, home, queries, expect)
        mcp_samples, mcp_hits = measure_mcp(args.binary, project, db, home, queries, expect)
        report = {
            "files": args.files if not args.live_project else None,
            "project": str(project),
            "first_ready_s": round(ready_s, 3),
            "cli_query_p50_ms": round(statistics.median(cli_samples), 2),
            "cli_query_p95_ms": round(percentile(cli_samples, 0.95), 2),
            "mcp_query_p50_ms": round(statistics.median(mcp_samples), 2),
            "mcp_query_p95_ms": round(percentile(mcp_samples, 0.95), 2),
            "query_p50_ms": round(statistics.median(mcp_samples), 2),
            "query_p95_ms": round(percentile(mcp_samples, 0.95), 2),
            "rss_kb": rss_kb(),
            "lexical_hits": cli_hits,
            "mcp_hits": mcp_hits,
            "queries": len(queries),
        }
        text = json.dumps(report, indent=2)
        print(text)
        if args.out:
            args.out.write_text(text + "\n", encoding="utf-8")
        if cli_hits != len(queries) or mcp_hits != len(queries):
            raise SystemExit("hit count mismatch")
        if not args.live_project and args.files <= 400:
            if ready_s > 30:
                raise SystemExit(f"400-file first-ready {ready_s:.3f}s exceeds 30s")
            if report["cli_query_p95_ms"] > 2000:
                raise SystemExit(f"400-file CLI query P95 {report['cli_query_p95_ms']} ms exceeds 2000 ms")
            if report["mcp_query_p95_ms"] > 2000:
                raise SystemExit(f"400-file MCP query P95 {report['mcp_query_p95_ms']} ms exceeds 2000 ms")
            if report["rss_kb"] > 512 * 1024:
                raise SystemExit(f"400-file RSS {report['rss_kb']} KiB exceeds 512 MiB")
        if not args.live_project and args.files >= 10000 and ready_s > 5:
            raise SystemExit(f"first-ready {ready_s:.3f}s exceeds 5s")
        if report["mcp_query_p95_ms"] > 80 and (args.live_project or args.files >= 10000):
            raise SystemExit(f"steady-state query P95 {report['mcp_query_p95_ms']} ms exceeds 80 ms")


if __name__ == "__main__":
    main()
