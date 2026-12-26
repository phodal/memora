"""Replay cross-domain discovery and recall using only synthetic, frozen inputs."""
import argparse
import json
import sqlite3
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

from check_shared_recall import ROOT, client, workbench


def sources(home, api, cases, target):
    folders = [home / "alpha", home / "beta"]
    for folder in folders:
        folder.mkdir()
    target.mkdir(exist_ok=True)
    paths = list(map(str, folders))
    extended = "once1" in cases[0]
    left = ("a", "decoy", "once1", "near1") if extended else ("a", "decoy")
    right = ("near2", "once2", "other", "b") if extended else ("other", "b")
    if "source" in cases[0]:
        # Identical independent sources isolate the effect of retrieval.
        left = right = ("source",)
    one = [c[k] for c in cases for k in left]
    two = [c[k] for c in reversed(cases) for k in right]
    codex = [{"type": "session_meta", "payload": {"cwd": paths[0], "id": "first"}}]
    codex.extend({"type": "response_item", "payload": {"type": "message", "role": "user", "content": t}}
                 for t in one)
    claude = [{"type": "user", "cwd": paths[1], "sessionId": "second",
               "message": {"role": "user", "content": t}} for t in two]
    for folder, records in [(".codex/sessions", codex), (".claude/projects/beta", claude)]:
        path = home / folder / "test.jsonl"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("".join(json.dumps(r) + "\n" for r in records), encoding="utf-8")
    api("open_folder", path=str(target))
    job = api("import_sessions", paths=paths)
    deadline = time.monotonic() + 20
    while job["running"]:
        assert time.monotonic() < deadline
        time.sleep(.05)
        job = api("session_progress")


def pair(item):
    return tuple(sorted(e["quote"].strip("。！；; ") for e in item["evidence"]))


def discover(binary, home, db, target, cases, embedding, rerank, semantic, chat=None, *, index=False):
    opts = dict(paths=[str(home / n) for n in ("alpha", "beta")])
    if semantic:
        opts["semantic"] = True
    if chat and semantic:
        opts["verify"] = True
    with workbench(binary, home, db) as api:
        def ready(report):
            deadline = time.monotonic() + 60
            while (report.get("discovery") or {}).get("checking"):
                assert time.monotonic() < deadline
                time.sleep(.2)
                report = api("session_patterns", **opts)
            return report

        sources(home, api, cases, target)
        with sqlite3.connect(db) as cx:
            settings = dict(chat=chat or 18884, embedding=embedding, rerank=rerank, model="")
            cx.execute("INSERT OR REPLACE INTO local_models VALUES(1,?)", (json.dumps(settings),))
        times = []
        for _ in range(6):
            start = time.perf_counter()
            report = api("session_patterns", **opts)
            if not times:
                print("initial ms", round((time.perf_counter() - start) * 1000, 2))
            report = ready(report)
            times.append(round((time.perf_counter() - start) * 1000, 2))
        if semantic:
            assert not report["discovery"].get("unavailable")
        def gold(k, l):
            return {tuple(sorted(c[t].strip("。！；; ") for t in (k, l))): i for i, c in enumerate(cases)}
        if "source" in cases[0]:
            expected, conflicts = gold("source", "source"), {}
        else:
            expected, conflicts = gold("a", "b"), gold("decoy", "other")
        found = {pair(item) for item in report["items"]}
        matches = sorted(expected[p] for p in found & expected.keys())
        print("discovery", semantic, matches, "conflicts", sorted(conflicts[p] for p in found & conflicts.keys()),
              "unexpected", len(found - expected.keys() - conflicts.keys()), "ms", times[0], statistics.median(times[1:]))
        if semantic and "once1" in cases[0]:
            with sqlite3.connect(db) as cx:
                texts = dict(cx.execute("SELECT r.occurrence,d.content FROM source_record r "
                                        "JOIN source_document d ON d.id=r.document_id"))
            labels = {tuple(sorted(texts[i].strip("。！；; ") for i in e["occurrences"])): e["label"]
                      for e in report["discovery"].get("decisions", [])}
            print("decisions", len(labels), "groups", len(found))
            for label, pairs in [("same", expected), ("conflict", conflicts),
                                 ("temporary", gold("once1", "once2")), ("other", gold("near1", "near2"))]:
                print(label, [labels.get(p, "skip") + ("+" if p in found else "") for p in pairs])
        # Simulate the human gate only on exact gold evidence pairs. No missing
        # pair is injected and no conflict is approved, even for the baseline.
        grant_ms = []
        started = time.monotonic()
        for count, p in enumerate(sorted(found & expected.keys()), 1):
            case = cases[expected[p]]
            def current():
                return next(item for item in report["items"] if pair(item) == p)
            for _ in range(2):
                item = current()
                source = next(e for e in item["evidence"] if e["memory"] is None)
                report = ready(api("confirm_pattern_source", key=item["key"],
                                   occurrence=source["occurrence"], **opts))
            key = current()["key"]
            report = ready(api("review_pattern", key=key, approve=True, **opts))
            for channel in ("hook", "mcp"):
                grant_start = time.monotonic()
                api("grant_shared", grant=dict(key=key, target=str(target), channel=channel,
                                               condition=case["topic"], summary=case["summary"], semantic=True))
                grant_ms.append((time.monotonic() - grant_start) * 1000)
            # Wait outside timed scans. A long queue of synthetic approvals
            # can otherwise race the best-effort background vector writes.
            with sqlite3.connect(db) as cx:
                deadline = time.monotonic() + 10
                while (not cx.execute("SELECT 1 FROM sqlite_schema WHERE name='shared_vectors'").fetchone()
                       or cx.execute("SELECT count(*) FROM shared_vectors").fetchone()[0] < 2 * count):
                    assert time.monotonic() < deadline
                    time.sleep(.05)
        if index:
            assert chat and grant_ms
            with sqlite3.connect(db) as cx:
                deadline = time.monotonic() + 180
                while True:
                    n, size = cx.execute("SELECT count(*),sum(length(data)+length(probe)) FROM shared_facets").fetchone()
                    if n == len(grant_ms):
                        break
                    assert time.monotonic() < deadline, (n, len(grant_ms))
                    time.sleep(.05)
            print("index rows", n, "bytes", size, "seconds", round(time.monotonic()-started, 2),
                  "grant ms median/max", round(statistics.median(grant_ms), 2), round(max(grant_ms), 2))
    with workbench(binary, home, db) as api:
        saved = api("saved_patterns")
        assert len(saved["items"]) == len(matches)
        assert len(saved["grants"]) == 2 * len(matches)
        if semantic:
            with sqlite3.connect(db) as cx:
                for item in saved["items"]:
                    for e in item["evidence"]:
                        # One project's phrasing must never be adopted in the other.
                        assert cx.execute("SELECT project,content FROM memory WHERE id=?", (e["memory"],)
                                          ).fetchone() == (e["project"], e["quote"])
    return matches


