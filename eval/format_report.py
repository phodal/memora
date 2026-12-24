"""Compare normalized source rows captured from two context engines.

The input files must contain one JSON object per line with an ``id`` and a
``rows`` list. Each row is ``[relative_path, one_based_line, source_text]``.
This report describes the normalized evidence shape. It does not reconstruct
provider-specific wire metadata that was discarded before capture.
"""

import argparse
import json
from pathlib import Path
from statistics import mean, median


def load(path):
    return {
        record["id"]: record
        for record in map(json.loads, Path(path).read_text().splitlines())
        if record.get("id")
    }


def normalized_bytes(rows):
    output = []
    previous_path = None
    for path, line, text in rows:
        if path != previous_path:
            output.append(f"Path: {path}")
            previous_path = path
        output.append(f"{line}\t{text}")
    return len("\n".join(output).encode())


def metrics(record):
    rows = record.get("rows", [])
    files = list(dict.fromkeys(row[0] for row in rows))
    seen = set()
    duplicate_rows = 0
    path_switches = 0
    line_backtracks = 0
    fragments = 0
    previous_path = None
    previous_line = None
    for path, line, text in rows:
        key = (path, line, text)
        if key in seen:
            duplicate_rows += 1
        seen.add(key)
        if path != previous_path:
            path_switches += int(previous_path is not None)
            fragments += 1
        elif previous_line is None or line != previous_line + 1:
            fragments += 1
        if path == previous_path and previous_line is not None and line < previous_line:
            line_backtracks += 1
        previous_path = path
        previous_line = line

    target_path = record.get("path")
    target_line = int(record["start"]) if record.get("start") is not None else None
    target_present = any(path == target_path and line == target_line
                         for path, line, _ in rows)
    return {
        "id": record["id"],
        "rows": len(rows),
        "files": len(files),
        "fragments": fragments,
        "path_switches": path_switches,
        "duplicate_rows": duplicate_rows,
        "line_backtracks": line_backtracks,
        "target_present": target_present,
        "bytes": normalized_bytes(rows),
    }


def summarize(records):
    fields = ("rows", "files", "fragments", "path_switches", "duplicate_rows",
              "line_backtracks", "bytes")
    result = {"count": len(records), "target_present": sum(r["target_present"] for r in records)}
    for field in fields:
        values = [r[field] for r in records]
        result[field] = {
            "median": median(values),
            "mean": round(mean(values), 2),
            "min": min(values),
            "max": max(values),
        }
    return result


def paired(memora, auggie):
    common = sorted(set(memora) & set(auggie))
    fields = ("rows", "files", "fragments", "path_switches", "duplicate_rows",
              "line_backtracks", "bytes")
    result = {"count": len(common)}
    for field in fields:
        deltas = [auggie[key][field] - memora[key][field] for key in common]
        result[field] = {
            "median_auggie_minus_memora": median(deltas),
            "mean_auggie_minus_memora": round(mean(deltas), 2),
            "auggie_greater": sum(delta > 0 for delta in deltas),
            "equal": sum(delta == 0 for delta in deltas),
            "auggie_less": sum(delta < 0 for delta in deltas),
        }
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("memora", type=Path)
    parser.add_argument("auggie", type=Path)
    parser.add_argument("--json", action="store_true", dest="as_json",
                        help="write machine-readable JSON instead of a short table")
    args = parser.parse_args()

    memora = {key: metrics(value) for key, value in load(args.memora).items()}
    auggie = {key: metrics(value) for key, value in load(args.auggie).items()}
    report = {
        "memora": summarize(list(memora.values())),
        "auggie": summarize(list(auggie.values())),
        "paired": paired(memora, auggie),
    }
    if args.as_json:
        print(json.dumps(report, ensure_ascii=False, indent=2))
        return
    for name in ("memora", "auggie"):
        summary = report[name]
        print(name, "count", summary["count"], "rows", summary["rows"]["median"],
              "files", summary["files"]["median"], "fragments", summary["fragments"]["median"],
              "bytes", summary["bytes"]["median"],
              "target", summary["target_present"])
    print("paired", json.dumps(report["paired"], ensure_ascii=False, sort_keys=True))


if __name__ == "__main__":
    main()
