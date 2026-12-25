"""Compare paired lexical MCP replays by target function coverage."""

import argparse
import csv
from pathlib import Path


def read(path):
    return {
        (row["dataset"], row["key"], int(row["budget"])): row
        for row in csv.DictReader(path.open(), delimiter="\t")
    }


def write(path, rows):
    with path.open("w", newline="") as stream:
        writer = csv.DictWriter(stream, fieldnames=list(rows[0]), delimiter="\t",
                                lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)


def compare(baseline_path, current_path):
    baseline, current = read(baseline_path), read(current_path)
    if baseline.keys() != current.keys():
        raise ValueError(f"paired query mismatch: baseline={len(baseline)} current={len(current)}")
    pairs = []
    for key in sorted(current):
        before, after = baseline[key], current[key]
        before_hit = before["target_complete"] == "True"
        after_hit = after["target_complete"] == "True"
        pairs.append({
            "dataset": key[0],
            "key": key[1],
            "budget": key[2],
            "baseline_target_complete": before_hit,
            "current_target_complete": after_hit,
            "gained": after_hit and not before_hit,
            "lost": before_hit and not after_hit,
            "baseline_bytes": before["used_bytes"],
            "current_bytes": after["used_bytes"],
            "baseline_source_lines": before["source_lines"],
            "current_source_lines": after["source_lines"],
            "baseline_target_lines_present": before["target_lines_present"],
            "current_target_lines_present": after["target_lines_present"],
            "target_lines": after["target_lines"],
            "auggie_target_complete": after["auggie_target_complete"],
        })
    summary = []
    groups = sorted({(row["dataset"], row["budget"]) for row in pairs})
    groups.extend(("all", budget) for budget in (2048, 4096))
    for dataset, budget in groups:
        rows = [r for r in pairs if r["budget"] == budget and
                (dataset == "all" or r["dataset"] == dataset)]
        summary.append({
            "dataset": dataset,
            "budget": budget,
            "queries": len(rows),
            "baseline_complete": sum(r["baseline_target_complete"] for r in rows),
            "current_complete": sum(r["current_target_complete"] for r in rows),
            "gained": sum(r["gained"] for r in rows),
            "lost": sum(r["lost"] for r in rows),
            "net": sum(r["gained"] for r in rows) - sum(r["lost"] for r in rows),
            "auggie_complete": sum(r["auggie_target_complete"] == "True" for r in rows),
        })
    return pairs, summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("current", type=Path)
    parser.add_argument("--output-dir", type=Path, default=Path("eval/context_budget/results"))
    args = parser.parse_args()
    pairs, summary = compare(args.baseline, args.current)
    args.output_dir.mkdir(parents=True, exist_ok=True)
    write(args.output_dir / "paired-lexical-details.tsv", pairs)
    write(args.output_dir / "paired-lexical-summary.tsv", summary)
    for row in summary:
        print("\t".join(str(value) for value in row.values()))


if __name__ == "__main__":
    main()
