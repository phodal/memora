"""Paired OpenCode step-budget sensitivity. No changes to prompts or tool selection."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import csv
from pathlib import Path
import random

from agent import run
from expanded import cases, events, packages


def design():
    # Two fixed positions per ten-question project. Ledger IDs 1,7,15,16,17,20
    # were empty at least twice across the four historical English arms.
    ids = [3, 8, 13, 18, 23, 28, 33, 38, 41, 47, 55, 56, 57, 60]
    rng = random.Random(291292)
    rng.shuffle(ids)
    jobs = []
    for i in ids:
        for steps in rng.sample([4, 6], 2):
            jobs.append((i, steps))
    return jobs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sources", type=Path)
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--port", type=int, default=18887)
    args = parser.parse_args()
    snapshots = packages(args.sources)
    tasks = list(cases())

    def execute(job):
        i, steps = job
        task = tasks[i-1]
        prompt = task["query"] + " Reply with the answer and filename only."
        metrics = run(args.binary.resolve(), prompt, task["expected"], args.port,
                      files=snapshots[task["repo"]], steps=steps,
                      observe=lambda result, seconds: events(task, result, seconds))
        return dict(id=i, repo=task["repo"], steps=steps, **metrics)

    with args.output.open("x") as f, ThreadPoolExecutor(2) as pool:
        for n, row in enumerate(pool.map(execute, design())):
            if n == 0:
                writer = csv.DictWriter(f, list(row), delimiter="\t", lineterminator="\n")
                writer.writeheader()
            writer.writerow(row)
            f.flush()


if __name__ == "__main__":
    main()
