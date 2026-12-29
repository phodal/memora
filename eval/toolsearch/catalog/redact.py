"""Remove agent text, check the call allow-list, and compare paired OpenCode runs."""
import csv
from pathlib import Path
import sys

from agent import HERE, READS


def read(path):
    with path.open() as f:
        return list(csv.DictReader(f, delimiter="\t"))


def redact(raw, out):
    cases = read(HERE / "agent-cases.tsv")
    rows = read(raw)
    assert len(rows) == 4 * len(cases)
    for row in rows:
        text = row.pop("answer")
        expected = cases[int(row["id"])-1]["expected"]
        row["contains_expected"] = int(expected in text)
        row["contains_file"] = int("ledger.py" in text)
        row["empty"] = int(not text)
        row["timeout"] = int(row["calls"] == "timeout")
        calls = [x for x in row["calls"].split(",") if x not in ("", "timeout", "ERROR")]
        assert all(call.rstrip("!") in READS for call in calls)
        business = [x for x in calls if x.rstrip("!") != "tool_search"]
        row["first_completed"] = int(bool(business and not business[0].endswith("!")))
    with out.open("w") as f:
        writer = csv.DictWriter(f, fieldnames=list(rows[0]), delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
    for lang in ("zh", "en"):
        print(lang)
        a, b = [{int(r["id"]): r for r in rows if r["language"] == lang and r["arm"] == arm}
                for arm in ("baseline", "candidate")]
        assert a.keys() == b.keys() == set(range(1, len(cases)+1))
        for key in ("first_completed", "first_evidence", "strict", "discovery", "timeout", "empty"):
            left, right = [[int(data[i][key]) for i in a] for data in (a, b)]
            delta = [y-x for x, y in zip(left, right)]
            print(key, sum(left), sum(right), "+", delta.count(1), "-", delta.count(-1))


if __name__ == "__main__":
    redact(*map(Path, sys.argv[1:]))
