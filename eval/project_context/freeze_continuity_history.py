"""Freeze unique old-to-new source transitions from pinned public Git histories."""

import argparse
from collections import Counter
from difflib import SequenceMatcher
import json
from pathlib import Path
import re
import subprocess


# Tags document how to fetch the history. The object IDs are authoritative.
REPOSITORIES = (
    ("toml", "BurntSushi/toml", "v1.4.0", "1e2c053f442c0ac99df1f5b56bae3feab98caa4f", "Go", ".go"),
    ("cobra", "spf13/cobra", "v1.8.1", "e94f6d0dd9a5e5738dca6bce03c4b1207ffbc0ec", "Go", ".go"),
    ("itsdangerous", "pallets/itsdangerous", "2.2.0", "096c8d42545d3b68ea21a4f890fb2b2d8979c0bd", "Python", ".py"),
    ("attrs", "python-attrs/attrs", "24.2.0", "6771a04893780166e4b7826b63599f43ac30d00a", "Python", ".py"),
    ("execa", "sindresorhus/execa", "v8.0.1", "f4b8b3ab601c94d1503f1010822952758dcc6350", "JavaScript", ".js"),
)

HISTORY_DEPTH = 650
CASES_PER_REPOSITORY = 20


def git(repo, *args):
    return subprocess.check_output(
        ["git", "-C", repo, "--no-replace-objects", *args],
        encoding="utf-8", errors="replace",
    ).rstrip("\n")


def fetch(repo, upstream, tag, pin):
    repo.mkdir(parents=True, exist_ok=True)
    git(repo, "init", "--quiet")
    spec = f"refs/tags/{tag}:refs/tags/{tag}" if tag else f"{pin}:refs/heads/eval-history"
    git(repo, "fetch", "--quiet", "--no-tags", f"--depth={HISTORY_DEPTH}",
        f"https://github.com/{upstream}.git", spec)
    ref = tag or "refs/heads/eval-history"
    if git(repo, "rev-parse", f"{ref}^{{commit}}") != pin:
        raise ValueError(f"{upstream} revision {ref} did not match frozen commit")


def source_changes(repo, before, after, suffix):
    paths = git(repo, "diff", "--no-ext-diff", "--no-textconv", "--no-renames",
                "--diff-filter=M", "--name-only", "-z", before, after).split("\0")
    for path in paths:
        if not path.endswith(suffix) or not re.fullmatch(r"[-\w./]+", path):
            continue
        old, new = (git(repo, "show", f"{revision}:{path}").splitlines()
                    for revision in (before, after))
        if max(len(old), len(new)) > 10_000:
            continue
        old_lines, new_lines = ([line.strip() for line in file] for file in (old, new))
        old_counts, new_counts = Counter(old_lines), Counter(new_lines)
        for kind, i, j, k, l in SequenceMatcher(None, old_lines, new_lines).get_opcodes():
            if kind != "replace" or j - i != 1 or l - k != 1:
                continue
            a, b = old_lines[i], new_lines[k]
            # Exact lines must be independently recoverable with the native
            # reader. Exclude empty, comment-only and repeated anchors.
            if (min(len(a), len(b)) < 15 or max(len(a), len(b)) > 180
                    or any(line.startswith(("#", "//", "*")) for line in (a, b))
                    or not re.search(r"\w", a) or not re.search(r"\w", b)
                    or old_counts[a] != 1 or new_counts[b] != 1
                    or old_counts[b] or new_counts[a]):
                continue
            yield path, i + 1, k + 1, old[i], new[k]


def cases(root, entry, count=CASES_PER_REPOSITORY):
    name, upstream, tag, pin, language, suffix = entry
    candidates = []
    # One row per changing commit. Neither model output nor ranking behavior
    # participates in selecting transitions.
    chain = git(root, "rev-list", "--first-parent", pin).splitlines()[:HISTORY_DEPTH]
    for after, before in zip(chain, chain[1:]):
        for item in source_changes(root, before, after, suffix):
            candidates.append((before, after, *item))
    selected, commits, transitions = [], set(), set()
    per_file = Counter()
    while len(selected) < count:
        eligible = ((per_file[path], at, row)
                    for at, row in enumerate(candidates)
                    for before, after, path, _, _, a, b in (row,)
                    if after not in commits and (path, a.strip(), b.strip()) not in transitions)
        _, _, (before, after, path, old_line, new_line, a, b) = min(eligible)
        commits.add(after)
        transitions.add((path, a.strip(), b.strip()))
        per_file[path] += 1
        location = f"{path} near line {old_line}"
        # The task state is synthetic and derived solely from the previous
        # workspace. Only the fixture and scorer see the future revision.
        selected.append({
            "id": f"{name}-{after[:12]}", "name": name, "upstream": upstream,
            "tag": tag, "history_pin": pin, "language": language,
            "head": before, "tree": git(root, "rev-parse", f"{before}^{{tree}}"),
            "after_head": after, "after_tree": git(root, "rev-parse", f"{after}^{{tree}}"),
            "family": "committed implementation change",
            "path": path, "old_line": old_line, "new_line": new_line, "change": [a, b],
            "objective": f"Review a focused implementation change at {location}.",
            "progress": f"Narrowed the review to one statement at {location}.",
            "failed": f"A filename-only listing for {path} could not confirm the statement.",
            "validation": f"The selected source statement was confirmed on revision {before[:12]}.",
            "decision": f"Keep the previous observation for {path} with its original revision.",
            "next_step": f"Open {path} on the current revision and verify the corresponding statement.",
            "blocker": f"The changed behavior at {location} still needs independent verification.",
        })
    return selected


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixtures", required=True, type=Path)
    parser.add_argument("--fetch", action="store_true")
    parser.add_argument("--repositories", type=Path, help="Pinned repository entries in JSON")
    parser.add_argument("--cases-per-repo", type=int, default=CASES_PER_REPOSITORY)
    args = parser.parse_args()
    if args.cases_per_repo <= 0:
        parser.error("--cases-per-repo must be positive")
    repositories = REPOSITORIES
    if args.repositories:
        repositories = [
            (entry["name"], entry["upstream"], entry.get("tag"), entry["head"],
             entry["language"], entry["suffix"])
            for entry in json.loads(args.repositories.read_bytes())
        ]
    out = []
    for entry in repositories:
        name, upstream, tag, pin, *_ = entry
        repo = args.fixtures / name
        if args.fetch:
            fetch(repo, upstream, tag, pin)
        out.extend(cases(repo, entry, args.cases_per_repo))
    print(json.dumps(out, indent=2, ensure_ascii=False))


if __name__ == "__main__":
    main()
