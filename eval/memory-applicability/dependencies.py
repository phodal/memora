"""Re-run the #286 report cases with three independent binding policies.

Usage: python dependencies.py EVIDENCE MEMORA SPECMEM PACKAGING > results.tsv
The two upstream evidence programs are loaded unchanged from the Markdown appendix.
"""
import csv
import hashlib
import runpy
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

# Only the mechanical arm runs through this adapter. It has no case, label,
# repository history or future revision input. The report checks the original
# manual locus response before starting the edit loop.
ADAPTER = """
import json, os, subprocess, sys
argv = [binary, *sys.argv[1:]]
if "locus" not in argv:
    os.execv(binary, argv)
pos = argv.index("locus")
original = subprocess.check_output(argv)
cmd = [*argv[:pos], "dependencies", argv[pos+1]]
plan = json.loads(subprocess.check_output(cmd))
with open(output, "x") as f:
    json.dump(plan, f)
ids = [s["stable_id"] for s in plan["suggestions"]]
assert len(ids) <= 3
if ids:
    args = [arg for key in ids for arg in ("--select", key)]
    saved = json.loads(subprocess.check_output([*cmd, "--confirm", plan["revision"], *args]))
    assert sorted(x["stable_id"] for x in saved["confirmed"]) == sorted(ids)
sys.stdout.buffer.write(original)
"""


def load(path, digest):
    if hashlib.sha256(path.read_bytes()).hexdigest() != digest:
        raise ValueError(f"Unexpected report program: {path}")
    return runpy.run_path(str(path))


def main(evidence, binary, spec, packaging):
    import json

    assert subprocess.check_output(
        ["git", "-C", spec, "rev-parse", "HEAD"], text=True
    ).strip() == "44a97f84c3fc0a1bee3f0d58c4bfcd4ccd05d040"
    fresh = load(evidence / "freshness.py",
                 "3bf4e42e5673abd012475112cdf7238e1dce9f562825f3eb1fe3f8a5676f2c75")
    real = load(evidence / "packaging_cases.py",
                "51de4d818e7f25314578e5bb439f3c1f841465e6f10a1e2a2ebd7756d858e839")
    table = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    table.writerow("case edit observed entry_sent top3_sent manual_sent suggestions".split())
    for case in ["py", "rs", "ts", "go", *real["CASES"]]:
        results = {}
        for mode in ("entry", "top3", "manual"):
            with TemporaryDirectory() as folder:
                root = Path(folder).resolve()
                cli = binary
                if mode == "top3":
                    cli = root / "adapter"
                    log = root / "plan.json"
                    cli.write_text(f"#!{sys.executable}\nbinary={str(binary)!r}\noutput={str(log)!r}\n" + ADAPTER)
                    cli.chmod(0o700)
                if isinstance(case, str):
                    policy = "explicit_chain" if mode == "manual" else "single"
                    rows = fresh["run_case"](root, case, policy, cli, spec)
                    results[mode] = [(r[0], r[2], r[3], r[4]) for r in rows]
                else:
                    rows = real["test"](root, cli, spec, packaging, case, mode == "manual")
                    results[mode] = [(r[0], r[3], r[6], r[7]) for r in rows]
                if mode == "top3":
                    plan = json.loads(log.read_text())
                    names = ",".join(s["symbol_name"] for s in plan["suggestions"]) or "-"
                    print(case if isinstance(case, str) else case[0], names, plan["gaps"], file=sys.stderr)
        for entry, top3, manual in zip(*results.values(), strict=True):
            assert entry[:3] == top3[:3] == manual[:3]
            table.writerow([*entry, top3[-1], manual[-1], names])
        sys.stdout.flush()


if __name__ == "__main__":
    main(*(Path(x).resolve() for x in sys.argv[1:]))
