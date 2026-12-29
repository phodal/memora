"""Compare warm MCP discovery and startup preloading. Never send labels or call a result."""
import csv
import json
import os
from pathlib import Path
import random
import re
import statistics
import sys
from time import perf_counter_ns

import tiktoken

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from bench import client, lookup
from quality import SUITES


def read(path):
    with path.open() as f:
        return list(csv.DictReader(f, delimiter="\t"))


def cases():
    for suite in SUITES:
        for i, row in enumerate(read(HERE.parent / (suite + ".tsv")), 1):
            q = row["query"]
            lang = "zh" if re.search("[一-鿿]", q) else "en" if q.isascii() else "other"
            yield dict(row, suite=suite, id=i, lang=lang)
    for i, row in enumerate(read(HERE / "pairs.tsv"), 1):
        for lang in ("zh", "en"):
            yield dict(suite="pairs", id=i, lang=lang, mode="code", query=row[lang], target=row["target"])


def configure(search, preload):
    os.environ.update(MEMORA_TOOL_SEARCH_ZH=str(search), MEMORA_TOOL_PRELOAD_ZH=str(preload))


def rank(names, row):
    return next((i for i, name in enumerate(names, 1) if name in row["target"].split(",")), 0)


def replay(base, candidate, out):
    rows = list(cases())
    enc = tiktoken.get_encoding("cl100k_base")
    for arm, binary, search, preload in [("base", base, 0, 0), ("off", candidate, 0, 0),
                                         ("search", candidate, 1, 0), ("preload", candidate, 0, 1),
                                         ("both", candidate, 1, 1)]:
        configure(search, preload)
        for mode in ("default", "code"):
            with client(binary, mode) as send:
                tools = send("tools/list", {})["tools"]
                names = [t["name"] for t in tools]
                print(arm, mode, names, len(enc.encode(json.dumps(tools, ensure_ascii=False, separators=(",", ":")))), flush=True)
                for row in rows:
                    if row["mode"] != mode:
                        continue
                    initial = int(bool(rank(names, row)))
                    assert row.setdefault("initial", initial) == initial
                    page = lookup(send, dict(query=row["query"]))
                    items = [t["name"] for t in page["tools"]]
                    row[arm] = rank(items, row) if row["target"] != "-" else int(not items)
                    if arm == "both":
                        assert row["base"] == row["off"] == row["preload"]
                        assert row["search"] == row["both"]
        for row in rows:
            if row["suite"] != "pairs":
                row[arm+"_task"] = ""
                continue
            with client(binary, row["mode"], flags=["--tool-task", row["query"]]) as send:
                names = [t["name"] for t in send("tools/list", {})["tools"]]
                row[arm+"_task"] = int(bool(rank(names, row))) if row["target"] != "-" else len(names)
                if arm == "both":
                    assert row["base_task"] == row["off_task"] == row["search_task"]
                    assert row["preload_task"] == row["both_task"]
    for mode in ("default", "code"):
        with client(base, mode) as a, client(candidate, mode) as b:
            for conn in (a, b):
                conn("tools/list", {})
            for row in rows:
                if row["mode"] != mode:
                    continue
                args = dict(query=row["query"])
                for conn in (a, b):
                    lookup(conn, args)
                measurements = {a: [], b: []}
                for n in range(10):
                    for conn in ((a, b) if n % 2 else (b, a)):
                        start = perf_counter_ns()
                        lookup(conn, args)
                        measurements[conn].append((perf_counter_ns() - start) / 1000)
                for name, conn in [("base_us", a), ("both_us", b)]:
                    row[name] = round(statistics.median(measurements[conn]), 2)
    with open(out, "w") as f:
        keys = [k for k in rows[0] if k != "query"]
        writer = csv.DictWriter(f, fieldnames=keys, delimiter="\t", lineterminator="\n", extrasaction="ignore")
        writer.writeheader()
        writer.writerows(rows)
    summarize(rows)


def summarize(rows):
    for paired in (False, True):
        group = [r for r in rows if (r["suite"] == "pairs") == paired]
        print("pairs" if paired else "historical")
        for key in ("base_us", "both_us"):
            times = sorted(float(r[key]) for r in group)
            print(key, statistics.median(times), times[int(len(times) * .95)])
        for lang in ("zh", "en", "other"):
            pos = [r for r in group if r["lang"] == lang and r["target"] != "-" and not int(r["initial"])]
            neg = [r for r in group if r["lang"] == lang and r["target"] == "-"]
            if not pos:
                continue
            print(lang, len(pos), "top1", [sum(int(r[k]) == 1 for r in pos) for k in ("base", "both")],
                  "empty", [sum(int(r[k]) for r in neg) for k in ("base", "both")], "/", len(neg))
            for suffix in (["", "_task"] if paired else [""]):
                sample = [r for r in group if r["lang"] == lang and r["target"] != "-"] if suffix else pos
                a, b = [[int(r[k+suffix]) > 0 for r in sample] for k in ("base", "both")]
                delta = [y-x for x, y in zip(a, b)]
                rng = random.Random(287)
                draws = sorted(sum(rng.choices(delta, k=len(delta))) / len(delta) for _ in range(5000))
                print(suffix or "page", sum(a), sum(b), "/", len(delta), "+", delta.count(1), "-", delta.count(-1),
                      "95%", draws[125], draws[4874])


if __name__ == "__main__":
    replay(*sys.argv[1:])
