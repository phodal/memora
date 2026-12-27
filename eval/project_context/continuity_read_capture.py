"""Resolve a predecessor-selected source line from that session's Read events."""
from dataclasses import dataclass
import hashlib
from subprocess import CalledProcessError

from continuity_verification_range import OID, pinned_lines, project_path
from local_agent import READ_LIMIT_NOTICE, READ_MAX_LINES
from protocol import git

# Same byte budget as a historical source observation submitted to WorkItem.
MAX_OBSERVATION_BYTES = 2048


@dataclass(frozen=True)
class ReadLine:
    call_id: str
    number: int
    text: str

    def report(self, path, revision):
        return {
            "read_ref": hashlib.blake2s(self.call_id.encode(), digest_size=16).hexdigest(),
            "source_commit": revision,
            "path": path,
            "start_line": self.number,
            "lines": [self.text],
        }


def native_lines(path, events):
    """Read only complete numbered rows within a successful call's bounds."""
    for call_id, args, result in events:
        if not isinstance(call_id, str) or not call_id or args.get("path") != path:
            continue
        start, count = args.get("start", 1), args.get("count", 80)
        if type(start) is not int or type(count) is not int:
            continue
        start = max(1, start)
        count = min(READ_MAX_LINES, max(1, count))
        # The tool emits contiguous numbered rows, optionally ending with
        # a byte-limit notice. Do not salvage rows from a malformed result.
        rows = result.split("\n")
        if rows and rows[-1] == READ_LIMIT_NOTICE:
            rows.pop()
        valid = []
        for offset, row in enumerate(rows):
            number, sep, content = row.partition(": ")
            if offset >= count or not sep or number != str(start + offset):
                break
            valid.append(ReadLine(call_id, start + offset, content))
        else:
            yield from valid


def observed_reads(repo, revision, path, observation, selected_line, events):
    """Return exact-text and coordinate-selected WorkItem reports.

    The path and coordinate are declared by the predecessor. The report's
    text must come from its successful tool event and match the pinned file.
    Neither benchmark coordinates nor the successor workspace is consulted.
    """
    if not project_path(path) or not isinstance(revision, str) or not OID.fullmatch(revision):
        return None, None
    events = tuple(native_lines(path, events))
    if not events:
        return None, None

    def stable():
        return (git(repo, "--no-replace-objects", "rev-parse", "HEAD") == revision
                and not git(repo, "--no-replace-objects", "--literal-pathspecs", "status",
                            "--porcelain", "--", path))

    try:
        actual = pinned_lines(repo, revision, path) if stable() else None
        if actual is None or not stable():
            return None, None
    except (OSError, UnicodeError, CalledProcessError):
        return None, None

    by_line = {}
    conflicting_rows = set()
    for row in events:
        if row.number > len(actual) or row.text != actual[row.number - 1]:
            conflicting_rows.add(row.number)
        elif (row.text.strip() and "\0" not in row.text
              and len(row.text.encode()) + 1 <= MAX_OBSERVATION_BYTES):
            by_line[row.number] = row
    for number in conflicting_rows:
        by_line.pop(number, None)

    quoted = observation.strip() if isinstance(observation, str) else ""
    quote_matches = [row for row in by_line.values() if quoted and row.text.strip() == quoted]
    exact = quote_matches[0] if len(quote_matches) == 1 else None
    pointer = by_line.get(selected_line) if type(selected_line) is int else None
    # A coordinate can disambiguate identical lines or replace a failed
    # transcription. It cannot override a different witnessed quotation.
    if pointer and quote_matches and pointer not in quote_matches:
        pointer = None
    return (exact.report(path, revision) if exact else None,
            pointer.report(path, revision) if pointer else None)
