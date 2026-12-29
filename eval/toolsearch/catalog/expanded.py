"""Run the frozen English crossover. No raw model or tool content is persisted."""

import argparse
import csv
import io
import json
import random
import re
import subprocess
import tarfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from agent import HERE, READS, SOURCE, run


def table(name):
    with (HERE / name).open() as f:
        return list(csv.DictReader(f, delimiter="\t"))


def packages(root):
    snapshots = {"ledger": {"ledger.py": SOURCE.encode()}}
    for repo in table("projects.tsv"):
        archive = subprocess.check_output(
            ["git", "-C", root / repo["repo"], "archive", repo["revision"], "--", repo["scope"]]
        )
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            snapshots[repo["repo"]] = {
                f.name: tar.extractfile(f).read()
                for f in tar
                if f.isfile()
                and f.name.endswith(".py")
                and "test" not in f.name
                and f.name.startswith(repo["scope"] + "/")
                and ".." not in Path(f.name).parts
            }
    return snapshots


def cases():
    yield from table("english.tsv")
    for row in table("agent-cases.tsv"):
        yield {"repo": "ledger", "file": "ledger.py", "expected": row["expected"], "query": row["en"]}


def contains(case, text):
    expected = case["expected"]
    if case["repo"] == "ledger":
        return expected in text
    return re.search(r"(?<!\w)" + re.escape(expected) + r"(?!\w)", text) is not None


def events(case, result, seconds):
    timeout = isinstance(result, subprocess.TimeoutExpired)
    raw = result.stdout or ""
    if isinstance(raw, bytes):
        raw = raw.decode(errors="replace")
    errors, calls, business, reasons, output, thinking, answers, final = [], [], [], [], [], [], [], []
    starts = truncated = 0
    filename = Path(case["file"]).name
    for line in raw.splitlines():
        if not line.startswith("{"):
            continue
        try:
            event = json.loads(line)
        except ValueError:
            errors.append("invalid_json")
            continue
        kind = event.get("type")
        part = event.get("part", {})
        if kind == "step_start":
            starts += 1
        elif kind == "step_finish":
            reason = part.get("reason", "unknown")
            reasons.append(reason if re.fullmatch("[a-z_-]+", reason) else "other")
            output.append(part.get("tokens", {}).get("output", -1))
            thinking.append(part.get("tokens", {}).get("reasoning", -1))
        elif kind == "tool_use":
            name = part["tool"].removeprefix("memora_")
            assert name in READS, name
            state = part["state"]
            ok = state["status"] == "completed"
            calls.append(name if ok else name + "!")
            truncated += int(state.get("metadata", {}).get("truncated") is True)
            final.clear()
            if name != "tool_search":
                text = state.get("output", "") or ""
                business.append((ok, ok and contains(case, text), filename in text))
        elif kind == "text":
            answers.append(part["text"])
            final.append(part["text"])
        elif kind == "error":
            errors.append("provider_or_client")
    if not timeout and result.returncode:
        errors.append("exit_nonzero")
    answer, last = " ".join(answers).strip(), " ".join(final).strip()
    evidence = any(hit and file for _, hit, file in business)

    def strict(s):
        return int(evidence and contains(case, s) and filename in s)

    stop = reasons[-1] if reasons else "none"
    category = "text"
    if not answer:
        if timeout:
            category = "timeout"
        elif errors:
            category = "error"
        elif stop == "length":
            category = "length"
        elif stop == "tool-calls":
            category = "tool_limit" if starts >= 4 else "tool_stop"
        else:
            category = "stop_empty" if stop == "stop" else "unknown"
    return {
        "calls": ",".join(calls),
        "starts": starts,
        "finishes": len(reasons),
        "stop": stop,
        "reasons": ",".join(reasons),
        "output_tokens": ",".join(map(str, output)),
        "reasoning_tokens": ",".join(map(str, thinking)),
        "errors": ",".join(errors),
        "timeout": int(timeout),
        "failed_tools": sum(c.endswith("!") for c in calls),
        "truncated_tools": truncated,
        "first_completed": int(bool(business and business[0][0])),
        "first_evidence": int(bool(business and business[0][1])),
        "evidence": int(evidence),
        "has_answer": int(contains(case, answer)),
        "has_file": int(filename in answer),
        "strict": strict(answer),
        "final_strict": strict(last),
        "empty": int(not answer),
        "final_empty": int(not last),
        "category": category,
        "seconds": seconds,
    }


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("sources", type=Path)
    p.add_argument("main", type=Path)
    p.add_argument("guarded", type=Path)
    p.add_argument("output", type=Path)
    p.add_argument("--port", type=int, default=18887)
    args = p.parse_args()
    repos = packages(args.sources)
    tasks = list(cases())
    assert len(tasks) == 60
    for task in tasks:
        assert task["expected"].encode() in repos[task["repo"]][task["file"]]
    rng = random.Random(292)
    order = list(range(len(tasks)))
    rng.shuffle(order)
    jobs = []
    for i in order:
        arms = ["main", "default", "focus"]
        rng.shuffle(arms)
        jobs.extend((i, a) for a in arms)

    def execute(job):
        i, arm = job
        task = tasks[i]
        binary = args.main if arm == "main" else args.guarded
        prompt = task["query"] + " Reply with the answer and filename only."
        metrics = run(
            binary.resolve(),
            prompt,
            task["expected"],
            args.port,
            arm == "focus",
            files=repos[task["repo"]],
            observe=lambda r, s: events(task, r, s),
        )
        return dict(id=i + 1, repo=task["repo"], arm=arm, **metrics)

    with args.output.open("x") as f, ThreadPoolExecutor(2) as pool:
        for n, row in enumerate(pool.map(execute, jobs)):
            if n == 0:
                writer = csv.DictWriter(f, list(row), delimiter="\t", lineterminator="\n")
                writer.writeheader()
            writer.writerow(row)
            f.flush()


if __name__ == "__main__":
    main()
