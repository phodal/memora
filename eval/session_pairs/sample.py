"""Local only. Convert rollout events to anonymous integer features, never execute log content."""
import argparse
from collections import Counter, defaultdict
import hashlib
import json
from pathlib import Path
import re
from statistics import median

BROAD = re.compile(r'(^|[;&|"\s])find\s|rg\s+--files|(^|[;&|"\s])ls\b', re.I)
COMMAND = re.compile(r"""\bcmd\s*:\s*(['"\x60])((?:\\.|(?!\1).)*)\1""", re.S)
DISCOVERY = re.compile(r'(?:^|[;&|\n])\s*(?:ls|find|rg\s+--files)(?=\s|[;&|]|$)')
FOLLOWUP = re.compile(r'(?:^|[;&|\n])\s*(?:rg|grep|cat|sed|head|tail|git grep)(?=\s)')
SINGLE = re.compile(r'\s*(?:ls|find|rg\s+--files)(?:\s+[^;&|<>\n$]*)?\s*')
HEADER = re.compile(r'^Script completed\nWall time [\d.]+ seconds\nOutput:\n')


def classify(script):
    cmds = [m[2].replace('\\n', '\n') for m in COMMAND.finditer(script)]
    return (bool(BROAD.search(script)), any(DISCOVERY.search(c) for c in cmds),
            len(cmds) == 1 and bool(SINGLE.fullmatch(cmds[0])),
            any(FOLLOWUP.search(c) for c in cmds), 'exec_command' in script)


def read(path):
    with path.open() as stream:
        meta = json.loads(next(stream))['payload']
        stats = Counter(files=1)
        calls, events = {}, []
        for line in stream:
            if '"token_usage_record"' not in line and '"custom_tool_call' not in line:
                continue
            row = json.loads(line)
            payload = row['payload']
            if row['type'] == 'token_usage_record':
                usage = payload.get('usage', {})
                if isinstance(usage.get('input_tokens'), int):
                    stats['requests'] += 1
                    stats['input'] += usage['input_tokens']
                    stats['cached'] += usage.get('cached_input_tokens') or 0
                continue
            if row['type'] != 'response_item':
                continue
            key = payload.get('call_id')
            if payload.get('type') == 'custom_tool_call' and payload.get('name') == 'exec':
                stats['exec'] += 1
                calls[key] = classify(payload.get('input') or '')
            elif payload.get('type') == 'custom_tool_call_output' and key in calls:
                broad, listing, single, follow, shell = calls.pop(key)
                raw = ''.join(x.get('text', '') for x in payload.get('output', []) if isinstance(x, dict))
                size = len(raw.encode())
                stats['exec_bytes'] += size
                for tag, match in [('broad', broad), ('listing', listing), ('single', single),
                                   ('shell_wrapper', shell)]:
                    if match:
                        stats[tag] += 1
                        stats[tag+'_bytes'] += size
                body = HEADER.sub('', raw).strip()
                if not shell or not body:
                    continue
                fingerprint = hashlib.sha256(body.encode()).digest()
                depth = max((min(6, s.count('/')) for s in body.splitlines()[:60] if ' ' not in s), default=0)
                events.append((listing, follow, len(body.encode()), fingerprint, depth, body.count('\n')+1))
        return meta['session_id'], meta['thread_source'], stats, events


def summarize(rows):
    totals = sum(rows, Counter())
    for key in ('listing', 'single', 'broad', 'shell_wrapper', 'repeat_listing'):
        if key == 'repeat_listing' and key not in totals:
            continue
        values = sorted(r[key+'_bytes'] for r in rows)
        totals[key+'_sessions'] = sum(v > 0 for v in values)
        totals[key+'_median'] = median(values)
        totals[key+'_top10'] = sum(values[-10:])
    return dict(totals)


def scenario(events):
    # The largest directory discovery and up to three following shell results.
    start = max((i for i, e in enumerate(events) if e[0]), key=lambda i: events[i][2])
    listing, follow, size, _, depth, lines = events[start]
    hops = int(follow) + sum(e[1] for e in events[start+1:start+4])
    return dict(hops=min(3, 1+hops), depth=max(1, min(4, depth)),
                files=min(80, max(12, lines)), scale=min(4, 1+size//4096))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--root', type=Path, default=Path.home()/'.codex/sessions')
    parser.add_argument('--through', default='2026-12-25')
    parser.add_argument('--count', type=int, default=100)
    args = parser.parse_args()
    paths = sorted(p for p in args.root.rglob('rollout-*.jsonl') if p.name[8:18] <= args.through)
    groups, events, last = defaultdict(Counter), defaultdict(list), {}
    original, ids, roles = [], set(), Counter()
    for path in paths:
        sid, role, stats, outputs = read(path)
        if path in paths[-args.count:]:
            original.append(stats)
            ids.add(sid)
            roles[role] += 1
        if role == 'user':
            groups[sid].update(stats)
            events[sid].extend(outputs)
            last[sid] = path.name[8:27]
    sessions = sorted(groups, key=last.get, reverse=True)
    for sid in sessions:
        seen = set()
        for listing, _, size, fingerprint, _, _ in events[sid]:
            if listing and fingerprint in seen:
                groups[sid].update(repeat_listing=1, repeat_listing_bytes=size)
            if listing:
                seen.add(fingerprint)
    eligible = [sid for sid in sessions if groups[sid]['requests'] and any(e[0] for e in events[sid])]
    if len(eligible) < args.count:
        raise ValueError(f'Only {len(eligible)} qualifying sessions')
    chosen = eligible[:args.count]
    print(json.dumps(dict(original=summarize(original), distinct_ids=len(ids), roles=roles,
                          recent_users=summarize([groups[sid] for sid in sessions[:args.count]]),
                          users=len(groups), eligible=len(eligible), selected=summarize([groups[sid] for sid in chosen]),
                          newest=last[chosen[0]], oldest=last[chosen[-1]],
                          scenarios=[scenario(events[sid]) for sid in chosen]), indent=2))


if __name__ == '__main__':
    main()
