#!/usr/bin/env python3
"""Reproduce semantic-diff, incremental, and real-commit graph metrics."""
from __future__ import annotations

import json
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / "target" / "release" / "memora"

# Release-vs-release baseline from PR head 32318a3, measured with
# `target/release/memora` on the same machine as the current run.
BASELINE = {
    "profile": "release",
    "commit": "32318a3",
    "full_index_ms": 1809.03,
    "single_file_update_ms": 248.56,
    "impact_ms": 98.13,
    "commit_21905dd_ms": 6016.64,
    "diff_21905dd_ms": 6043.41,
}


def run(args, cwd=ROOT, check=True):
    return subprocess.run(args, cwd=cwd, check=check, text=True, capture_output=True)


def cli(db: Path, project: Path, *args):
    started = time.perf_counter()
    proc = run([str(BIN), "--db", str(db), "--project", str(project), *args])
    elapsed_ms = (time.perf_counter() - started) * 1000
    payload = proc.stdout
    data = None
    if payload.strip():
        try:
            data = json.loads(payload)
        except json.JSONDecodeError:
            data = payload
    return data, elapsed_ms, proc.returncode


def git(project: Path, *args):
    return run(["git", *args], cwd=project).stdout.strip()


def labeled_metrics():
    proc = run(
        [
            "cargo",
            "test",
            "-p",
            "memora-code",
            "--locked",
            "--test",
            "eval_metrics",
            "--",
            "--nocapture",
        ]
    )
    match = re.search(r"EVAL_METRICS (\{.*\})", proc.stdout)
    if not match:
        raise RuntimeError(f"missing EVAL_METRICS in fixture output:\n{proc.stdout}\n{proc.stderr}")
    metrics = json.loads(match.group(1))
    metrics["ok"] = proc.returncode == 0
    return metrics


def edit_function_body(path: Path) -> None:
    text = path.read_text()
    old = 'crate::lang::name(std::path::Path::new(path)).unwrap_or("unknown")'
    new = 'crate::lang::name(std::path::Path::new(path)).unwrap_or("unknown") // incremental-eval'
    if old not in text:
        raise RuntimeError(f"could not find a function body edit site in {path}")
    path.write_text(text.replace(old, new, 1))


def main() -> int:
    run(["cargo", "build", "--locked", "--release"])
    metrics = labeled_metrics()
    report = {
        "fixture_precision": metrics["precision"],
        "fixture_recall": metrics["recall"],
        "fixture_tp": metrics["tp"],
        "fixture_fp": metrics["fp"],
        "fixture_fn": metrics["fn"],
        "fixture_ok": metrics["ok"],
        "incremental": {},
        "latency": {},
        "commits": [],
        "errors": [],
    }

    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder) / "repo"
        shutil.copytree(
            ROOT,
            work,
            ignore=shutil.ignore_patterns("target", "desktop/target"),
        )
        db = Path(folder) / "graph.sqlite3"
        _, full_ms, code = cli(db, work, "code-index")
        if code != 0:
            report["errors"].append("full index failed")
        target = work / "crates/code/src/identity.rs"
        original = target.read_text()
        edit_function_body(target)
        incremental, incr_ms, code = cli(db, work, "code-index")
        if code != 0:
            report["errors"].append("incremental index failed")
        parsed = incremental.get("parsed") if isinstance(incremental, dict) else None
        updated = incremental.get("updated") if isinstance(incremental, dict) else None
        if parsed != 1 or updated != 1:
            report["errors"].append(
                f"incremental refresh reparsed {parsed} files and updated {updated}, expected 1"
            )
        report["incremental"] = {
            "full_index_ms": round(full_ms, 2),
            "single_file_update_ms": round(incr_ms, 2),
            "speedup": round(full_ms / incr_ms, 2) if incr_ms else None,
            "parsed": parsed,
            "updated": updated,
            "edited_file": "crates/code/src/identity.rs",
            "edit": "function body comment inside language()",
        }
        target.write_text(original)

        recent = git(ROOT, "log", "--format=%H", "-n", "6", "main").splitlines()
        phase = [
            git(ROOT, "rev-parse", "4a624bb"),
            git(ROOT, "rev-parse", "21905dd"),
            git(ROOT, "rev-parse", "2e4bb4c"),
            git(ROOT, "rev-parse", "0d3798f"),
        ]
        commits = []
        for rev in recent + phase:
            if rev not in commits:
                commits.append(rev)
        for rev in commits:
            entry = {"rev": rev, "errors": []}
            try:
                commit, commit_ms, code = cli(db, work, "code", "commit", rev)
                if code != 0:
                    raise RuntimeError("commit failed")
                parent = git(ROOT, "rev-parse", f"{rev}^")
                diff, diff_ms, code = cli(db, work, "code", "diff", "--base", parent, "--head", rev)
                if code != 0:
                    raise RuntimeError("diff failed")
                impact, impact_ms, code = cli(
                    db, work, "code", "impact", "extract", "--file", "crates/code/src/parse.rs"
                )
                if code != 0:
                    raise RuntimeError("impact failed")
                changes = []
                if isinstance(commit, list) and len(commit) == 2:
                    changes = commit[1].get("files", [])
                    provenance = commit[1].get("provenance", {})
                    risk = commit[1].get("risk", {})
                elif isinstance(commit, dict):
                    changes = commit.get("files", [])
                    provenance = commit.get("provenance", {})
                    risk = commit.get("risk", {})
                else:
                    provenance, risk = {}, {}
                callers = 0
                tests = 0
                importers = 0
                dependents = 0
                if isinstance(impact, dict):
                    callers = len(impact.get("callers") or [])
                    tests = len(impact.get("tests") or [])
                    importers = len(impact.get("importers") or [])
                    dependents = impact.get("dependents_count") or 0
                entry.update(
                    {
                        "commit_ms": round(commit_ms, 2),
                        "diff_ms": round(diff_ms, 2),
                        "impact_ms": round(impact_ms, 2),
                        "changed_files": len(changes) if isinstance(changes, list) else 0,
                        "resolved_callers": callers,
                        "importers": importers,
                        "dependents_count": dependents,
                        "affected_tests": tests,
                        "provenance": provenance,
                        "risk": risk.get("level") if isinstance(risk, dict) else None,
                    }
                )
            except Exception as exc:  # noqa: BLE001
                entry["errors"].append(str(exc))
                report["errors"].append(f"{rev}: {exc}")
            report["commits"].append(entry)

        focus = next((c for c in report["commits"] if c.get("rev", "").startswith("21905dd")), None)
        impact_samples = [c["impact_ms"] for c in report["commits"] if "impact_ms" in c]
        report["latency"] = {
            "binary": "target/release/memora",
            "profile": "release",
            "before": BASELINE,
            "after": {
                "full_index_ms": report["incremental"].get("full_index_ms"),
                "single_file_update_ms": report["incremental"].get("single_file_update_ms"),
                "impact_ms": round(min(impact_samples), 2) if impact_samples else None,
                "commit_21905dd_ms": None if focus is None else focus.get("commit_ms"),
                "diff_21905dd_ms": None if focus is None else focus.get("diff_ms"),
                "commit_21905dd_files": None if focus is None else focus.get("changed_files"),
            },
        }

    out = ROOT / "eval" / "graph" / "last-run.json"
    out.write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))
    failed = (
        report["errors"]
        or not report["fixture_ok"]
        or report["fixture_precision"] != 1.0
        or report["fixture_recall"] != 1.0
    )
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
