#!/usr/bin/env python3
"""Check the pinned retrieval quality floor used by CI and release reviews."""

import argparse
import csv
from pathlib import Path

HERE = Path(__file__).resolve().parent

# These are floors from the frozen 40-question blind set. A later run may
# improve them, but it must not silently trade file recall or symbol coverage
# for a different metric.
FLOORS = {
    ("blind", "current", "none", "both"): {
        "n": 40,
        "file1": 16,
        "file3": 28,
        "file5": 29,
        "mrr5": 0.548,
        "symbol8": 28,
        "symbol12": 29,
    },
    ("blind", "current", "35B", "both"): {
        "n": 40,
        "file1": 24,
        "file3": 29,
        "file5": 30,
        "mrr5": 0.669,
        "symbol8": 28,
        "symbol12": 29,
    },
    ("dev", "current", "none", "both"): {
        "n": 40,
        "file1": 24,
        "file3": 32,
        "file5": 36,
        "mrr5": 0.710,
        "symbol8": 35,
        "symbol12": 35,
    },
}


def read_summary(path):
    with path.open(newline="") as stream:
        rows = list(csv.DictReader(stream, delimiter="\t"))
    keys = [(r["split"], r["engine"], r["model"], r["repo"]) for r in rows]
    if len(keys) != len(set(keys)):
        raise ValueError("summary contains duplicate configuration rows")
    return {(r["split"], r["engine"], r["model"], r["repo"]): r for r in rows}


def read_results(path):
    with path.open(newline="") as stream:
        rows = list(csv.DictReader(stream, delimiter="\t"))
    required = {
        "split",
        "engine",
        "group",
        "id",
        "model",
        "file_rank5",
        "symbol_rank12",
    }
    if not rows or not required.issubset(rows[0]):
        raise ValueError(f"results is missing columns: {sorted(required)}")
    return rows


def check_paired_results(path):
    rows = read_results(path)
    grouped = {}
    for row in rows:
        key = (row["split"], row["engine"], row["model"])
        grouped.setdefault(key, {})[(row["group"], row["id"])] = row
    failures = []
    for split in ("blind", "dev"):
        for model in ("none", "4B", "35B"):
            previous = grouped.get((split, "previous", model), {})
            current = grouped.get((split, "current", model), {})
            if not previous and not current:
                continue
            if set(previous) != set(current):
                failures.append(f"{split} {model} previous/current question sets differ")
                continue
            for question in sorted(previous):
                old = previous[question]
                new = current[question]
                for metric in ("file_rank5", "symbol_rank12"):
                    old_hit = int(old[metric]) > 0
                    new_hit = int(new[metric]) > 0
                    if old_hit and not new_hit:
                        failures.append(
                            f"{split} {model} {question[0]}#{question[1]} "
                            f"{metric} regressed"
                        )
    return failures


def number(row, key):
    return float(row[key]) if key == "mrr5" else int(row[key])


def check(path, results_path):
    rows = read_summary(path)
    failures = []
    for key, floor in FLOORS.items():
        row = rows.get(key)
        if row is None:
            failures.append(f"missing row {key}")
            continue
        for metric, minimum in floor.items():
            actual = number(row, metric)
            if actual < minimum:
                failures.append(f"{key} {metric}={actual} < {minimum}")
    failures.extend(check_paired_results(results_path))
    if failures:
        raise SystemExit("RECALL GATE FAILED\n" + "\n".join(f"- {item}" for item in failures))
    print(f"RECALL GATE PASSED: {path} and {results_path}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--summary", type=Path, default=HERE / "summary.tsv")
    parser.add_argument("--results", type=Path, default=HERE / "results.tsv")
    args = parser.parse_args()
    check(args.summary, args.results)
