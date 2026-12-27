"""Resolve witnessed lines in clean forward workspaces for evaluation.

Git rename detection proposes a file pair. Exact source lines and diff
boundaries corroborate coordinates. The caller must still read current source.
"""
from collections import Counter
from dataclasses import dataclass
from subprocess import CalledProcessError, check_output

from continuity_verification_range import (
    HUNK, MAX_NATIVE_FILE_BYTES, MAX_NATIVE_READ_LINES, OID, pinned_lines,
    project_path, unique_regular_blobs,
)
from protocol import git


@dataclass(frozen=True)
class Location:
    path: str
    start: int
    count: int
    basis: str

    def read(self):
        return {"path": self.path, "start": self.start, "count": self.count}


def tree_entry(repo, revision, path):
    raw = git(repo, "--no-replace-objects", "--literal-pathspecs", "ls-tree", "-z",
              revision, "--", path)
    if not raw:
        return None
    header, sep, actual = raw.removesuffix("\0").partition("\t")
    fields = header.split()
    if (sep and actual == path and len(fields) == 3 and fields[1] == "blob"
            and fields[0] in ("100644", "100755") and OID.fullmatch(fields[2])):
        return fields[0], fields[2]
    raise ValueError("source is not a regular committed file")


def blob_lines(repo, oid):
    size = int(git(repo, "--no-replace-objects", "cat-file", "-s", oid))
    if size > MAX_NATIVE_FILE_BYTES:
        return None
    value = check_output(["git", "--no-replace-objects", "cat-file", "blob", oid], cwd=repo)
    if len(value) != size or b"\0" in value:
        return None
    text = value.decode("utf-8").replace("\r\n", "\n")
    result = text.removesuffix("\n").split("\n") if text else []
    return result if result == text.splitlines() else None


def rename_destination(repo, before, after, path):
    raw = git(repo, "--no-replace-objects", "diff", "--name-status", "-z",
              "--find-renames", "--diff-filter=R", before, after, "--")
    tokens = raw.removesuffix("\0").split("\0") if raw else []
    if len(tokens) % 3:
        return None
    matches = [new for status, old, new in zip(tokens[::3], tokens[1::3], tokens[2::3])
               if status.startswith("R") and old == path and project_path(new)]
    return matches[0] if len(matches) == 1 else None


def map_line(before, after, patch, line, *, moved):
    """Map a physical source coordinate via verified unmodified segments."""
    edits = []
    segments = []
    prior_old = prior_new = 0
    for a, an, b, bn in HUNK.findall(patch):
        an, bn = int(an or "1"), int(bn or "1")
        a, b = int(a) - bool(an), int(b) - bool(bn)
        if (not prior_old <= a <= a + an <= len(before)
                or not prior_new <= b <= b + bn <= len(after)
                or before[prior_old:a] != after[prior_new:b]):
            return None
        segments.append((prior_old, a, prior_new))
        edits.append((a, an, b, bn))
        prior_old, prior_new = a + an, b + bn
    if before[prior_old:] != after[prior_new:]:
        return None
    segments.append((prior_old, len(before), prior_new))

    offset = line - 1
    if not 0 <= offset < len(before):
        return None
    bfreq = Counter(before) if moved else None
    afreq = Counter(after) if moved else None

    def distinctive(text):
        return bool(text.strip()) and bfreq[text] == afreq[text] == 1

    for first, end, target in segments:
        if first <= offset < end:
            if not moved or distinctive(before[offset]):
                return target + offset - first + 1, 1
            return None
    for index, (a, an, b, bn) in enumerate(edits):
        if not a <= offset < a + an:
            continue
        if not 1 <= bn <= MAX_NATIVE_READ_LINES:
            return None
        if moved:
            leading, _, _ = segments[index]
            _, trailing, _ = segments[index + 1]
            if (not any(map(distinctive, before[leading:a]))
                    or not any(map(distinctive, before[a + an:trailing]))):
                return None
        return b + 1, bn
    return None


def workspace_range(repo, anchor, after):
    """Propose a live Read range without sending current source text."""
    if not anchor:
        return None
    before, path, line = (anchor[k] for k in ("source_commit", "path", "line"))
    if (not OID.fullmatch(before) or not OID.fullmatch(after)
            or not project_path(path) or type(line) is not int or line < 1):
        return None
    try:
        if (git(repo, "--no-replace-objects", "rev-parse", "HEAD") != after
                or git(repo, "--no-replace-objects", "merge-base", before, after) != before):
            return None
        old = tree_entry(repo, before, path)
        if not old:
            return None
        new = tree_entry(repo, after, path)
        moved = new is None
        destination = path
        if moved:
            destination = rename_destination(repo, before, after, path)
            if destination is None or tree_entry(repo, before, destination):
                return None
            new = tree_entry(repo, after, destination)
            if not new or old[0] != new[0]:
                return None
            # A copied exact object is a potential alternative source identity.
            if (unique_regular_blobs(repo, before, old[1]) != {path: old[0]}
                    or unique_regular_blobs(repo, after, new[1]) != {destination: new[0]}):
                return None

        def stable():
            return (git(repo, "--no-replace-objects", "rev-parse", "HEAD") == after
                    and not git(repo, "--no-replace-objects", "--literal-pathspecs", "status",
                                "--porcelain", "--untracked-files=all", "--",
                                *dict.fromkeys((path, destination))))

        if not stable():
            return None
        live = pinned_lines(repo, after, destination)
        if live is None:
            return None
        if old == new:
            return Location(destination, line, 1, "exact_move" if moved else "same_file") if (
                line <= len(live) and stable()
            ) else None
        old_lines = blob_lines(repo, old[1])
        if old_lines is None:
            return None
        diff = git(repo, "--no-replace-objects", "diff", "--no-color", "--no-ext-diff",
                   "--no-textconv", "--diff-algorithm=myers", "--unified=0", old[1], new[1])
        window = map_line(old_lines, live, diff, line, moved=moved)
        if window and stable():
            return Location(destination, *window, "edited_move" if moved else "same_path_edit")
    except (OSError, UnicodeError, ValueError, CalledProcessError):
        return None
    return None
