"""Compare actual Memora MCP and saved Auggie response shapes at equal byte caps."""

import argparse
import csv
import json
from pathlib import Path
import re
import statistics
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import replay


def memora_rows(text):
    wire = json.loads(text)
    rows = []
    evidence_records = 0
    source_bytes = 0
    for item in wire.get("evidence", []):
        if not all(key in item for key in ("path", "start", "excerpt")):
            continue
        evidence_records += 1
        excerpt = item["excerpt"]
        source_bytes += sum(len(line.encode("utf-8")) + 1 for line in excerpt.split("\n"))
        for offset, line in enumerate(excerpt.split("\n")):
            rows.append((item["path"], int(item["start"]) + offset, line))
    return rows, evidence_records, source_bytes, len(text.encode("utf-8"))


def auggie_rows(body, budget):
    encoded = body.encode("utf-8")
    raw = encoded[:budget]
    prefix = raw.decode("utf-8", errors="ignore")
    lines = prefix.splitlines()
    ends_on_line_boundary = prefix.endswith("\n")
    if not ends_on_line_boundary and lines:
        lines.pop()

    path = None
    rows = []
    path_groups = 0
    for line in lines:
        if line.startswith("Path: "):
            path = line[6:].strip()
            path_groups += 1
        elif path:
            match = re.match(r"^\s*(\d+)\t(.*)$", line)
            if match:
                rows.append((path, int(match[1]), match[2]))
    source_bytes = sum(len(line.encode("utf-8")) + 1 for _, _, line in rows)
    return rows, path_groups, source_bytes, len(raw), ends_on_line_boundary


def shape(rows):
    paths = set()
    seen = set()
    fragments = 0
    path_switches = 0
    duplicates = 0
    line_backtracks = 0
    previous_path = None
    previous_line = None
    for path, line, _text in rows:
        paths.add(path)
        coordinate = (path, line)
        if coordinate in seen:
            duplicates += 1
        seen.add(coordinate)
        if path != previous_path:
            if previous_path is not None:
                path_switches += 1
            fragments += 1
        elif previous_line is None or line != previous_line + 1:
            fragments += 1
        if path == previous_path and previous_line is not None and line < previous_line:
            line_backtracks += 1
        previous_path, previous_line = path, line
    return {
        "rows": len(rows),
        "files": len(paths),
        "fragments": fragments,
        "path_switches": path_switches,
        "duplicates": duplicates,
        "line_backtracks": line_backtracks,
    }


def write_tsv(path, rows):
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", newline="", encoding="utf-8") as stream:
        writer = csv.DictWriter(
            stream,
            fieldnames=list(rows[0]),
            delimiter="\t",
            lineterminator="\n",
        )
        writer.writeheader()
        writer.writerows(rows)


