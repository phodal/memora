"""Reproduce Memora retrieval on a pinned, public snapshot. No personal DB access."""
import argparse
import csv
import json
from pathlib import Path
import re
import sqlite3
from statistics import median
import subprocess
import sys
from tempfile import TemporaryDirectory
from time import perf_counter
from threading import Event, Thread

ROOT = Path(__file__).resolve().parents[1]
REV = "28c65525a1a5b6b5b3aa36e4d41d48457d60a171"
CASES = []
for group in ("memora", "holdout"):
    with (ROOT / f"eval/{group}.tsv").open() as src:
        CASES.extend(dict(case, group=group) for case in csv.DictReader(src, delimiter="\t"))


SUPPORTED = {".rs", ".js", ".jsx", ".cjs", ".mjs", ".ts", ".tsx", ".cts", ".mts", ".py"}


def snapshot(tmp, source_only=False):
    repo = tmp / "public"
    repo.mkdir()
    data = subprocess.check_output(["git", "archive", REV], cwd=ROOT)
    subprocess.run(["tar", "-x"], input=data, cwd=repo, check=True)
    if source_only:
        for path in repo.rglob("*"):
            if path.is_symlink() or (path.is_file() and path.suffix not in SUPPORTED):
                path.unlink()
    subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
    subprocess.run(["git", "add", "-f", "."], cwd=repo, check=True)
    return repo


def import_session(source, target, repo):
    # Project relocation changes only cwd metadata. Drop all tools and non-chat events.
    active = False
    with source.open() as src, target.open("w") as out:
        for i, line in enumerate(src):
            event = json.loads(line)
            payload = event.get("payload", {})
            if i == 0 and (event["type"] != "session_meta" or payload.get("cwd") != str(ROOT)):
                raise ValueError("Expected a Memora project session")
            if event["type"] in ("session_meta", "turn_context"):
                active = payload.get("cwd") == str(ROOT)
                event["payload"] = {"cwd": str(repo) if active else None}
            elif not (active and event["type"] == "response_item" and
                      payload.get("type") == "message" and payload.get("role") in ("user", "assistant")):
                continue
            print(json.dumps(event, ensure_ascii=False), file=out)


def local(repo, tmp, args):
    db = tmp / "bench.db"

    def run(*command):
        raw = subprocess.check_output([args.binary, "--db", db, "--home", tmp / "home",
                                       "--project", repo, *command], timeout=600)
        return json.loads(raw)

    sessions = tmp / "home/.codex/sessions"
    sessions.mkdir(parents=True)
    for i, path in enumerate(args.session):
        import_session(path, sessions / f"{i}.jsonl", repo)
    scan = run("scan")
    print("Imported messages", scan["observations"], file=sys.stderr)
    variants = [("lexical", ["--lexical"])]
    if args.embedding_port:
        settings = json.dumps(dict(embedding=args.embedding_port, chat=args.rerank_port or 18884, model=""))
        with sqlite3.connect(db) as conn:
            conn.execute("INSERT INTO local_models VALUES(1,?)", (settings,))
        if args.session:
            run("embed", "--history")
        variants.append(("hybrid", []))
    print(run("code-index", *(["--embed"] if args.embedding_port else [])), file=sys.stderr)
    if args.session:
        variants.append(("history", ["--history"]))
    if args.ablation:
        variants = [(f"chunks-{name}", [*flags, "--no-expand"]) for name, flags in variants] + variants
    if args.rerank_port:
        variants.append(("rerank", ["--rerank"]))
    initial = {}
    for variant, flags in variants:
        for i, case in enumerate(CASES):
            start = perf_counter()
            result = run("code", case["query"], "--limit", "12", *flags)
            ms = 1000 * (perf_counter() - start)
            if result["offline"] or (args.embedding_port and "--lexical" not in flags and not result["semantic"]):
                raise RuntimeError("Missing embeddings or offline model")
            hits = result["hits"]
            picked = "-"
            if args.rerank_port and variant == "hybrid":
                initial[i] = hits
            if variant == "rerank":
                decision = result.get("rerank", {})
                if decision.get("status") != "selected" or result["history"]:
                    raise RuntimeError(f"Missing code-only reranking on question {i+1}")
                picked = decision["original_rank"]
                expected = initial[i].copy()
                expected.insert(0, expected.pop(picked - 1))
                if hits != expected:
                    raise RuntimeError(f"Unexpected change in the candidate list on question {i+1}")
            symbol_rank = next((k for k, h in enumerate(hits, 1) if h["path"] == case["path"]
                                and h["name"].split("::")[-1] == case["symbol"]
                                and ("line" not in case or h["start"] == int(case["line"]))), 0)
            record = row(variant, i, [h["path"] for h in hits], ms, symbol_rank,
                         sum(bool(h["references"]) for h in hits[:5]))
            if args.rerank_port:
                record.append(picked)
            yield record


def row(provider, i, paths, ms, symbol="-", references="-"):
    paths = list(dict.fromkeys(paths))[:5]
    case = CASES[i]
    rank = paths.index(case["path"]) + 1 if case["path"] in paths else 0
    return [provider, case["group"], i+1, rank, symbol, references, round(ms, 1), ",".join(paths)]


def augment_rows(i, result, ms):
    if result.get("isError") or "content" not in result:
        raise RuntimeError(f"Augment failed on question {i+1}")
    body = "\n".join(block["text"] for block in result["content"] if block["type"] == "text")
    paths = re.findall(r"^Path: (.+)$", body, re.MULTILINE)
    if not paths:
        raise ValueError(f"Missing Augment paths on question {i+1}")
    yield row("auggie", i, paths, ms)
    yield row("auggie-source", i, [p for p in paths if Path(p).suffix in SUPPORTED], ms)


