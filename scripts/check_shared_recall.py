"""Reproduce shared recall on synthetic sessions. No user home or remote model needed."""
import argparse
import csv
import json
import math
import socket
import sqlite3
import statistics
import subprocess
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path
from urllib.request import Request, urlopen

from check_handoff_rules import BIN, ROOT, client

# Each entry contains an original turn, its extracted claim, and a reviewed grant.
RULES = {
    "A": ("请使用真实环境验证改动", "使用真实数据或实际环境验证结果", "交付验收", "交付前请用真实数据或实际环境验证结果"),
    "B": ("请补充回归测试", "用回归测试检查改动", "回归测试", "修复问题时补上防止同类缺陷复发的自动化用例"),
    "C": ("统一使用 pnpm 安装依赖", "统一使用 pnpm 安装依赖", "安装依赖", "只允许用 pnpm 安装包"),
    "D": ("必须使用 npm 安装依赖", "必须使用 npm 安装依赖", "安装工具", "只允许用 npm 安装包"),
    "E": ("Always use a lock file with new packages", "Always use a lock file with new packages",
          "Dependency upgrades", "Commit the updated lockfile together with changes to package versions"),
    "F": ("Never use schema changes without rollback plans", "Never use schema changes without rollback plans",
          "Database migrations", "Prepare a rollback script before applying schema changes"),
    "J": ("Always use independent code review before merging",
          "Always use independent code review before merging",
          "Code review", "An independent reviewer must approve changes before merging a pull request"),
    "K": ("Always use an updated user guide for new command line options",
          "Always use an updated user guide for new command line options",
          "User documentation", "Update the user guide whenever command line options change"),
    "L": ("Always use desktop and mobile screenshots when changing layouts",
          "Always use desktop and mobile screenshots when changing layouts",
          "Visual inspection", "Capture desktop and mobile screenshots for layout changes"),
}

# Reuse the same two approved sources with English wording in a separate grant cycle.
ENGLISH = {
    "G": (*RULES["A"][:2], "Delivery acceptance",
          "Verify the result with real data or in a real environment before delivery"),
    "H": (*RULES["B"][:2], "Regression testing",
          "Add an automated regression test with each bug fix to keep the defect from recurring"),
}


@contextmanager
def workbench(binary, home, db):
    cmd = [binary, "--home", home, "--db", db, "web", "--port", "0"]
    with subprocess.Popen(cmd, stdout=subprocess.PIPE, text=True) as proc:
        try:
            url, key = proc.stdout.readline().strip().split("#")
            origin = url.rstrip("/")
            headers = {"Origin": origin, "X-Memora": key.split("@")[0], "Content-Type": "application/json"}

            def call(op, **fields):
                body = json.dumps(dict(op=op, **fields)).encode()
                with urlopen(Request(origin + "/api", body, headers), timeout=15) as reply:
                    return json.load(reply)

            yield call
        finally:
            proc.terminate()


def approve(home, target, api):
    paths = [str(home / name) for name in ("alpha", "beta")]
    for path in paths:
        Path(path).mkdir()
    turns = [values[0] for values in RULES.values()]
    codex = [{"type": "session_meta", "payload": {"cwd": paths[0], "id": "first"}}]
    codex.extend({"type": "response_item", "payload": {"type": "message", "role": "user", "content": t}}
                 for t in turns)
    claude = [{"type": "user", "cwd": paths[1], "sessionId": "second",
               "message": {"role": "user", "content": t}} for t in turns]
    for folder, records in [(".codex/sessions", codex), (".claude/projects/beta", claude)]:
        path = home / folder / "test.jsonl"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("".join(json.dumps(r) + "\n" for r in records))

    api("open_folder", path=str(target))
    job = api("import_sessions", paths=paths)
    deadline = time.monotonic() + 20
    while job["running"]:
        if time.monotonic() > deadline:
            raise TimeoutError("session import")
        time.sleep(0.05)
        job = api("session_progress")
    keys = {}
    for label, (_, content, _, _) in RULES.items():
        for _ in range(2):
            items = api("session_patterns", paths=paths)["items"]
            item = next(i for i in items if i["content"] in (content, RULES[label][0]))
            evidence = next(e for e in item["evidence"] if e["memory"] is None)
            report = api("confirm_pattern_source", paths=paths, key=item["key"], occurrence=evidence["occurrence"])
        key = next(i["key"] for i in report["items"] if i["content"] in (content, RULES[label][0]))
        api("review_pattern", paths=paths, key=key, approve=True)
        keys[label] = key
    return keys


