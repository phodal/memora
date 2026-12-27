"""Score anonymous fixtures without model calls. Export only numeric metrics and arm."""
import argparse
import csv
import json
from pathlib import Path
import re
from statistics import mean, median
import sys

from run import MODEL

PATH = re.compile(r'(?:pkg\d+/)+component_\d+\.py')
VALUE = re.compile(r'\blane_\d+\b')
TASK = 'mcp__memora__code_task'
PREFIX = 'mcp__memora__'


def matches(answer, key):
    return PATH.findall(answer) == key[:-1] and VALUE.findall(answer) == key[-1:]


def inspect(folder, content):
    _, key = json.loads((folder/'key').read_text())
    records = json.loads(content)['evidence']
    paths = set()
    for path in key[:-1]:
        definition = re.search(r"def route_\d+\(\):\n    return [^\n]+", (folder/'repo'/path).read_text())[0]
        if any(item.get('path') == path and definition in item.get('excerpt', '') for item in records):
            paths.add(path)
    return dict(complete=int(len(paths) == len(key)-1), found=len(paths), required=len(key)-1,
                extras=sum(r.get('path') not in key[:-1] for r in records), size=len(content.encode()))


def score(folder, arm, spec):
    stats = json.loads((folder/(arm+'.stats')).read_text())
    events = [json.loads(line) for line in (folder/(arm+'.events')).read_text().splitlines()]
    _, key = json.loads((folder/'key').read_text())
    init = next((e for e in events if e.get('subtype') == 'init'), {})
    result = next((e for e in reversed(events) if e.get('type') == 'result'), {})
    tools = init.get('tools', [])
    configured = init.get('model') == MODEL and ((TASK in tools) == (arm == 'B'))
    calls, ratios, evidence, first = {}, [], [], None
    errors = size = memora_bytes = reads_after_full = 0
    for event in events:
        if event['type'] not in ('assistant', 'user'):
            continue
        msg = event['message']
        usage = msg.get('usage') or {}
        if 'context_usage_ratio' in usage:
            ratios.append(usage['context_usage_ratio'])
        for block in msg.get('content') or []:
            if not isinstance(block, dict):
                continue
            if block['type'] == 'tool_use':
                name = block['name']
                calls[block['id']] = name
                if first and name == 'Read' and any(
                        block['input'].get('file_path', '').endswith(path) for path in key[:-1]
                ):
                    reads_after_full += 1
            if block['type'] != 'tool_result':
                continue
            name = calls[block['tool_use_id']]
            content = block.get('content') or ''
            if isinstance(content, list):
                content = ''.join(item.get('text', '') for item in content)
            n = len(content.encode())
            size += n
            if name.startswith(PREFIX):
                memora_bytes += n
            if block.get('is_error'):
                errors += 1
                continue
            if name == TASK and first is None:
                first = inspect(folder, content)['complete']
            evidence.append(content)
    names = list(calls.values())
    valid = (configured and stats['rc'] == 0 and result.get('subtype') == 'success'
             and not result.get('is_error') and not result.get('permission_denials')
             and all(n in {'Glob', 'Grep', 'Read'} or (arm == 'B' and n.startswith(PREFIX)) for n in names))
    answer = result.get('result') or ''
    correct = matches(answer, key)
    facts = list(dict.fromkeys(PATH.findall(answer))) == key[:-1] and set(VALUE.findall(answer)) == {key[-1]}

    # A file may be opened directly. Require actual definition lines and final value.
    definitions = [re.search(r'def route_\d+\(', (folder/'repo'/p).read_text())[0] for p in key[:-1]]
    grounded = all(any(item in text for text in evidence) for item in definitions + key[-1:])
    usage = result.get('usage') or {}
    return dict(pair=int(folder.name), arm=arm, **spec, **stats, valid=int(valid), correct=int(correct),
                facts=int(facts), grounded=int(grounded), passed=int(valid and correct and grounded),
                turns=result.get('num_turns'), calls=len(names), errors=errors, reads=names.count('Read'),
                mcp=sum(n.startswith(PREFIX) for n in names), tasks=names.count(TASK),
                task_first=int(names[:1] == [TASK]), first_complete=int(bool(first)),
                extra_reads=reads_after_full, tool_bytes=size, mcp_bytes=memora_bytes,
                first_ratio=ratios[0] if ratios else None, ratio=usage.get('context_usage_ratio'),
                input_tokens=usage.get('input_tokens'), output_tokens=usage.get('output_tokens'),
                credits=result.get('total_credits'))


def compare(rows):
    for arm in 'AB':
        group = [r for r in rows if r['arm'] == arm]
        print(arm, len(group), {k:round(sum(r[k] for r in group), 6) for k in
              'valid passed correct facts grounded calls errors reads mcp tasks task_first first_complete extra_reads turns tool_bytes mcp_bytes credits input_tokens output_tokens'.split()
              if all(r[k] is not None for r in group)}, file=sys.stderr)
    for k in 'tool_bytes ratio first_ratio turns credits seconds'.split():
        a, b = [[r[k] for r in rows if r['arm'] == arm] for arm in 'AB']
        if not a or None in a+b:
            continue
        print(k, 'means', round(mean(a), 7), round(mean(b), 7), 'medians', median(a), median(b),
              'B lower', sum(y < x for x, y in zip(a, b)), file=sys.stderr)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path)
    parser.add_argument('--partial', action='store_true')
    args = parser.parse_args()
    specs = json.loads((args.out/'sample.json').read_text())['scenarios']
    rows = []
    for i, spec in enumerate(specs, 1):
        folder = args.out / f'{i:03}'
        if args.partial and not all((folder/(arm+'.stats')).exists() for arm in 'AB'):
            continue
        rows.extend(score(folder, arm, spec) for arm in 'AB')
    if rows:
        writer = csv.DictWriter(sys.stdout, fieldnames=list(rows[0]), delimiter='\t', lineterminator='\n')
        writer.writeheader()
        writer.writerows(rows)
        compare(rows)
