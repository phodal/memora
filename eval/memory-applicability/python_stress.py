"""Run with Python 3.13 -B in an isolated environment with trusted fixture checkouts.

python -B python_stress.py FIXTURES MEMORA [BEFORE_BINARY] > results.tsv
The candidate only sees one extracted module in an isolated Git project.
"""
import __future__
import ast
import csv
import importlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile

# Import paths, pinned commits, entry and runnable probe, helper mutation, unrelated function.
CASES = [
    ("requests/src", "76dfda3dbbe33933fa68700320ad889a3b97aa6a", "requests.utils",
     "requote_uri", "requote_uri('%41')", "unquote_unreserved", "'zzz'", "dotted_netmask"),
    ("click/src", "874ca2bc1c30d93a4ac6e36a15ed685eafe89097", "click._compat",
     "get_best_encoding", "get_best_encoding(type('S',(),{'encoding':'ascii'})())",
     "is_ascii_encoding", "False", "_is_binary_reader"),
    ("more-itertools", "4998a257373f36e91edef7324572ed8df10f39d1", "more_itertools.recipes",
     "unique", "list(unique('aabc'))", "unique_justseen", "iter('x')", "take"),
    ("attrs/src", "6771a04893780166e4b7826b63599f43ac30d00a", "attr._make",
     "attrib", "attrib().eq", "_determine_attrib_eq_order", "(False,None,False,None)", "_compile_and_eval"),
    ("boltons", "992a58c1036fcf4d52cbf3313b6217b7c07b11d9", "boltons.strutils",
     "unit_len", "unit_len([1,2])", "pluralize", "'mut'", "camel2under"),
]


def execute(module, src, entry, probe, helper, unrelated):
    # Recompile functions against the edited namespace. Include the intermediary
    # used in boltons so it sees the mutated helper instead of its original globals.
    ns = vars(module).copy()
    ns.pop(helper, None)
    ns.pop(unrelated, None)
    for func in ast.parse(src).body:
        if isinstance(func, ast.FunctionDef) and func.name in {entry, helper, unrelated, "cardinalize"}:
            code = compile(ast.Module([func], type_ignores=[]), module.__file__, "exec",
                           flags=__future__.annotations.compiler_flag)
            exec(code, ns)
    try:
        return repr(eval(probe, ns))
    except Exception as exc:
        return type(exc).__name__


def mutations(src, helper, replacement, unrelated):
    def change(name, line=None):
        node = next(n for n in ast.parse(src).body if isinstance(n, ast.FunctionDef) and n.name == name)
        lines = src.splitlines(True)
        if line is None:
            del lines[node.lineno - 1:node.end_lineno]
        else:
            first = node.body[1 if ast.get_docstring(node) else 0]
            lines.insert(first.lineno - 1, f"    {line}\n")
        return "".join(lines)

    return {
        "initial": src,
        "return": change(helper, "return " + replacement),
        "exception": change(helper, "raise ValueError()"),
        "delete": change(helper),
        "rename": src.replace(f"def {helper}(", f"def renamed_{helper}("),
        "unrelated_pass": change(unrelated, "pass"),
        "comment": change(helper, "# changed comment"),
        "inert_branch": change(helper, "if False: return None"),
        "unrelated_delete": change(unrelated),
        "restore": src,
    }


def measure(binary, entry, original, versions, confirm):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        repo = root / "repo"
        repo.mkdir()
        path = repo / "module.py"
        path.write_text(versions["initial"])
        subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
        subprocess.run(["git", "add", "module.py"], cwd=repo, check=True)

        def cli(*args):
            cmd = [binary, "--home", root / "home", "--db", root / "db", "--project", repo, *args]
            return json.loads(subprocess.check_output(cmd, cwd=repo, timeout=60))

        cli("code-index")
        key = str(cli("store", f"{entry} return value {original}", "--kind", "decision"))
        cli("review", key, "approve")
        cli("locus", key, "--path", path.name, "--symbol", entry)
        preview = cli("dependencies", key)
        choices = preview["suggestions"]
        assert len(choices) <= 3
        if confirm and choices:
            selection = [arg for s in choices for arg in ("--select", s["stable_id"])]
            cli("dependencies", key, "--confirm", preview["revision"], *selection)
        sent = []
        for src in versions.values():
            path.write_text(src)
            cli("code-index")
            sent.append(int(int(key) in cli("recall", entry)["selected"]))
        return sent


def main(fixtures, candidate, baseline=None):
    out = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    fields = ["module", "revision", "entry", "helper", "edit", "observed", "entry_sent"]
    out.writerow(fields + (["top3_before"] if baseline else []) + ["top3_after"])
    for folder, revision, module_name, entry, probe, helper, replacement, unrelated in CASES:
        source = fixtures / folder
        assert subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=source, text=True).strip() == revision
        subprocess.run(["git", "diff", "--quiet", "HEAD", "--", "."], cwd=source, check=True)
        sys.path.insert(0, str(source))
        module = importlib.import_module(module_name)
        path = Path(module.__file__).resolve()
        assert path.is_relative_to(source)
        versions = mutations(path.read_text(), helper, replacement, unrelated)
        values = [execute(module, src, entry, probe, helper, unrelated) for src in versions.values()]
        assert values[0] == repr(eval(probe, vars(module)))
        assert [v == values[0] for v in values] == [True] + 4 * [False] + 5 * [True]
        arms = [measure(candidate, entry, values[0], versions, False)]
        if baseline:
            arms.append(measure(baseline, entry, values[0], versions, True))
        arms.append(measure(candidate, entry, values[0], versions, True))
        for row in zip(versions, values, *arms, strict=True):
            out.writerow([module_name, revision[:12], entry, helper, *row])
        sys.stdout.flush()


if __name__ == "__main__":
    main(*(Path(arg).resolve() for arg in sys.argv[1:]))
