"""Offline simulation for preserving complete symbols across context budgets.

Input files are captured task-context results from target/csn-230. The script
does not call a model or modify production retrieval. It reserves evidence
records from the smaller response for complete search candidates that the
larger response loses, then fills remaining JSON bytes from non-overlapping
larger-response evidence.
"""

import argparse
import csv
import json
from pathlib import Path
import re
import sys


def compact_size(wire):
    """Match serde_json's compact UTF-8 response size, including used_bytes."""
    wire["used_bytes"] = 0
    while True:
        size = len(json.dumps(wire, ensure_ascii=False, separators=(",", ":")).encode())
        if wire["used_bytes"] == size:
            return size
        wire["used_bytes"] = size


def code_evidence(wire):
    return [
        item
        for item in wire["evidence"]
        if all(key in item for key in ("path", "start", "end"))
    ]


def intervals(evidence, path):
    ranges = sorted(
        (int(item["start"]), int(item["end"]))
        for item in evidence
        if all(key in item for key in ("path", "start", "end")) and item["path"] == path
    )
    merged = []
    for start, end in ranges:
        if merged and start <= merged[-1][1] + 1:
            merged[-1] = (merged[-1][0], max(merged[-1][1], end))
        else:
            merged.append((start, end))
    return merged


def covered(evidence, path, start, end):
    return any(a <= int(start) and b >= int(end) for a, b in intervals(evidence, path))


def covers_lines(evidence, path, lines):
    return all(covered(evidence, path, line, line) for line in lines)


def candidate_key(hit):
    return hit[0], hit[1], int(hit[2]), int(hit[3])


def complete_candidates(hits, evidence):
    return {
        candidate_key(hit)
        for hit in hits
        if covered(evidence, hit[1], hit[2], hit[3])
    }


def overlaps(left, right):
    return (
        left["path"] == right["path"]
        and int(left["start"]) <= int(right["end"])
        and int(right["start"]) <= int(left["end"])
    )


def source_lines(evidence):
    lines = set()
    for item in evidence:
        for line in range(int(item["start"]), int(item["end"]) + 1):
            lines.add((item["path"], line))
    return len(lines)


def support_records(evidence, path, start, end):
    """Return a minimal ordered range cover or None for an incomplete symbol."""
    candidates = [
        (index, item)
        for index, item in enumerate(evidence)
        if item["path"] == path
        and int(item["start"]) <= int(end)
        and int(item["end"]) >= int(start)
    ]
    cursor = int(start)
    selected = []
    while cursor <= int(end):
        covering = [
            (index, item)
            for index, item in candidates
            if int(item["start"]) <= cursor <= int(item["end"])
        ]
        if not covering:
            return None
        index, item = max(
            covering,
            key=lambda pair: (int(pair[1]["end"]), -int(pair[1]["start"]), -pair[0]),
        )
        if index not in selected:
            selected.append(index)
        cursor = min(int(end) + 1, int(item["end"]) + 1)
    return [evidence[index] for index in selected]


