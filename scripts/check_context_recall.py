"""Replay the pinned Pero questions against an isolated, freshly indexed MCP server."""

import argparse
from contextlib import contextmanager
import csv
from functools import lru_cache
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

import tiktoken


TREE = '04d0e527e81ff14d95f33ab86a3f6d4d9285acd2'
CASES = '0cdd48e2b49105135f04f175bb688239b22ecd183153240210ae399fefeadc67'
AUGGIE = '838f64d278002cf49c6d7d6b9e05d2dcab6dd135fd0bef4026385b918a1d246a'

PILOT_CASES = 'cb62c84c4b47a1a0cdb093a08a561127b51c946ddcad6eab21b178514b93474d'
PILOT_AUGGIE = 'e12d90c85b861ed4db8107ad67a845e42aa10e9dbc08b1d19d0a42fdc35f4e4b'


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def load(path, digest=None):
    if digest:
        require(hashlib.sha256(path.read_bytes()).hexdigest() == digest, f'Wrong fixture: {path}')
    with path.open(encoding='utf-8', newline='') as stream:
        rows = list(csv.DictReader(stream, delimiter='\t'))
    require([r['id'] for r in rows] == list(map(str, range(1, 49))), f'Bad case IDs: {path}')
    return rows


def rank(paths, target):
    unique = list(dict.fromkeys(paths))
    return unique.index(target) + 1 if target in unique else 0


def with_location_request(question):
    return question + (' 请指出对应的代码位置。' if re.search(r'[\u3400-\u9fff]', question)
                       else ' Please show the relevant code location.')


def quantity_queries(question, row):
    original = row['original']
    require(question.count(original) == 1, f'Expected one {original!r} in the pinned question')
    forms = [original, *row['equivalents'].split('|')]
    controls = [] if row['controls'] == '-' else row['controls'].split('|')
    require(len(set(forms + controls)) == len(forms + controls), 'Duplicate quantity variant')
    for label, base in [('base', question), ('suffix', with_location_request(question))]:
        for form in forms + controls:
            yield label, form, base.replace(original, form, 1), form in controls


def check_quantities(server, project, encoder, suite, cases):
    """Keep different spellings paired with the same source lines. Controls are descriptive."""
    with Path(__file__).with_name('context_quantities.tsv').open(encoding='utf-8', newline='') as stream:
        rows = [r for r in csv.DictReader(stream, delimiter='\t') if r['suite'] == suite]
    positives = controls = control_hits = 0
    for row in rows:
        n = int(row['ordinal'])
        case = cases[n - 1]
        anchors = set(map(int, row['key_lines'].split(',')))
        for label, form, q, control in quantity_queries(case['query'], row):
            key = (suite, n, label, form)
            pos, lines, *_ = measure(server, project, encoder, q, case['path'], anchors, key)
            if control:
                # The surrounding words can still point to this file without a numeric match.
                controls += 1
                control_hits += bool(lines)
            else:
                positives += 1
                require(pos == 1 and lines == anchors, f'{key} rank={pos}, lines={lines}, expected={anchors}')
    require((positives, controls) == {'fixed': (18, 0), 'pero': (10, 2)}[suite],
            f'Incomplete quantity fixtures for {suite}')
    print(f'{suite} quantity variants: {positives} first with all lines, '
          f'{control_hits} line hits in {controls} non-equivalent controls')


def send(server, method, **params):
    msg = dict(jsonrpc='2.0', method=method, params=params)
    if not method.startswith('notifications/'):
        msg['id'] = 1
    print(json.dumps(msg), file=server.stdin, flush=True)
    while 'id' in msg:
        reply = json.loads(server.stdout.readline())
        if 'id' in reply:
            require(reply['id'] == 1 and 'result' in reply, f'MCP failed: {method}')
            return reply['result']


def call(server, tool, **args):
    result = send(server, 'tools/call', name=tool, arguments=args)
    require(not result.get('isError'), f'{tool} failed')
    text = result['content'][0]['text']
    data = json.loads(text)
    require(not any(data[k] for k in ('literal_only', 'semantic', 'offline', 'stale')),
            f'{tool} did not use the current lexical index')
    return text, data


