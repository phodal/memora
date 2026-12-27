"""Evaluation-only citation projection for a fixed set of current findings."""
from collections import Counter
from copy import deepcopy
import math
import re
import unicodedata

from adr_verification_windows import DECISION_SECTIONS, HEADING, encode_pack, visible


DECISION_HEADINGS = DECISION_SECTIONS | {"决定", "決定", "决策", "決策", "裁决", "裁決"}
NON_DECISION_HEADINGS = {"consequences", "confirmation", "alternatives", "considered options",
                         "后果", "後果", "备选方案", "備選方案"}
STATUS_HEADINGS = {"status", "状态", "狀態"}
STATUS_FIELD = re.compile(r"^(?:[-*+]\s+)?[*_]*(status|状态|狀態)[*_]*\s*[:：]\s*[*_]*(.*)$", re.I)
CURRENT = re.compile(r"^(?:accepted|approved)(?=$|[\s（(])", re.I)
INACTIVE = re.compile(r"^(?:partially superseded|superseded|withdrawn|deprecated|obsolete|rejected|deferred|draft|proposed)\b", re.I)
SCOPE_NOTE = re.compile(r"\b(?:partially|partly|in part)\b", re.I)
HAN = re.compile(r"[\u3400-\u9fff]+")


def terms(text):
    """Use words and overlapping Han bigrams, with no task vocabulary."""
    text = unicodedata.normalize("NFKC", text).casefold()
    out = set(re.findall(r"[^\W\d_]+", HAN.sub(" ", text)))
    out = {word for word in out if len(word) > 1}
    for match in HAN.finditer(text):
        run = match[0]
        out.update(run[i:i + 2] for i in range(len(run) - 1))
    return out


def status_value(value):
    return value.strip().lstrip("[*_\x60 \"'").rstrip("]*_\x60 \"'")


def document(lines):
    """Find explicit current metadata and lines in the scoped decision body."""
    statuses = []
    if lines and lines[0].strip() == "---":
        end = next((i for i in range(1, len(lines)) if lines[i] == "---"), None)
        if end is None:
            return None, []
        for i in range(1, end):
            key, sep, value = lines[i].partition(":")
            if not sep or key[:1].isspace():
                continue
            key = key.strip("\"' ").casefold().replace("_", "-")
            value = re.split(r"\s+#", value, maxsplit=1)[0].strip()
            if key in STATUS_HEADINGS | {"decision-status"}:
                statuses.append((i + 1, value))
            if key in {"superseded-by", "partially-superseded-by"}:
                if not value or value.casefold() not in {"null", "~", "[]"}:
                    # An empty key can introduce a block sequence. The
                    # diagnostic requires unambiguous document-level status.
                    return None, []
        offset = end + 1
    else:
        offset = 0
    section = None
    depth = None
    ignored_depth = None
    comment = False
    status_value_seen = False
    body = []
    for number, raw in visible(lines[offset:]):
        number += offset
        value = raw.strip()
        if comment or value.startswith("<!--"):
            comment = "-->" not in value
            continue
        if match := HEADING.fullmatch(raw):
            level = len(value.split(maxsplit=1)[0])
            section = match[1].casefold()
            status_value_seen = False
            if depth is not None and level <= depth:
                depth = None
            if ignored_depth is not None and level <= ignored_depth:
                ignored_depth = None
            if section in DECISION_HEADINGS:
                depth = level
            elif depth is not None and section in NON_DECISION_HEADINGS:
                ignored_depth = level
            continue
        if value.startswith(":::") and value.endswith("]") and "[" in value:
            if INACTIVE.fullmatch(value.rsplit("[", 1)[1][:-1].strip()):
                return None, []
        if re.match(r"^>\s*[*_\[]*(?:partly |partially )?superseded (?:in part )?by\b", value, re.I):
            # Treat a standalone incoming replacement notice as a qualifier.
            # This projection cannot decide which previous clauses survived.
            return None, []
        if field := STATUS_FIELD.fullmatch(value):
            statuses.append((number, field[2]))
            status_value_seen = True
            continue
        if section in STATUS_HEADINGS:
            if not status_value_seen or INACTIVE.match(status_value(value)):
                statuses.append((number, value))
                status_value_seen = True
            continue
        if depth is not None and ignored_depth is None and not value.startswith((">", "|", ":::")):
            body.append((number, raw))
    if not statuses or any(not CURRENT.match(status_value(value)) or SCOPE_NOTE.search(value)
                           for _, value in statuses):
        return None, []
    return statuses[0][0], body


def strongest_line(body, query_terms):
    if not body or not query_terms:
        return None
    lines = [(number, source, terms(source)) for number, source in body]
    counts = Counter(term for _, _, words in lines for term in words & query_terms)
    # A term found on every eligible line cannot disambiguate lines. A
    # one-line decision still needs an explicit query term match.
    n = len(lines)
    weights = {term: math.log(n / count) if n > 1 else 1 for term, count in counts.items()}
    ranked = []
    for number, source, words in lines:
        overlap = words & query_terms
        if not overlap:
            continue
        score = math.fsum(weights[term] for term in sorted(overlap))
        if score > 0:
            ranked.append((score, number, source))
    ranked.sort(key=lambda hit: -hit[0])
    if not ranked or (len(ranked) > 1 and math.isclose(ranked[0][0], ranked[1][0])):
        return None
    _, number, source = ranked[0]
    return number, source


def project(pack, query, source_lines, outer_cap):
    """Append exact evidence for selected findings without changing those findings."""
    if "source_checks" in pack or pack["budget"]["used_bytes"] > outer_cap:
        raise ValueError("unexpected pack for the citation projection")
    out = dict(pack)
    out["budget"] = deepcopy(pack["budget"])
    out["budget"]["limit_bytes"] = outer_cap
    checks = []
    visited = set()
    query_terms = terms(query)
    for index, finding in enumerate(pack["findings"], 1):
        if finding.get("kind") != "decision" or finding.get("review_state") != "approved":
            continue
        refs = finding.get("source_refs") or []
        if not refs or any(not isinstance(ref, dict) for ref in refs):
            continue
        paths = {ref.get("path") for ref in refs}
        if len(paths) != 1:
            continue
        path = paths.pop()
        if not isinstance(path, str) or not path.casefold().endswith(".md") or path in visited:
            continue
        visited.add(path)
        try:
            status, body = document(source_lines(path))
        except (OSError, ValueError):
            continue
        if status is None or (line := strongest_line(body, query_terms)) is None:
            continue
        number, exact = line
        # Report document-level evidence. A line ranked in the document's
        # decision need not be support for the individual finding summary.
        check = {"finding": index, "path": path, "status_line": status,
                 "decision_line": number, "exact_line": exact}
        checks.append(check)
        out["source_checks"] = checks
        if len(encode_pack(out).encode()) > outer_cap:
            checks.pop()
    if not checks:
        out.pop("source_checks", None)
    return encode_pack(out), checks


def control(pack, outer_cap):
    """Advertise the same reply cap while holding retrieval to the shared inner cap."""
    out = dict(pack)
    out["budget"] = deepcopy(pack["budget"])
    out["budget"]["limit_bytes"] = outer_cap
    return encode_pack(out)
