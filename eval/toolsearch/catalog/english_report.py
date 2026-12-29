"""Summarize strict outcomes, stop events and pairing. Input contains no model content."""

import csv
import random
import sys
from collections import Counter

from agent import HERE

ARMS = ("main", "default", "focus")


def indexed(path):
    with path.open() as f:
        rows = list(csv.DictReader(f, delimiter="\t"))
    by_key = {(int(row["id"]), row["arm"]): row for row in rows}
    assert len(rows) == len(by_key) == 180
    assert set(by_key) == {(i, a) for i in range(1, 61) for a in ARMS}
    return by_key


def bootstrap(delta):
    rng = random.Random(292)
    n = len(delta)
    samples = sorted(sum(rng.choices(delta, k=n)) * 100 / n for _ in range(5000))
    return round(samples[125], 1), round(samples[4874], 1)


def pair(rows, ids, a, b, metric):
    left, right = [[int(rows[i, arm][metric]) for i in ids] for arm in (a, b)]
    delta = [y - x for x, y in zip(left, right)]
    plus = [i for i, d in zip(ids, delta) if d > 0]
    minus = [i for i, d in zip(ids, delta) if d < 0]
    print(a, b, metric, sum(left), sum(right), "+", plus, "-", minus, "95%", bootstrap(delta))


def silent(group):
    return dict(
        Counter(
            (
                r["category"],
                r["starts"],
                r["output_tokens"].split(",")[-1],
                r["evidence"],
                int(r["failed_tools"]) > 0,
            )
            for r in group
            if r["empty"] == "1"
        )
    )


def failure(row):
    if row["strict"] == "1":
        return "pass"
    if row["timeout"] == "1" or row["errors"]:
        return "execution_error"
    if row["empty"] == "1":
        return "silent_with_evidence" if row["evidence"] == "1" else "silent_without_evidence"
    if row["evidence"] == "0":
        return "text_without_evidence"
    if row["has_answer"] == "0":
        return "missing_value"
    return "missing_file"


def failed_read_before_provider(row):
    for call in row["calls"].split(","):
        if call in ("code_context", "code_task"):
            return False
        if call == "code_read!":
            return True
    return False


def report(directory):
    rows = indexed(directory / "english-traces.tsv")
    catalogs = indexed(directory / "english-catalogs.tsv")
    all_ids = list(range(1, 61))
    changed = [
        i
        for i in all_ids
        if catalogs[i, "default"]["schema_hash"] != catalogs[i, "focus"]["schema_hash"]
    ]
    baseline_diff = [
        i
        for i in all_ids
        if catalogs[i, "main"]["catalog_hash"] != catalogs[i, "default"]["catalog_hash"]
    ]
    print("Main/default catalog differences", baseline_diff, "default/focus input changes", changed)
    for subset, ids in (("new", all_ids[:40]), ("legacy", all_ids[40:]), ("all", all_ids)):
        print(subset, len(ids))
        for arm in ARMS:
            group = [rows[i, arm] for i in ids]
            metrics = (
                "first_completed",
                "first_evidence",
                "evidence",
                "strict",
                "final_strict",
                "empty",
                "final_empty",
                "timeout",
                "truncated_tools",
            )
            totals = {key: sum(int(r[key]) for r in group) for key in metrics}
            print(arm, totals, "tool failures", sum(int(r["failed_tools"]) > 0 for r in group))
            print("empty/steps/last output tokens/evidence/failed tool", silent(group))
            print("outcome buckets", Counter(failure(r) for r in group))
            print(
                "failed read before a completed handle provider",
                sum(map(failed_read_before_provider, group)),
            )
            print(
                "starts/silent/missing terminal text",
                Counter((r["starts"], r["empty"], r["final_empty"]) for r in group),
            )
        for a, b in (("main", "default"), ("default", "focus"), ("main", "focus")):
            for metric in ("first_evidence", "strict", "empty"):
                pair(rows, ids, a, b, metric)
    for group in [
        changed,
        [i for i in all_ids if i not in changed],
        *[all_ids[i : i + 10] for i in range(0, 40, 10)],
    ]:
        if group:
            print("Stratum", group)
            for metric in ("strict", "empty"):
                pair(rows, group, "default", "focus", metric)
    print(
        "All step reasons", Counter(reason for r in rows.values() for reason in r["reasons"].split(","))
    )
    print("Nonempty error fields", Counter(r["errors"] for r in rows.values() if r["errors"]))
    print(
        "High output count",
        sum(any(int(x) >= 384 for x in r["output_tokens"].split(",") if x) for r in rows.values()),
    )
    print("Discovery sessions", sum("tool_search" in r["calls"] for r in rows.values()))
    for name in ["traces.tsv", "followup.tsv"]:
        with (HERE / name).open() as f:
            prior = {
                (int(r["id"]) + 40, r["arm"]): r
                for r in csv.DictReader(f, delimiter="\t")
                if r["language"] == "en"
            }
        for metric, bad in [("strict", "0"), ("empty", "1")]:
            for i in all_ids[40:]:
                if prior[i, "baseline"][metric] != bad and prior[i, "candidate"][metric] == bad:
                    print(name, "old regression", metric, i, [rows[i, a][metric] for a in ARMS])


if __name__ == "__main__":
    from pathlib import Path

    report(Path(sys.argv[1]) if len(sys.argv) > 1 else HERE)
