"""Project verified checkout locators without reading benchmark labels."""
from copy import deepcopy
import json
import re

from local_agent import READ_MAX_LINES


HEADING = re.compile(r"^ {0,3}#{1,6}\s+(.+?)\s*#*\s*$")
FENCE = re.compile(r"^ {0,3}(`{3,}|~{3,})(.*)$")
ORDERED = re.compile(r"^ {0,3}[0-9]{1,9}[.)]\s+")
STATUS_FIELD = re.compile(r"^(?:[-*+]\s+)?[*_]*status[*_]*\s*:\s*[*_]*(.+)$", re.I)
POSITIVE = re.compile(r"^(accepted|approved)\b", re.I)
INACTIVE = re.compile(r"^(superseded|withdrawn|deprecated|obsolete|rejected)\b", re.I)
DECISION_SECTIONS = {"decision", "decision outcome", "recommended decision"}


def normalize(text):
    return " ".join(text.split())


def visible(lines):
    fence = None
    for number, line in enumerate(lines, 1):
        if match := FENCE.match(line):
            mark, tail = match.groups()
            if fence is None:
                fence = mark
            elif mark[0] == fence[0] and len(mark) >= len(fence) and not tail.strip():
                fence = None
            continue
        if fence is None and line.strip():
            yield number, line


def document(lines, *, plain_status=False):
    """Find a usable status line and individual Decision sections."""
    heading = ""
    status = []
    blocks = []
    for number, line in visible(lines):
        if match := HEADING.match(line):
            heading = match[1].casefold()
            if heading in DECISION_SECTIONS:
                blocks.append([])
            continue
        value = line.strip()
        if value.startswith(":::") and value.endswith("]") and "[" in value:
            if INACTIVE.fullmatch(value.rsplit("[", 1)[1][:-1].strip()):
                return None, []
        if match := STATUS_FIELD.match(value):
            status.append((number, match[1], True))
        elif heading == "status":
            # A history can contain a later invalidation. Plain explanatory
            # lines after a declaration do not add a second vote.
            if (not status or INACTIVE.match(value.strip("[*_` \t"))
                    or POSITIVE.match(value.strip("[*_` \t"))):
                status.append((number, value, False))
        if heading in DECISION_SECTIONS:
            blocks[-1].append((number, line))
    if not status:
        return None, []
    clean = [(n, value.lstrip("[*_` \"'"), field) for n, value, field in status]
    if any(not POSITIVE.match(value) for _, value, _ in clean):
        return None, []
    if plain_status and any(
        not POSITIVE.fullmatch(value.rstrip("[*_` \"']]"))
        for _, value, _ in clean
    ):
        return None, []
    # Equivalent accepted or approved labels can appear in both front matter
    # and the Status section. Prefer the source's direct metadata field.
    return next((n for n, _, field in clean if field), clean[0][0]), blocks


def excerpt_window(blocks, statement, anchors):
    needles = [normalize(line) for line in statement.splitlines() if line.strip()]
    if not needles:
        return None
    matches = []
    for block in blocks:
        for start, (first, _) in enumerate(block):
            candidate = block[start:start + len(needles)]
            if len(candidate) != len(needles):
                break
            for i, ((_, source), needle) in enumerate(zip(candidate, needles)):
                forms = (normalize(source), normalize(ORDERED.sub("", source, count=1))) if i == 0 else (normalize(source),)
                if not any(needle == form or i == len(needles) - 1 and form.startswith(needle)
                           for form in forms):
                    break
            else:
                matches.append((first, candidate[-1][0]))
    anchored = [item for item in matches if item[0] in anchors]
    matches = anchored or matches
    return matches[0] if len(matches) == 1 else None


def encode_pack(pack):
    """Charge the exact compact JSON response, including its byte count."""
    while True:
        payload = json.dumps(pack, ensure_ascii=False, separators=(",", ":"))
        size = len(payload.encode())
        if size == pack["budget"]["used_bytes"]:
            return payload
        pack["budget"]["used_bytes"] = size


def project(pack, source_lines, cap, *, native_actions=False, document_locators=False):
    """Add ranges to the same findings, keeping their order and statement."""
    if pack["budget"]["used_bytes"] > cap or "source_checks" in pack:
        raise ValueError("unexpected decision pack for the projection")
    if document_locators and not native_actions:
        raise ValueError("document locators require native actions")
    docs = {}
    checks = []
    delivered = []
    fallback = {}
    out = dict(pack)
    out["budget"] = deepcopy(pack["budget"])
    def offer(index, path, status, first, last, *, document_scope=False):
        nonlocal out
        window = {"finding": index, "path": path, "status_line": status,
                  "decision_start": first, "decision_end": last}
        check = window
        if native_actions:
            if last - first + 1 > READ_MAX_LINES:
                # The native tool caps count. Do not promise the whole span.
                return False
            check = {
                "finding": index,
                "verify_status": read_action(path, status, status),
                "verify_decision": read_action(path, first, last),
            }
            if document_scope:
                # This scope locates the source's decision, without supplying
                # corroboration for the retrieved finding's specific statement.
                check["scope"] = "document_decision"
                window["scope"] = check["scope"]
        if not checks:
            # Put the optional references beside the findings they qualify.
            fields = {}
            for name, field in out.items():
                if name == "findings":
                    fields["source_checks"] = checks
                fields[name] = field
            out = fields
        checks.append(check)
        if len(encode_pack(out).encode()) > cap:
            checks.pop()
            return False
        delivered.append(window)
        return True

    for index, finding in enumerate(pack["findings"], 1):
        if (finding.get("kind") != "decision" or finding.get("review_state") != "approved"
                or not finding.get("statement")):
            continue
        refs = finding.get("source_refs", [])
        if not refs or any(not isinstance(ref, dict) for ref in refs):
            continue
        paths = {ref.get("path") for ref in refs}
        if len(paths) != 1:
            continue
        path = paths.pop()
        if not isinstance(path, str) or not path.casefold().endswith(".md"):
            continue
        if path not in docs:
            try:
                lines = source_lines(path)
            except (OSError, ValueError):
                lines = []
            status, blocks = document(lines)
            docs[path] = status, blocks
            if document_locators and status is not None:
                strict_status, _ = document(lines, plain_status=True)
                if strict_status is not None and len(blocks) == 1 and blocks[0]:
                    fallback[path] = (index, strict_status, blocks[0][0][0], blocks[0][-1][0])
        status, blocks = docs[path]
        if status is None:
            continue
        anchor = excerpt_window(blocks, finding["statement"], {ref.get("line") for ref in refs})
        if anchor is not None:
            offer(index, path, status, *anchor)
    exact_paths = {item["path"] for item in delivered}
    for path, (index, status, first, last) in fallback.items():
        if path not in exact_paths:
            offer(index, path, status, first, last, document_scope=True)
    if not checks:
        out.pop("source_checks", None)
    return encode_pack(out), delivered


def read_action(path, first, last):
    return {"tool": "Read", "arguments": {
        "path": path, "start": first, "count": last - first + 1,
    }}
