"""Compare repeated runs including paired flips and intent-level uncertainty."""
import csv
from pathlib import Path
import random
import sys


def load(path, arm):
    with path.open() as f:
        rows = [r for r in csv.DictReader(f, delimiter="\t") if r["arm"] == arm]
    assert len(rows) == 40
    for row in rows:
        row["read_error"] = int("code_read!" in row["calls"].split(","))
    return {(int(r["id"]), r["language"]): r for r in rows}


def report(first, second):
    arms = [load(first, "baseline"), load(first, "candidate"),
            load(second, "baseline"), load(second, "candidate")]
    keys = [(i, lang) for i in range(1, 21) for lang in ("zh", "en")]
    for metric in ("first_completed", "first_evidence", "strict", "empty", "read_error"):
        values = [[int(arm[key][metric]) for key in keys] for arm in arms]
        _, earlier, base, candidate = values
        repeat_flips = sum(a != b for a, b in zip(earlier, base))
        delta = [b - a for a, b in zip(base, candidate)]
        # Preserve both languages for each intent on each draw.
        clusters = [a + b for a, b in zip(delta[::2], delta[1::2])]
        rng = random.Random(287)
        draws = sorted(sum(rng.choices(clusters, k=len(clusters))) / len(delta) for _ in range(5000))
        print(metric, "zh", [sum(v[::2]) for v in values], "en", [sum(v[1::2]) for v in values],
              "combined", [sum(v) for v in values], "repeat flips", repeat_flips,
              "paired +", delta.count(1), "-", delta.count(-1), "95%", draws[125], draws[4874])


if __name__ == "__main__":
    report(*map(Path, sys.argv[1:]))