def summarize(group, budget):
    rows = [item for item in group if item["budget"] == budget]
    result = {"dataset": rows[0]["dataset"], "budget": budget, "queries": len(rows)}
    fields = ("rows", "files", "fragments", "source_bytes", "source_share")
    for engine in ("memora", "auggie"):
        for field in fields:
            values = [row[f"{engine}_{field}"] for row in rows]
            result[f"{engine}_{field}_mean"] = round(statistics.mean(values), 3)
            result[f"{engine}_{field}_median"] = round(statistics.median(values), 3)
        total_field = "response_bytes" if engine == "memora" else "prefix_bytes"
        values = [row[f"{engine}_{total_field}"] for row in rows]
        result[f"{engine}_total_bytes_mean"] = round(statistics.mean(values), 3)
        result[f"{engine}_total_bytes_median"] = round(statistics.median(values), 3)
    result["auggie_partial_line_prefixes"] = sum(
        row["auggie_ends_on_line_boundary"] is False for row in rows
    )
    result["memora_complete_targets"] = sum(
        row["memora_target_complete"] is True for row in rows
    )
    result["auggie_complete_targets"] = sum(
        row["auggie_target_complete"] is True for row in rows
    )
    for field in ("rows", "files", "fragments", "source_bytes"):
        differences = [row[f"auggie_{field}"] - row[f"memora_{field}"] for row in rows]
        result[f"auggie_minus_memora_{field}_median"] = statistics.median(differences)
        result[f"auggie_greater_{field}"] = sum(value > 0 for value in differences)
        result[f"equal_{field}"] = sum(value == 0 for value in differences)
        result[f"auggie_less_{field}"] = sum(value < 0 for value in differences)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path("target/csn-230"))
    parser.add_argument("--binary", type=Path, default=Path("target/debug/memora"))
    parser.add_argument("--output-dir", type=Path, default=HERE / "results")
    args = parser.parse_args()

    captured = {}
    root = args.root.resolve()
    project_names = {
        project.resolve(): dataset
        for dataset, project, _case_path in replay.datasets(root)
    }
    original_inspect = replay.inspect_response

    def capture(text, project, case, budget):
        captured[(project_names[project.resolve()], case["key"], budget)] = text
        return original_inspect(text, project, case, budget)

    replay.inspect_response = capture
    task_details, task_summary = replay.evaluate(root, args.binary.resolve())
    args.output_dir.mkdir(parents=True, exist_ok=True)
    replay.write_tsv(args.output_dir / "production-lexical-details.tsv", task_details)
    replay.write_tsv(args.output_dir / "production-lexical-summary.tsv", task_summary)
    task_metrics = {
        (row["dataset"], row["key"], row["budget"]): row
        for row in task_details
    }

    details = []
    for dataset, project, case_path in replay.datasets(root):
        cases = json.loads(case_path.read_text(encoding="utf-8"))
        auggie_path = project.parent / f"{dataset}.aug.jsonl"
        auggie = [json.loads(line) for line in auggie_path.read_text(encoding="utf-8").splitlines()]
        if len(cases) != len(auggie):
            raise ValueError(f"Auggie count mismatch for {dataset}")
        for case, saved in zip(cases, auggie):
            for budget in (2048, 4096):
                text = captured[(dataset, case["key"], budget)]
                wire = json.loads(text)
                mrows, mrecords, msource, mbytes = memora_rows(text)
                arows, agroups, asource, abytes, line_boundary = auggie_rows(saved["body"], budget)
                mshape, ashape = shape(mrows), shape(arows)
                task = task_metrics[(dataset, case["key"], budget)]
                row = {
                    "dataset": dataset,
                    "key": case["key"],
                    "budget": budget,
                    "memora_evidence_records": mrecords,
                    "auggie_path_groups": agroups,
                    "memora_response_bytes": mbytes,
                    "auggie_prefix_bytes": abytes,
                    "memora_source_bytes": msource,
                    "auggie_source_bytes": asource,
                    "memora_source_share": round(msource / mbytes, 5) if mbytes else 0,
                    "auggie_source_share": round(asource / abytes, 5) if abytes else 0,
                    "auggie_ends_on_line_boundary": line_boundary,
                    "memora_wire_fields": ",".join(sorted(wire)),
                    "memora_evidence_fields": ",".join(sorted(wire["evidence"][0])) if wire.get("evidence") else "",
                    "memora_target_complete": task["target_complete"],
                    "auggie_target_complete": task["auggie_target_complete"],
                }
                row.update({f"memora_{key}": value for key, value in mshape.items()})
                row.update({f"auggie_{key}": value for key, value in ashape.items()})
                details.append(row)

    summaries = []
    for dataset in sorted({row["dataset"] for row in details}):
        group = [row for row in details if row["dataset"] == dataset]
        summaries.extend(summarize(group, budget) for budget in (2048, 4096))
    for budget in (2048, 4096):
        summaries.append(summarize(details, budget) | {"dataset": "all"})
    write_tsv(args.output_dir / "format-comparison-details.tsv", details)
    write_tsv(args.output_dir / "format-comparison-summary.tsv", summaries)
    for row in summaries[-2:]:
        print("\t".join(str(row[key]) for key in (
            "dataset", "budget", "queries", "memora_rows_mean", "auggie_rows_mean",
            "memora_files_mean", "auggie_files_mean", "memora_fragments_mean",
            "auggie_fragments_mean", "memora_source_share_mean", "auggie_source_share_mean",
            "auggie_partial_line_prefixes", "memora_complete_targets", "auggie_complete_targets",
        )))


if __name__ == "__main__":
    main()