def augment(repo, parse=augment_rows, *, require_index=False, raw_dir=None):
    # A separate run only ever sees the public archive. No private history inputs.
    cmd = ["auggie", "--mcp", "--workspace-root", str(repo), "--no-discover-workspaces",
           "--no-session", "--no-extensions", "--no-skills", "--no-rules"]
    if raw_dir is not None:
        raw_dir = Path(raw_dir)
        raw_dir.mkdir(parents=True, exist_ok=True)
    ready = Event()
    if require_index:
        cmd.append("--wait-for-indexing")

    def observe(stream):
        for line in stream:
            print(line, end="", file=sys.stderr, flush=True)
            if "Workspace indexing complete:" in line:
                ready.set()

    with subprocess.Popen(cmd, cwd=repo, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE if require_index else None, text=True) as proc:
        if require_index:
            Thread(target=observe, args=(proc.stderr,), daemon=True).start()

        def call(seq, method, params):
            msg = dict(jsonrpc="2.0", method=method, params=params)
            if seq:
                msg["id"] = seq
            started = perf_counter()
            print(json.dumps(msg), file=proc.stdin, flush=True)
            if seq:
                for line in proc.stdout:
                    reply = json.loads(line)
                    if reply.get("id") == seq:
                        if raw_dir is not None:
                            label = {
                                1: "initialize",
                                2: "tools-list",
                                10000: "warmup",
                            }.get(seq, f"query-{seq - 2:03d}")
                            path = raw_dir / f"{seq:05d}-{label}.json"
                            path.write_text(
                                json.dumps(
                                    {
                                        "request": msg,
                                        "response": reply,
                                        "elapsed_ms": round((perf_counter() - started) * 1000, 2),
                                    },
                                    ensure_ascii=False,
                                    indent=2,
                                )
                                + "\n"
                            )
                        return reply["result"]
                raise RuntimeError("MCP connection closed")
        try:
            call(1, "initialize", dict(protocolVersion="2025-06-18", capabilities={},
                                       clientInfo=dict(name="memora-eval", version="1.0")))
            call(None, "notifications/initialized", {})
            call(2, "tools/list", {})
            if require_index:
                # A large archive can keep uploading even after a tool call returns.
                # Use a neutral warmup and exclude it from the scores.
                call(10000, "tools/call", dict(name="codebase-retrieval",
                     arguments=dict(information_request="Describe the repository layout.")))
                if not ready.wait(timeout=600):
                    raise RuntimeError("Missing Auggie workspace indexing confirmation")
            for i, case in enumerate(CASES):
                start = perf_counter()
                result = call(3+i, "tools/call", dict(name="codebase-retrieval",
                              arguments=dict(information_request=case["query"])))
                yield from parse(i, result, (perf_counter()-start)*1000)
        finally:
            proc.terminate()


def report(rows):
    out = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    columns = "provider group id file_rank5 symbol_rank12 links5 ms files5".split()
    if len(rows[0]) > len(columns):
        columns.append("selected_rank")
    out.writerow(columns)
    out.writerows(rows)
    for name in dict.fromkeys(r[0] for r in rows):
        for group in [*dict.fromkeys(r[1] for r in rows), "all"]:
            subset = [r for r in rows if r[0] == name and group in (r[1], "all")]
            ranks = [r[3] for r in subset]
            hits = [sum(0 < rank <= k for rank in ranks) for k in (1, 3, 5)]
            mrr = sum(1/rank for rank in ranks if rank)/len(ranks)
            print(name, group, len(ranks), hits, round(mrr, 3), round(median(r[6] for r in subset), 1), file=sys.stderr)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/memora")
    parser.add_argument("--embedding-port", type=int)
    parser.add_argument("--session", type=Path, action="append", default=[])
    parser.add_argument("--ablation", action="store_true", help="also measure chunks without call expansion")
    parser.add_argument("--auggie", action="store_true", help="index public snapshot with Augment instead")
    parser.add_argument("--raw-dir", type=Path,
                        help="save Auggie requests and JSON-RPC responses under this directory")
    parser.add_argument("--rerank-port", type=int, help="also run code reranking with a local chat model")
    rounds = parser.add_mutually_exclusive_group()
    rounds.add_argument("--specific", action="store_true", help="16 additional source-only behavior questions")
    rounds.add_argument("--second", action="store_true", help="new code-only questions excluding the earlier sets")
    rounds.add_argument("--blind", action="store_true", help="fixed 32 questions, source-only archive, no history")
    args = parser.parse_args()
    if args.rerank_port is not None and (not args.embedding_port or not 1 <= args.rerank_port <= 65535):
        parser.error("--rerank-port requires --embedding-port and a valid chat port")
    source_only = args.blind or args.second or args.specific
    if source_only:
        if args.session:
            parser.error("Blind evaluation excludes session history")
        group = "specific" if args.specific else ("second" if args.second else "blind")
        folder = "blind" if args.blind else "rerank"
        filename = "specific.tsv" if args.specific else "cases.tsv"
        with (ROOT / "eval" / folder / filename).open() as fp:
            CASES = [dict(case, group=group) for case in csv.DictReader(fp, delimiter="\t")]
        count = 16 if args.specific else 32
        if len(CASES) != count or len({c["path"] for c in CASES}) != count:
            parser.error(f"Expected {count} different target files")
    if args.auggie and (args.session or args.embedding_port or args.ablation):
        parser.error("Auggie cannot be combined with local history or embeddings")
    if args.raw_dir is not None and not args.auggie:
        parser.error("--raw-dir requires --auggie")
    with TemporaryDirectory() as folder:
        tmp = Path(folder).resolve()
        repo = snapshot(tmp, source_only=source_only)
        report(list(augment(repo, raw_dir=args.raw_dir) if args.auggie else local(repo, tmp, args)))