def simulate(wire_small, wire_large, hits, target, nonblank_lines):
    small = code_evidence(wire_small)
    large = code_evidence(wire_large)
    small_complete = complete_candidates(hits, small)
    large_complete = complete_candidates(hits, large)
    lost = small_complete - large_complete

    # Keep non-code evidence from the large response in its existing form.
    fixed = [
        item
        for item in wire_large["evidence"]
        if not all(key in item for key in ("path", "start", "end"))
    ]

    # Reserve complete symbols from both responses in their original candidate
    # rank order. Try larger-window evidence first, then use the smaller-window
    # evidence for candidates the larger window dropped.
    selected = list(fixed)
    wanted = []
    seen = set()
    for hit in hits:
        key = candidate_key(hit)
        if key in small_complete or key in large_complete:
            if key not in seen:
                wanted.append(hit)
                seen.add(key)
    skipped = []
    for hit in wanted:
        if covered(selected, hit[1], hit[2], hit[3]):
            continue
        options = []
        for source_index, source in enumerate((large, small)):
            support = support_records(source, hit[1], hit[2], hit[3])
            if support is None:
                continue
            trial = list(selected)
            for item in support:
                if item not in trial:
                    trial.append(item)
            if not covered(trial, hit[1], hit[2], hit[3]):
                continue
            size = compact_size(dict(wire_large, evidence=trial))
            if size <= int(wire_large["limit_bytes"]):
                options.append((size, source_index, trial))
        if options:
            _, _, selected = min(options, key=lambda option: (option[1], option[0]))
        else:
            skipped.append(candidate_key(hit))

    # Spend remaining space on larger-window ranges in retrieval order. The
    # records may touch or overlap a reserved symbol, so skip overlaps to avoid
    # duplicate source text in this conservative wire-level simulation.
    for item in large:
        if any(item == reserved for reserved in selected):
            continue
        if any(
            all(key in reserved for key in ("path", "start", "end"))
            and overlaps(item, reserved)
            for reserved in selected
        ):
            continue
        trial = [*selected, item]
        trial_wire = dict(wire_large, evidence=trial)
        if compact_size(trial_wire) <= int(wire_large["limit_bytes"]):
            selected = trial

    policy_wire = dict(wire_large, evidence=selected)
    policy_bytes = compact_size(policy_wire)
    if policy_bytes > int(wire_large["limit_bytes"]):
        raise AssertionError("simulated response exceeded its byte budget")

    target_complete = covered(large, target["path"], target["start"], target["end"])
    policy_target_complete = covered(selected, target["path"], target["start"], target["end"])
    policy_complete = complete_candidates(hits, selected)
    candidate_union = small_complete | large_complete
    policy_added = policy_complete - large_complete
    policy_lost = large_complete - policy_complete
    still_lost = candidate_union - policy_complete
    return {
        "small_candidates": len(small_complete),
        "large_candidates": len(large_complete),
        "policy_candidates": len(policy_complete),
        "small_target": covered(small, target["path"], target["start"], target["end"]),
        "large_target": target_complete,
        "policy_target": policy_target_complete,
        "small_nonblank_target": covers_lines(small, target["path"], nonblank_lines),
        "large_nonblank_target": covers_lines(large, target["path"], nonblank_lines),
        "policy_nonblank_target": covers_lines(code_evidence(policy_wire), target["path"], nonblank_lines),
        "policy_target_gain": policy_target_complete and not target_complete,
        "policy_target_loss": target_complete and not policy_target_complete,
        "lost_candidates": len(lost),
        "restored_candidates": len(policy_complete & lost),
        "unrestored_union_candidates": len(still_lost),
        "policy_added_candidates": len(policy_added),
        "policy_lost_candidates": len(policy_lost),
        "union_candidates": len(candidate_union),
        "skipped_union_candidates": len(skipped),
        "policy_added_names": ",".join(sorted(key[0] for key in policy_added)),
        "policy_lost_names": ",".join(sorted(key[0] for key in policy_lost)),
        "reserved_records": len(selected) - len(fixed),
        "large_bytes": int(wire_large["used_bytes"]),
        "policy_bytes": policy_bytes,
        "large_lines": source_lines(large),
        "policy_lines": source_lines(code_evidence(policy_wire)),
        "adjusted": selected != wire_large["evidence"],
    }


def datasets(root):
    paths = [root / "dev.a.jsonl", root / "blind.a.jsonl"]
    paths.extend(sorted((root / "independent").glob("*.a.jsonl")))
    for result_path in paths:
        case_path = result_path.with_name(result_path.name.removesuffix(".a.jsonl") + ".json")
        if not case_path.is_file():
            raise FileNotFoundError(case_path)
        cases = json.loads(case_path.read_text())
        rows = [json.loads(line) for line in result_path.read_text().splitlines()]
        if len(cases) != len(rows):
            raise ValueError(f"case/result count mismatch in {result_path}")
        yield result_path.name.removesuffix(".a.jsonl"), cases, rows


