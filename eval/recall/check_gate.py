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


def number(row, key):
    return float(row[key]) if key == "mrr5" else int(row[key])


def check(path):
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
    if failures:
        raise SystemExit("RECALL GATE FAILED\n" + "\n".join(f"- {item}" for item in failures))
    print(f"RECALL GATE PASSED: {path}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--summary", type=Path, default=HERE / "summary.tsv")
    args = parser.parse_args()
    check(args.summary)
