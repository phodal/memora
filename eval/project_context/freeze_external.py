"""Recreate the six public, line-preserving CodeSearchNet fixture trees."""
import argparse
import collections
import csv
import hashlib
import importlib
import json
from pathlib import Path
import re
import subprocess
import tarfile

import duckdb
from tree_sitter import Language, Parser

HERE = Path(__file__).resolve().parent
EXTENSIONS = {"python": ".py", "go": ".go", "javascript": ".js"}


def snapshot(archive_path, language):
    extension = EXTENSIONS[language]
    parser = Parser(Language(importlib.import_module("tree_sitter_" + language).language()))
    files, original = {}, {}
    # Read text members as data. Do not extract or execute archive entries.
    with tarfile.open(archive_path) as archive:
        for entry in archive:
            if not entry.isfile() or not entry.name.endswith(extension) or entry.name.endswith(".min.js"):
                continue
            _, sep, path = entry.name.partition("/")
            excluded = {"vendor", "node_modules", "..", ".git", "dist", "build"}
            if (not sep or not re.fullmatch(r"[A-Za-z0-9_./@+-]+", path)
                    or set(Path(path).parts) & excluded or path.startswith("/")):
                continue
            try:
                data = archive.extractfile(entry).read().decode().replace("\r\n", "\n").encode()
            except UnicodeDecodeError:
                continue
            original[path] = data.decode().split("\n")
            nodes = [parser.parse(data).root_node]
            spans = []
            while nodes:
                node = nodes.pop()
                string_statement = (language == "python" and node.type == "expression_statement"
                                    and node.named_child_count == 1
                                    and node.named_children[0].type in ("string", "concatenated_string"))
                if "comment" in node.type or string_statement:
                    spans.append((node.start_byte, node.end_byte))
                else:
                    nodes.extend(node.named_children)
            content = bytearray(data)
            for start, end in spans:
                content[start:end] = re.sub(rb"[^\n]", b" ", data[start:end])
            files[path] = "\n".join(line.rstrip() for line in content.decode().split("\n"))
    return files, original


def question_set(files, original, language, version, parquet, upstream):
    rows = duckdb.sql(
        """SELECT func_path_in_repository,func_name,func_code_string,
                  func_documentation_string,func_code_url
           FROM read_parquet(?) WHERE repository_name=? ORDER BY func_code_url""",
        params=[str(parquet), upstream],
    ).fetchall()
    corpus = " ".join("\n".join(files.values()).split()).lower()
    cases = []
    for path, name, code, doc, url in rows:
        if path not in files or version not in url:
            continue
        start, end = map(int, re.search(r"#L(\d+)-L(\d+)", url).groups())
        if "\n".join(original[path][start - 1:end]).strip() != code.strip():
            continue
        name = name.split(".")[-1]
        lines = [re.sub(r"^\s*(?://+|\*+)\s*", "", line) for line in doc.splitlines()]
        question = " ".join(re.split(r"\n\s*\n|\s+@\w+", "\n".join(lines).strip())[0].split())
        if language == "go":
            question = re.sub("^" + re.escape(name) + r"\s+", "", question)
        if (not name or re.search(r"\b" + re.escape(name) + r"\b", question, re.I)
                or not 8 <= len(question.split()) <= 40 or question.lower() in corpus):
            continue
        source = files[path].split("\n")[start - 1:end]
        refs = [start + i for i, line in enumerate(source) if line.strip()]
        if not 4 <= len(refs) <= 40 or len("\n".join(source).encode()) > 1300 or name not in source[0]:
            continue
        cases.append(dict(key=hashlib.sha256(url.encode()).hexdigest()[:12],
                          q=question, name=name, path=path, start=start, end=end, refs=refs, url=url))
    counts = collections.Counter(case["q"] for case in cases)
    return sorted((case for case in cases if counts[case["q"]] == 1),
                  key=lambda case: case["key"])[:24]


def freeze(input_root, output_root):
    with (HERE / "navigation-fixtures.tsv").open() as stream:
        manifest = list(csv.DictReader(stream, delimiter="\t"))
    output_root.mkdir()
    for row in manifest:
        if row["suite"] != "external":
            continue
        name, language = row["repo"], row["language"]
        assets = input_root / "independent"
        parquet = input_root / "test.parquet" if language == "python" else assets / f"{language}.parquet"
        files, original = snapshot(assets / f"{name}.tar.gz", language)
        cases = question_set(files, original, language, row["upstream_commit"], parquet, row["upstream"])
        encoded = json.dumps(cases, indent=2).encode()
        if len(cases) != 24 or hashlib.sha256(encoded).hexdigest() != row["cases_sha256"]:
            raise ValueError(f"questions did not match the frozen manifest for {name}")
        folder = output_root / name
        folder.mkdir()
        for path, content in files.items():
            dest = folder / path
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_text(content, encoding="utf-8")
        git = ["git", "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false",
               "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid"]
        subprocess.run([*git, "init", "-q"], cwd=folder, check=True)
        subprocess.run([*git, "add", "-f", "."], cwd=folder, check=True)
        subprocess.run([*git, "commit", "-qm", "snapshot"], cwd=folder, check=True)
        tree = subprocess.check_output([*git, "rev-parse", "HEAD^{tree}"], cwd=folder, text=True).strip()
        if tree != row["fixture_tree"]:
            raise ValueError(f"tree did not match the frozen manifest for {name}")
        (output_root / f"{name}.json").write_bytes(encoded)
        print(name, len(files), len(cases), tree)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("input", type=Path)
    parser.add_argument("output", type=Path, help="New independent fixture directory")
    args = parser.parse_args()
    freeze(args.input.resolve(), args.output.resolve())