def nonblank_target_lines(repo, case):
    source = repo / case["path"]
    lines = source.read_text(errors="replace").splitlines()
    return [
        line
        for line in range(int(case["start"]), int(case["end"]) + 1)
        if line <= len(lines) and lines[line - 1].strip()
    ]


def auggie_prefix(body, budget):
    """Parse complete source lines from an exact UTF-8 byte prefix."""
    prefix = body.encode()[:budget].decode("utf-8", errors="ignore")
    lines = prefix.splitlines()
    if not prefix.endswith("\n") and lines:
        lines.pop()
    code_path = None
    visible = set()
    for line in lines:
        if line.startswith("Path: "):
            code_path = line[6:].strip()
        elif code_path and (match := re.match(r"^\s*(\d+)\t(.*)$", line)):
            visible.add((code_path, int(match[1])))
    return visible


def has_visible_lines(visible, path, lines):
    return all((path, line) in visible for line in lines)


def evaluate(root):
    detail = []
    summaries = []
    for dataset, cases, rows in datasets(root):
        repo = root / dataset if dataset in ("dev", "blind") else root / "independent" / dataset
        auggie_path = repo.parent / f"{dataset}.aug.jsonl"
        auggie_records = (
            [json.loads(line) for line in auggie_path.read_text().splitlines()]
            if auggie_path.is_file()
            else None
        )
        if auggie_records is not None and len(auggie_records) != len(cases):
            raise ValueError(f"Auggie case/result count mismatch in {auggie_path}")
        total = {
            "2048_candidates": 0,
            "4096_candidates": 0,
            "policy_candidates": 0,
            "2048_target": 0,
            "4096_target": 0,
            "policy_target": 0,
            "2048_nonblank_target": 0,
            "4096_nonblank_target": 0,
            "policy_nonblank_target": 0,
            "auggie_2048_nonblank_target": 0,
            "auggie_4096_nonblank_target": 0,
            "policy_target_gain": 0,
            "policy_target_loss": 0,
            "lost_candidates": 0,
            "restored_candidates": 0,
            "unrestored_union_candidates": 0,
            "policy_added_candidates": 0,
            "policy_lost_candidates": 0,
            "union_candidates": 0,
            "skipped_union_candidates": 0,
            "adjusted_queries": 0,
            "reserved_records": 0,
            "4096_bytes": 0,
            "policy_bytes": 0,
            "4096_lines": 0,
            "policy_lines": 0,
        }
        for index, (case, row) in enumerate(zip(cases, rows)):
            if case["key"] != row["key"]:
                raise ValueError(f"key mismatch in {dataset}: {case['key']} != {row['key']}")
            small_wire = row["wire2048"]
            large_wire = row["wire4096"]
            for wire in (small_wire, large_wire):
                observed = len(json.dumps(wire, ensure_ascii=False, separators=(",", ":")).encode())
                if observed != int(wire["used_bytes"]):
                    raise ValueError(f"wire byte mismatch in {dataset}/{case['key']}")
            target_lines = nonblank_target_lines(repo, case)
            metrics = simulate(
                small_wire,
                large_wire,
                row["hits"],
                {"path": case["path"], "start": case["start"], "end": case["end"]},
                target_lines,
            )
            metrics["auggie_2048_nonblank_target"] = bool(
                auggie_records is not None
                and has_visible_lines(auggie_prefix(auggie_records[index]["body"], 2048), case["path"], target_lines)
            )
            metrics["auggie_4096_nonblank_target"] = bool(
                auggie_records is not None
                and has_visible_lines(auggie_prefix(auggie_records[index]["body"], 4096), case["path"], target_lines)
            )
            detail.append({"dataset": dataset, "key": case["key"], **metrics})
            for field, metric in (
                ("2048_candidates", "small_candidates"),
                ("4096_candidates", "large_candidates"),
                ("policy_candidates", "policy_candidates"),
                ("2048_target", "small_target"),
                ("4096_target", "large_target"),
                ("policy_target", "policy_target"),
                ("2048_nonblank_target", "small_nonblank_target"),
                ("4096_nonblank_target", "large_nonblank_target"),
                ("policy_nonblank_target", "policy_nonblank_target"),
                ("auggie_2048_nonblank_target", "auggie_2048_nonblank_target"),
                ("auggie_4096_nonblank_target", "auggie_4096_nonblank_target"),
                ("policy_target_gain", "policy_target_gain"),
                ("policy_target_loss", "policy_target_loss"),
                ("lost_candidates", "lost_candidates"),
                ("restored_candidates", "restored_candidates"),
                ("unrestored_union_candidates", "unrestored_union_candidates"),
                ("policy_added_candidates", "policy_added_candidates"),
                ("policy_lost_candidates", "policy_lost_candidates"),
                ("union_candidates", "union_candidates"),
                ("skipped_union_candidates", "skipped_union_candidates"),
                ("adjusted_queries", "adjusted"),
                ("reserved_records", "reserved_records"),
                ("4096_bytes", "large_bytes"),
                ("policy_bytes", "policy_bytes"),
                ("4096_lines", "large_lines"),
                ("policy_lines", "policy_lines"),
            ):
                total[field] += int(bool(metrics[metric])) if metric in {
                    "small_target", "large_target", "policy_target", "adjusted",
                    "small_nonblank_target", "large_nonblank_target", "policy_nonblank_target",
                    "auggie_2048_nonblank_target", "auggie_4096_nonblank_target",
                } else int(metrics[metric])
        count = len(cases)
        summaries.append({
            "dataset": dataset,
            "queries": count,
            **total,
            "4096_mean_bytes": round(total["4096_bytes"] / count, 1),
            "policy_mean_bytes": round(total["policy_bytes"] / count, 1),
            "4096_mean_lines": round(total["4096_lines"] / count, 1),
            "policy_mean_lines": round(total["policy_lines"] / count, 1),
        })
    return detail, summaries


