"""Offline byte accounting for the toy Python chains. No model calls or code execution."""
import argparse
import csv
import json
from pathlib import Path
import re
import sys

from score import TASK


def first_success(folder):
    calls = {}
    for line in (folder / 'B.events').read_text().splitlines():
        event = json.loads(line)
        for block in event.get('message', {}).get('content', []):
            if not isinstance(block, dict):
                continue
            if block.get('name') == TASK:
                calls[block['id']] = block['input']['query']
            if block.get('tool_use_id') in calls and not block.get('is_error'):
                return calls[block['tool_use_id']], block['content']
    return None


def chain(query, records):
    # Only the fixture grammar: one explicit name and direct, zero-argument calls.
    # Do not consult the answer key or repository when selecting records.
    names = re.findall(r'\broute_\d+\b', query)
    if len(names) != 1:
        return []
    name = names[0]
    selected, seen = [], set()
    while name not in seen:
        seen.add(name)
        pattern = re.compile(r'^def ' + re.escape(name) + r"\(\):\n    return ([^\n]+)$", re.M)
        hits = [(r, m) for r in records for m in pattern.finditer(r.get('excerpt', ''))]
        if len(hits) != 1:
            break
        r, match = hits[0]
        line = r['start'] + r['excerpt'][:match.start()].count('\n')
        selected.append((r['path'], line, name, match[0]))
        if re.fullmatch(r"'[^']*'", match[1]):
            return selected
        call = re.fullmatch(r'(\w+)\(\)', match[1])
        if not call:
            break
        name = call[1]
    return []


def size(rows):
    return len(json.dumps(dict(untrusted=True, chain=rows), separators=(',', ':')).encode())


def project(folder, a, b):
    result = first_success(folder)
    if result is None:
        return None
    query, content = result
    payload = json.loads(content)
    selected = chain(query, payload['evidence'])
    # Check the chosen chain after the projection. Only locations are retained in nav.
    _, key = json.loads((folder / 'key').read_text())
    exact = ([row[0] for row in selected] == key[:-1] and
             selected[-1][-1].endswith(repr(key[-1])))
    full = [dict(path=p, line=n, excerpt=text) for p, n, _, text in selected]
    nav = [dict(path=p, line=n, symbol=name) for p, n, name, _ in selected]
    before = len(content.encode())
    # Byte ablation only. Keep the original envelope and full records for matched files.
    paths = {row[0] for row in selected}
    if paths:
        payload['evidence'] = [r for r in payload['evidence'] if r.get('path') in paths]
    kept = len(json.dumps(payload, separators=(',', ':')).encode())
    return dict(pair=int(a['pair']), exact=int(exact), baseline=int(a['tool_bytes']),
                other=int(b['tool_bytes'])-before, original=before, kept=kept,
                excerpt=size(full) if selected else before, nav=size(nav) if selected else before)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path)
    args = parser.parse_args()
    with Path(__file__).with_name('runs.tsv').open() as stream:
        rows = list(csv.DictReader(stream, delimiter='\t'))
    results = []
    for a, b in zip(rows[::2], rows[1::2], strict=True):
        assert a['pair'] == b['pair'] and a['arm'] == 'A' and b['arm'] == 'B'
        row = project(args.out / a['pair'].zfill(3), a, b)
        if row:
            results.append(row)
    writer = csv.DictWriter(sys.stdout, fieldnames=list(results[0]), delimiter='\t', lineterminator='\n')
    writer.writeheader()
    writer.writerows(results)
    print({k: sum(row[k] for row in results) for k in results[0] if k != 'pair'}, file=sys.stderr)