@contextmanager
def mcp_server(base, env):
    with subprocess.Popen([*base, 'mcp', '--code-only'], env=env, text=True,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        try:
            send(proc, 'initialize', protocolVersion='2025-06-18', capabilities={},
                 clientInfo={'name': 'context-recall', 'version': '1'})
            send(proc, 'notifications/initialized')
            yield proc
        finally:
            proc.stdin.close()
            require(proc.wait(timeout=10) == 0, 'MCP exited with an error')


def context_server(binary, project, temp, env):
    base = [binary, '--project', project, '--home', temp / 'home', '--db', temp / 'db']
    subprocess.run([*base, 'code-index'], env=env, check=True, stdout=subprocess.DEVNULL, timeout=360)
    return mcp_server(base, env)


@lru_cache(maxsize=64)
def source_lines(project, path):
    file = (project / path).resolve()
    require(file.is_relative_to(project), 'Excerpt path escapes the fixture')
    # Match Rust str::lines(). Unicode separators inside string literals
    # (e.g. U+0085) and standalone carriage returns are source characters.
    text = file.read_bytes().decode('utf-8').replace('\r\n', '\n')
    return text.removesuffix('\n').split('\n') if text else []


def check_excerpt(project, item, n):
    source = source_lines(project, item['path'])
    start, end = item['start'], item['end']
    lines = item['snippet'].replace('\r\n', '\n').split('\n')
    if lines[-1] == '' and len(lines) == end - start + 2:
        lines.pop()
    require(1 <= start <= end <= len(source) and len(lines) == end - start + 1,
            f'Case {n} returned invalid source coordinates')
    for i, line in enumerate(lines, start):
        require(line == source[i-1] or line == '[redacted]',
                f"Case {n} returned mismatched source at {item['path']}:{i}")
    return lines


def measure(server, project, encoder, query, path, anchors, n):
    """Apply the same file, coordinate and budget checks across phrasings."""
    text, ctx = call(server, 'code.context', query=query)
    tokens = len(encoder.encode_ordinary(text))
    require(tokens <= 4096, f'Case {n} exceeds 4096 tokens ({tokens})')
    excerpts = ctx['targets'] + ctx['related_definitions'] + ctx['relevant_tests']
    size = sum(len(e['snippet'].encode()) for e in excerpts)
    require(size <= 8192, f'Case {n} exceeds 8192 bytes')
    files = list(dict.fromkeys(e['path'] for e in ctx['targets']))
    require(len(files) <= 4, f'Case {n} exceeds retrieval depth')
    covered = set()
    for item in ctx['relevant_tests']:
        check_excerpt(project, item, n)
    for item in ctx['targets'] + ctx['related_definitions']:
        lines = check_excerpt(project, item, n)
        if item['path'] != path:
            continue
        start, end = item['start'], item['end']
        for i in anchors:
            if start <= i <= end and lines[i-start] != '[redacted]':
                covered.add(i)
    return rank(files, path), covered, tokens, size, hashlib.sha256(text.encode()).hexdigest()


def evaluate(server, project, encoder, case, gold, reference):
    q, path, n = case['query'], case['path'], case['id']
    # The pilot has no line annotations. It uses the same MCP response,
    # coordinate checks and byte/token budgets, with file-only scoring.
    search_hits = []
    if gold is not None:
        _, search = call(server, 'code.search', query=q, limit=48)
        search_hits = search['hits']
        require(len(search_hits) <= 48, f'Case {n} exceeds search depth')
    anchors = set(map(int, gold['key_lines'].split(','))) if gold is not None else set()
    page, covered, tokens, _, _ = measure(server, project, encoder, q, path, anchors, n)
    pool = rank((h['path'] for h in search_hits), path)
    auggie = rank(json.loads(reference['paths']), path)
    require(auggie == int(reference['file_rank']), f'Case {n} has inconsistent reference rank')
    source = source_lines(project, path)
    if gold is None:
        require(1 <= int(case['line']) <= int(case['end']) <= len(source), f'Bad pilot span {n}')
        print(n, case['lang'], page, auggie, tokens, sep='\t', flush=True)
        return page, auggie
    require(all(int(case['line']) <= i <= int(case['end']) <= len(source) and source[i-1].strip()
                for i in anchors), f'Case {n} has invalid source anchors')
    prior = set() if gold['baseline_lines'] == '-' else set(map(int, gold['baseline_lines'].split(',')))
    require(prior <= anchors and 0 <= int(gold['baseline_rank']) <= 4, f'Case {n} has bad baseline')
    lost = bool(int(gold['baseline_rank']) and not page) or not prior <= covered
    print(n, case['lang'], pool, page, auggie, tokens, ','.join(map(str, sorted(covered))) or '-',
          'REGRESSION' if lost else 'ok', sep='\t', flush=True)
    return bool(pool), page, len(covered), auggie, lost


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('pero', type=Path, help='clean checkout of phodal/pero at bab5d833')
    parser.add_argument('benchmarks', type=Path, help='memora-benchmarks at 7c41f9c8')
    args = parser.parse_args()
    project = args.pero.resolve()
    git = ['git', '-C', str(project)]
    require(subprocess.check_output([*git, 'write-tree'], text=True).strip() == TREE, 'Wrong Pero tree')
    subprocess.run([*git, 'diff', '--quiet'], check=True)
    suite = args.benchmarks / 'eval/indexing/blind'
    cases = load(suite / 'cases.tsv', CASES)
    reference = load(suite / 'auggie.tsv', AUGGIE)
    pilot = load(suite / 'pilot/cases.tsv', PILOT_CASES)
    pilot_reference = load(suite / 'pilot/auggie.tsv', PILOT_AUGGIE)
    require({c['path'] for c in cases}.isdisjoint(c['path'] for c in pilot),
            'Pilot paths overlap the fixed suite')
    gold = load(Path(__file__).with_name('context_recall.tsv'))
    require(sum(len(set(r['key_lines'].split(','))) for r in gold) == 92, 'Incomplete line annotations')
    require(sum(int(r['baseline_rank']) > 0 for r in gold) == 30 and
            sum(len(r['baseline_lines'].split(',')) for r in gold if r['baseline_lines'] != '-') == 41,
            'Incomplete #295 baseline')
    encoder = tiktoken.get_encoding('cl100k_base')
    env = {k: v for k, v in os.environ.items() if not k.startswith('MEMORA_')}
    with tempfile.TemporaryDirectory() as temp, context_server(args.binary.resolve(), project, Path(temp), env) as server:
        print('id\tlang\tpool_rank\tfile_rank\tauggie_rank\ttokens\tlines\tstatus')
        results = [evaluate(server, project, encoder, *row)
                   for row in zip(cases, gold, reference, strict=True)]
        print('pilot_id\tlang\tfile_rank\tauggie_rank\ttokens')
        pilot_results = [evaluate(server, project, encoder, case, None, ref)
                         for case, ref in zip(pilot, pilot_reference, strict=True)]
        check_quantities(server, project, encoder, 'fixed', cases)
    failures = []
    for lang, floors in [('zh', (22, 22, 44)), ('en', (21, 19, 38))]:
        rows = [r for c, r in zip(cases, results) if c['lang'] == lang]
        pool, files, lines, auggie, lost = map(sum, zip(*[
            (pool, bool(page), lines, 0 < ref <= 4, lost) for pool, page, lines, ref, lost in rows
        ]))
        print(f'{lang}: candidates={pool}, files={files}, lines={lines}, Auggie@4={auggie}, regressions={lost}')
        if lost or any(x < floor for x, floor in zip((pool, files, lines), floors)):
            failures.append(lang)
    for label, group, scores in [('fixed', cases, [(r[1], r[3]) for r in results]),
                                 ('pilot', pilot, pilot_results)]:
        for lang in ['zh', 'en', 'all']:
            subset = [r for c, r in zip(group, scores, strict=True) if lang in ('all', c['lang'])]
            for k in (1, 4):
                files, reference_files = [sum(0 < r <= k for r in ranks) for ranks in zip(*subset)]
                print(f'{label} {lang} file@{k}: Memora={files}/{len(subset)}, '
                      f'stored Auggie={reference_files}/{len(subset)}')
                if lang == 'all' and files <= reference_files:
                    failures.append(f'{label} file@{k}')
    require(not failures, f'Context recall gate failed: {failures}')


if __name__ == '__main__':
    main()