def write_tsv(path, rows):
    if not rows:
        return
    with path.open("w", newline="") as stream:
        writer = csv.DictWriter(stream, fieldnames=list(rows[0]), delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, nargs="?", default=Path("target/csn-230"))
    parser.add_argument("--output-dir", type=Path, help="write per-query and per-dataset TSV files")
    args = parser.parse_args()
    detail, summary = evaluate(args.root)
    total = {
        "dataset": "all",
        "queries": sum(row["queries"] for row in summary),
    }
    for field in summary[0]:
        if field not in (
            "dataset", "queries", "policy_added_names", "policy_lost_names",
            "4096_mean_bytes", "policy_mean_bytes", "4096_mean_lines", "policy_mean_lines",
        ):
            total[field] = sum(row[field] for row in summary)
    total["4096_mean_bytes"] = round(total["4096_bytes"] / total["queries"], 1)
    total["policy_mean_bytes"] = round(total["policy_bytes"] / total["queries"], 1)
    total["4096_mean_lines"] = round(total["4096_lines"] / total["queries"], 1)
    total["policy_mean_lines"] = round(total["policy_lines"] / total["queries"], 1)
    summary.append(total)
    if args.output_dir:
        args.output_dir.mkdir(parents=True, exist_ok=True)
        write_tsv(args.output_dir / "progressive-symbol-details.tsv", detail)
        write_tsv(args.output_dir / "progressive-symbol-summary.tsv", summary)
    writer = csv.DictWriter(sys.stdout, fieldnames=list(summary[0]), delimiter="\t", lineterminator="\n")
    writer.writeheader()
    writer.writerows(summary)


if __name__ == "__main__":
    main()
