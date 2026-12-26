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
    one = [c[k] for c in cases for k in ("a", "decoy")]
    two = [c[k] for c in reversed(cases) for k in ("other", "b")]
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


def discover(binary, home, db, target, cases, embedding, rerank, semantic):
    opts = dict(paths=[str(home / n) for n in ("alpha", "beta")])
    if semantic:
        opts["semantic"] = True
    with workbench(binary, home, db) as api:
        sources(home, api, cases, target)
        with sqlite3.connect(db) as cx:
            settings = dict(chat=18884, embedding=embedding, rerank=rerank, model="")
            cx.execute("INSERT OR REPLACE INTO local_models VALUES(1,?)", (json.dumps(settings),))
        times = []
        for _ in range(6):
            start = time.perf_counter()
            report = api("session_patterns", **opts)
            times.append(round((time.perf_counter() - start) * 1000, 2))
        if semantic:
            assert not report["discovery"]["unavailable"]
        def gold(k, l):
            return {tuple(sorted(c[t].strip("。！；; ") for t in (k, l))): i for i, c in enumerate(cases)}
        expected, conflicts = gold("a", "b"), gold("decoy", "other")
        found = {pair(item) for item in report["items"]}
        matches = sorted(expected[p] for p in found & expected.keys())
        print("discovery", semantic, matches, "conflicts", sorted(conflicts[p] for p in found & conflicts.keys()),
              "unexpected", len(found - expected.keys() - conflicts.keys()), "ms", times[0], statistics.median(times[1:]))
        # Simulate the human gate only on exact gold evidence pairs. No missing
        # pair is injected and no conflict is approved, even for the baseline.
        for p in sorted(found & expected.keys()):
            case = cases[expected[p]]
            def current():
                return next(item for item in report["items"] if pair(item) == p)
            for _ in range(2):
                item = current()
                source = next(e for e in item["evidence"] if e["memory"] is None)
                report = api("confirm_pattern_source", key=item["key"], occurrence=source["occurrence"], **opts)
            key = current()["key"]
            report = api("review_pattern", key=key, approve=True, **opts)
            for channel in ("hook", "mcp"):
                api("grant_shared", grant=dict(key=key, target=str(target), channel=channel,
                                               condition=case["topic"], summary=case["summary"], semantic=True))
        with sqlite3.connect(db) as cx:
            if matches:
                deadline = time.monotonic() + 10
                while (not cx.execute("SELECT 1 FROM sqlite_schema WHERE name='shared_vectors'").fetchone()
                       or cx.execute("SELECT count(*) FROM shared_vectors").fetchone()[0] < 2 * len(matches)):
                    assert time.monotonic() < deadline
                    time.sleep(.05)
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
            print(key, hits, "ms", round(statistics.median(times), 2))


def cases():
    return [c for name in ("codex", "claude") for c in
            json.loads((ROOT / f"eval/memory-recall/discovery-{name}.json").read_text(encoding="utf-8"))]


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--embedding-port", type=int, required=True)
    parser.add_argument("--rerank-port", type=int, required=True)
    args = parser.parse_args()
    for exe, enabled in [(args.baseline, False), (args.binary, True)]:
        if exe:
            with tempfile.TemporaryDirectory() as location:
                root = Path(location).resolve()
                database, consumer = root / "local.db", root / "consumer"
                discover(exe, root, database, consumer, cases(), args.embedding_port, args.rerank_port, enabled)
                replay(exe, database, consumer, cases())
                with workbench(exe, root, database) as api:
                    for item in api("saved_patterns")["items"]:
                        api("revoke_pattern", key=item["key"])
                    assert not api("saved_patterns")["grants"]
                if enabled:
                    with client(consumer, database, "codex", binary=exe) as call:
                        for case in cases():
                            assert not call("memory.recall", task=case["query"]).get("shared_context")