def replay(binary, db, target, cases):
    with client(target, db, "codex", binary=binary) as call:
        for key in ("query", "unrelated"):
            hits, times = [], []
            for case in cases:
                task = case[key]
                start = time.perf_counter()
                text = call("memory.recall", task=task)["text"]
                times.append((time.perf_counter() - start) * 1000)
                cmd = [binary, "--db", db, "--project", target, "hook", "prompt-submit"]
                raw = subprocess.check_output(cmd, text=True, input=json.dumps(
                    dict(prompt=task, cwd=str(target), hook_event_name="UserPromptSubmit")))
                def labels(s):
                    return [j for j, c in enumerate(cases) if c["summary"] in s]
                assert labels(raw) == labels(text)
                hits.append(labels(text))
            correct = sum(hit == ([i] if key == "query" else []) for i, hit in enumerate(hits))
            print(key, hits, "correct", correct, "/", len(hits), "ms", round(statistics.median(times), 2))


def cases(prefix="discovery"):
    return [c for name in ("codex", "claude") for c in
            json.loads((ROOT / f"eval/memory-recall/{prefix}-{name}.json").read_text(encoding="utf-8"))]


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--embedding-port", type=int, required=True)
    parser.add_argument("--rerank-port", type=int, required=True)
    parser.add_argument("--chat-port", type=int, help="Compare semantic clustering with local verification")
    parser.add_argument("--suite", choices=["discovery", "equivalence", "holdout"])
    args = parser.parse_args()
    data = cases(args.suite or ("holdout" if args.chat_port else "discovery"))
    for exe, enabled in [(args.baseline, False), (args.binary, True)]:
        if exe:
            with tempfile.TemporaryDirectory() as location:
                root = Path(location).resolve()
                database, consumer = root / "local.db", root / "consumer"
                discover(exe, root, database, consumer, data, args.embedding_port, args.rerank_port,
                         enabled or bool(args.chat_port), args.chat_port if enabled else None)
                replay(exe, database, consumer, data)
                with workbench(exe, root, database) as api:
                    for item in api("saved_patterns")["items"]:
                        api("revoke_pattern", key=item["key"])
                    assert not api("saved_patterns")["grants"]
                if enabled:
                    with client(consumer, database, "codex", binary=exe) as call:
                        for case in data:
                            assert not call("memory.recall", task=case["query"]).get("shared_context")