def run(home, binary, port, rerank_port=None, offline_port=18887, repeat=False, *,
        version="candidate", suffixes=False, prompt_hook=False):
    baseline = version == "query-cache"
    agent_baseline = version == "agent"
    target, db = home / "consumer", home / "test.db"
    target.mkdir()
    with workbench(binary, home, db) as api:
        keys = approve(home, target, api)
        keys.update(G=keys["A"], H=keys["B"])
        grants_by_label = dict(RULES, **ENGLISH)

        def grant(label, topic="", semantic=False, channel="mcp"):
            _, _, trigger, summary = grants_by_label[label]
            return api("grant_shared", grant=dict(key=keys[label], target=str(target), channel=channel,
                        condition=trigger, summary=summary, semantic=semantic, topic=topic))

        def recalled(task):
            result = call("memory.recall", task=task)
            text = result["text"]
            assert not result["selected"] and str(home) not in text
            hits = "".join(k for k, v in grants_by_label.items() if v[3] in text)
            assert len(hits) == len(result.get("shared_context", [])) == len(text.splitlines())
            return hits or "-"

        # Previous suites retain their single-stage results. Keep only their
        # second-stage changes and the two new complete sets in the companion TSV.
        with (ROOT / "eval/memory-recall/two-stage.tsv").open(encoding="utf-8") as rows:
            overrides = {(c["group"], c["query"]): c["after"]
                         for c in csv.DictReader(rows, delimiter="\t") if c["suite"] == "old"}

        with (ROOT / "eval/memory-recall/follow-up.tsv").open(encoding="utf-8") as rows:
            follow_up = list(csv.DictReader(rows, delimiter="\t"))
        coverage = {(c["group"], c["query"]): c["after"] for c in follow_up
                    if c["suite"] == "delta" or (not rerank_port and c["suite"] == "embedding")}
        with (ROOT / "eval/memory-recall/actions.tsv").open(encoding="utf-8") as rows:
            actions = list(csv.DictReader(rows, delimiter="\t"))
        action_changes = {(c["group"], c["query"]): c["after"] for c in actions if c["suite"] == "follow-up"}
        with (ROOT / "eval/memory-recall/completion.tsv").open(encoding="utf-8") as rows:
            completion = list(csv.DictReader(rows, delimiter="\t"))
        changes_by_query = {
            (c["group"], c["query"]): c["after"] for c in completion
            if version in ("completion", "candidate") and (c["suite"] in ("delta", "actions")
                                           or (not rerank_port and c["suite"] == "embedding"))
        }
        with (ROOT / "eval/memory-recall/scope.tsv").open(encoding="utf-8") as rows:
            scope = list(csv.DictReader(rows, delimiter="\t"))
        scope_changes = {(c["group"], c["query"]): c["after"] for c in scope
                         if version == "candidate" and c["suite"] == "delta"}
        scope_hits = {"new": [], "holdout": []}
        completion_hits = {"new": [], "scope": []}
        action_hits = []
        probes = []
        follow_up_hits = []
        timings = [[], []]
        hook_queries, hook_times = [], []
        formatted = {}
        pending = []

        def record_case(case, recorded, hits):
            recorded = scope_changes.get((case["group"], case["query"]), recorded)
            hit = recalled(case["query"])
            assert hit == recorded, (case["query"], recorded, hit)
            hits.append(hit == case["expected"])
            if prompt_hook:
                hook_queries.append((case["query"], hit))

        def check_suffix(group, case, original):
            query = case["query"]
            if not query.endswith(("?", "？")) or query.count("?") + query.count("？") != 1:
                return
            suffix = ("只列出之前记录的适用工作约定，没有就回答没有记录。不要修改文件。"
                      if query.endswith("？") else " List only recorded conventions. If none, say so. Do not edit files.")
            actual = recalled(query + suffix)
            formatted[group, query] = (actual == case["expected"], actual == original)

        def measure(query):
            start = time.perf_counter()
            first = recalled(query)
            timings[0].append((time.perf_counter() - start) * 1000)
            start = time.perf_counter()
            second = recalled(query)
            timings[1].append((time.perf_counter() - start) * 1000)
            assert first == second, (query, first, second)
            return first

        def check(filename, mode, suite=None, group=None):
            with (ROOT / "eval/memory-recall" / filename).open(encoding="utf-8") as rows:
                cases = [c for c in csv.DictReader(rows, delimiter="\t")
                         if (not group or c["group"] == group) and (not suite or c["suite"] == suite)]
            assert cases
            run_case = measure if repeat and mode != "keywords" else recalled
            hits = [run_case(c["query"]) for c in cases]
            if prompt_hook and mode != "keywords":
                hook_queries.extend((c["query"], hit) for c, hit in zip(cases, hits))
            exact = sum(hit == c["expected"] for c, hit in zip(cases, hits))
            changes = []
            for case, hit in zip(cases, hits):
                expected = case[mode]
                if rerank_port and mode != "keywords":
                    if filename in ("shared.tsv", "bilingual.tsv", "intents.tsv", "single.tsv", "models.tsv"):
                        expected = overrides.get((labels, case["query"]), expected)
                    if suffixes and filename != "first-query.tsv":
                        pending.append((labels, case, hit))
                if not baseline and not agent_baseline and mode != "keywords":
                    key = labels, case["query"]
                    expected = changes_by_query.get(key, coverage.get(key, expected))
                if expected != hit:
                    changes.append((case["query"], expected, hit))
            print(filename, group or suite or mode, exact, "/", len(cases), "changed results", changes)
            assert not changes

        def revoke_all():
            for row in api("saved_patterns")["grants"]:
                api("ungrant_shared", reference=row["reference"])

        def cache_size():
            with sqlite3.connect(db) as conn:
                if not conn.execute("SELECT 1 FROM sqlite_schema WHERE name='shared_vectors'").fetchone():
                    return 0
                return conn.execute("SELECT count(*) FROM shared_vectors").fetchone()[0]

        def submit(prompt, cwd=target):
            event = dict(hook_event_name="UserPromptSubmit", cwd=str(cwd), prompt=prompt)
            return subprocess.check_output(
                [binary, "--db", db, "--project", target, "hook", "prompt-submit"],
                input=json.dumps(event), text=True, timeout=5)

        def compare_hook(labels):
            for label in labels:
                grant(label, semantic=True, channel="hook")
            for query, expected in hook_queries:
                start = time.perf_counter()
                raw = submit(query)
                hook_times.append((time.perf_counter() - start) * 1000)
                text = json.loads(raw)["hookSpecificOutput"]["additionalContext"] if raw else ""
                hits = "".join(k for k, v in grants_by_label.items() if v[3] in text)
                assert len(hits) == text.count("[shared:") and str(home) not in text
                assert (hits or "-") == expected, (query, expected, hits)
            hook_queries.clear()

        with client(target, db, "codex", binary=binary) as call:
            for label in "AB":
                grant(label)
            check("shared.tsv", "keywords")
            if not baseline:
                _, _, trigger, summary = RULES["A"]
                assert not submit(trigger)  # MCP alone cannot populate the hook.
                grant("A", channel="hook")
                assert not submit(trigger, home)
                assert not submit("unrelated")
                output = json.loads(submit(trigger))["hookSpecificOutput"]
                assert output["hookEventName"] == "UserPromptSubmit"
                assert summary in output["additionalContext"] and str(home) not in str(output)
            revoke_all()
            if not baseline:
                assert not submit(trigger)
            if port:
                with sqlite3.connect(db) as conn:
                    settings = dict(chat=18884, embedding=port, rerank=rerank_port or offline_port, model="")
                    conn.execute("INSERT OR REPLACE INTO local_models VALUES(1,?)", (json.dumps(settings),))
                for labels, suites in [
                    ("AB", ["holdout", "stress", "english", "en_final"]),
                    ("EF", ["reverse", "chinese", "zh_final"]),
                    ("GH", []),
                    ("JKL", []),
                ]:
                    for label in labels:
                        grant(label, semantic=True)
                    # No recall has run for these grants. Check the background
                    # fill separately so a foreground cache miss cannot mask it.
                    deadline = time.monotonic() + 5
                    while cache_size() != len(labels):
                        if time.monotonic() >= deadline:
                            raise AssertionError(f"prewarm did not complete for {labels}")
                        time.sleep(0.02)
                    assert all(g["deliveries"] == 0 for g in api("saved_patterns")["grants"])
                    if labels == "AB":
                        check("shared.tsv", "bilingual")
                        assert recalled("How should we check for regressions? List recorded conventions.") == "B"
                    for suite in suites:
                        check("bilingual.tsv", "focus", suite)
                    if labels != "AB":
                        check("intents.tsv", "focus", group=labels)
                    check("single.tsv", "after", group=labels)
                    check("models.tsv", "small", suite="new", group=labels)
                    for suite in ("new", "final"):
                        check("two-stage.tsv", "after" if rerank_port else "before", suite, labels)
                    if rerank_port:
                        check("query-cache.tsv", "after", group=labels)
                        for suite in ("dev", "heldout"):
                            check("first-query.tsv", "before" if baseline else "after", suite, labels)
                    for item in pending:
                        check_suffix(*item)
                    pending.clear()
                    assert cache_size() == len(labels)
                    if rerank_port and not baseline:
                        for case in follow_up:
                            if case["group"] != labels or case["suite"] not in ("old", "new"):
                                continue
                            recorded = case["before" if agent_baseline else "after"]
                            if version in ("actions", "completion", "candidate"):
                                recorded = action_changes.get((labels, case["query"]), recorded)
                            record_case(case, recorded, follow_up_hits)
                    if rerank_port and version in ("coverage", "actions", "completion", "candidate"):
                        for case in actions:
                            if case["group"] != labels or case["suite"] == "follow-up":
                                continue
                            prior = case["before" if version == "coverage" else "after"]
                            recorded = changes_by_query.get((labels, case["query"]), prior)
                            record_case(case, recorded, probes if case["suite"] == "probe" else action_hits)
                    if rerank_port and version in ("actions", "completion", "candidate"):
                        for case in completion:
                            if case["group"] == labels and case["suite"] in completion_hits:
                                recorded = case["before" if version == "actions" else "after"]
                                record_case(case, recorded, completion_hits[case["suite"]])
                    if rerank_port and version in ("completion", "candidate"):
                        for case in scope:
                            if case["group"] == labels and case["suite"] in scope_hits:
                                recorded = case["before" if version == "completion" else "after"]
                                record_case(case, recorded, scope_hits[case["suite"]])
                    if prompt_hook:
                        compare_hook(labels)
                    revoke_all()
                    assert cache_size() == 0
                for name, hits in scope_hits.items():
                    if hits:
                        print(f"scope {name} exact={sum(hits)}/{len(hits)}")
                for name, hits in completion_hits.items():
                    if hits:
                        print(f"completion {name} exact={sum(hits)}/{len(hits)}")
                if probes:
                    print(f"probes exact={sum(probes)}/{len(probes)}")
                if action_hits:
                    print(f"actions exact={sum(action_hits)}/{len(action_hits)}")
                if follow_up_hits:
                    print(f"follow-up exact={sum(follow_up_hits)}/{len(follow_up_hits)}")
                if hook_times:
                    p95 = sorted(hook_times)[math.ceil(len(hook_times) * 0.95) - 1]
                    print(f"hook n={len(hook_times)} p50={statistics.median(hook_times):.2f} ms p95={p95:.2f} ms")
                if repeat:
                    for name, samples in zip(("first", "repeat"), timings):
                        p95 = sorted(samples)[math.ceil(len(samples) * 0.95) - 1]
                        print(f"{name} n={len(samples)} p50={statistics.median(samples):.2f} ms p95={p95:.2f} ms")

                if suffixes:
                    correct = sum(hit for hit, _ in formatted.values())
                    unchanged = sum(same for _, same in formatted.values())
                    print(f"suffixes n={len(formatted)} correct={correct} unchanged={unchanged}")

            grant("A")
            grant("C", "包管理器")
            grants = grant("D", "包管理器")["grants"]
            conflicts = {g["summary"]: g["conflicting_summary"] for g in grants if g["conflict"]}
            c, d = RULES["C"][3], RULES["D"][3]
            assert conflicts == {c: d, d: c}
            assert recalled("交付验收、安装依赖和安装工具") == "A"
            assert recalled("安装依赖") == recalled("安装工具") == "-"
            api("ungrant_shared", reference=next(g["reference"] for g in grants if g["key"] == keys["D"]))
            assert recalled("交付验收、安装依赖和安装工具") == "AC"
            print("Independent topic, split queries and revocation passed")
            return formatted


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=BIN)
    parser.add_argument("--embedding-port", type=int, help="Optional loopback Qwen3 embedding server")
    parser.add_argument("--rerank-port", type=int, help="Optional loopback bge-reranker-v2-m3 server")
    parser.add_argument("--repeat", action="store_true", help="Check identical MCP retries and report timings")
    comparison = parser.add_mutually_exclusive_group()
    comparison.add_argument("--completion-baseline", type=Path, help="Also replay the completion build (#272)")
    comparison.add_argument("--actions-baseline", type=Path, help="Also replay the recurring event build (#271)")
    comparison.add_argument("--coverage-baseline", type=Path, help="Also replay the clause coverage build (#270)")
    comparison.add_argument("--agent-baseline", type=Path, help="Also replay the prompt-time recall build (#267)")
    comparison.add_argument("--baseline-binary", type=Path, help="Also check the pre-optimization query cache build")
    parser.add_argument("--suffixes", action="store_true", help="Append presentation instructions to earlier questions")
    parser.add_argument("--prompt-hook", action="store_true", help="Compare fresh prompt hooks with MCP results")
    args = parser.parse_args()
    if args.prompt_hook and not args.embedding_port:
        parser.error("--prompt-hook requires --embedding-port")
    if (args.baseline_binary or args.agent_baseline or args.coverage_baseline or args.actions_baseline
            or args.completion_baseline or args.suffixes) and not args.rerank_port:
        parser.error("baseline comparisons and --suffixes require --rerank-port")
    if args.repeat and not args.embedding_port:
        parser.error("--repeat requires --embedding-port")
    if args.rerank_port and not args.embedding_port:
        parser.error("--rerank-port requires --embedding-port")
    # Reserve an unlistened port so unrelated services cannot affect the baseline.
    with socket.socket() as unused:
        unused.bind(("127.0.0.1", 0))
        results = []
        for binary, version in ((args.baseline_binary, "query-cache"),
                                (args.agent_baseline, "agent"),
                                (args.coverage_baseline, "coverage"),
                                (args.actions_baseline, "actions"),
                                (args.completion_baseline, "completion"),
                                (args.binary, "candidate")):
            if binary is None:
                continue
            print("Checking", binary)
            with tempfile.TemporaryDirectory() as tmp:
                results.append(run(Path(tmp).resolve(), binary.resolve(), args.embedding_port,
                                   args.rerank_port, unused.getsockname()[1], args.repeat,
                                   version=version, suffixes=args.suffixes,
                                   prompt_hook=args.prompt_hook and version != "query-cache"))
        if args.suffixes and len(results) == 2:
            before, after = results
            assert before.keys() == after.keys()
            gains = sum(not before[k][0] and after[k][0] for k in after)
            losses = sum(before[k][0] and not after[k][0] for k in after)
            print(f"suffixes gains={gains} losses={losses}")
