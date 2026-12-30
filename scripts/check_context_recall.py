"""Replay the pinned Pero questions against an isolated, freshly indexed MCP server."""

import argparse
import csv
from functools import lru_cache
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile

import tiktoken


TREE = '04d0e527e81ff14d95f33ab86a3f6d4d9285acd2'
CASES = '0cdd48e2b49105135f04f175bb688239b22ecd183153240210ae399fefeadc67'
AUGGIE = '838f64d278002cf49c6d7d6b9e05d2dcab6dd135fd0bef4026385b918a1d246a'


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


@lru_cache(maxsize=64)
def source_lines(project, path):
    file = (project / path).resolve()
    require(file.is_relative_to(project), 'Excerpt path escapes the fixture')
    return file.read_text(encoding='utf-8').splitlines()


def check_excerpt(project, item, n):
    source = source_lines(project, item['path'])
    start, end = item['start'], item['end']
    lines = item['snippet'].split('\n')
    if lines[-1] == '' and len(lines) == end - start + 2:
        lines.pop()
    require(1 <= start <= end <= len(source) and len(lines) == end - start + 1,
            f'Case {n} returned invalid source coordinates')
    for i, line in enumerate(lines, start):
        require(line == source[i-1] or line == '[redacted]',
                f"Case {n} returned mismatched source at {item['path']}:{i}")
    return lines


def evaluate(server, project, encoder, case, gold, reference):
    q, path, n = case['query'], case['path'], case['id']
    _, search = call(server, 'code.search', query=q, limit=48)
    text, ctx = call(server, 'code.context', query=q)
    tokens = len(encoder.encode_ordinary(text))
    require(tokens <= 4096, f'Case {n} exceeds 4096 tokens ({tokens})')
    excerpts = ctx['targets'] + ctx['related_definitions'] + ctx['relevant_tests']
    require(sum(len(e['snippet'].encode()) for e in excerpts) <= 8192, f'Case {n} exceeds 8192 bytes')
    files = list(dict.fromkeys(e['path'] for e in ctx['targets']))
    require(len(files) <= 4 and len(search['hits']) <= 48, f'Case {n} exceeds retrieval depth')
    pool = rank((h['path'] for h in search['hits']), path)
    page = rank(files, path)
    auggie = rank(json.loads(reference['paths']), path)
    require(auggie == int(reference['file_rank']), f'Case {n} has inconsistent reference rank')
    source = source_lines(project, path)
    anchors = set(map(int, gold['key_lines'].split(',')))
    require(all(int(case['line']) <= i <= int(case['end']) <= len(source) and source[i-1].strip()
                for i in anchors), f'Case {n} has invalid source anchors')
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
    prior = set() if gold['baseline_lines'] == '-' else set(map(int, gold['baseline_lines'].split(',')))
    require(prior <= anchors and 0 <= int(gold['baseline_rank']) <= 4, f'Case {n} has bad baseline')
    lost = bool(int(gold['baseline_rank']) and not page) or not prior <= covered
    print(n, case['lang'], pool, page, auggie, tokens, ','.join(map(str, sorted(covered))) or '-',
          'REGRESSION' if lost else 'ok', sep='\t', flush=True)
    return bool(pool), bool(page), len(covered), 1 <= auggie <= 4, lost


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
    gold = load(Path(__file__).with_name('context_recall.tsv'))
    require(sum(len(set(r['key_lines'].split(','))) for r in gold) == 92, 'Incomplete line annotations')
    require(sum(int(r['baseline_rank']) > 0 for r in gold) == 30 and
            sum(len(r['baseline_lines'].split(',')) for r in gold if r['baseline_lines'] != '-') == 41,
            'Incomplete #295 baseline')
    encoder = tiktoken.get_encoding('cl100k_base')
    env = {k: v for k, v in os.environ.items() if not k.startswith('MEMORA_')}
    with tempfile.TemporaryDirectory() as temp:
        base = [args.binary.resolve(), '--home', Path(temp)/'home', '--db', Path(temp)/'db', '--project', project]
        subprocess.run([*base, 'code-index'], env=env, stdout=subprocess.DEVNULL, check=True, timeout=360)
        with subprocess.Popen([*base, 'mcp', '--code-only'], env=env, text=True,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as server:
            try:
                send(server, 'initialize', protocolVersion='2025-06-18', capabilities={},
                     clientInfo={'name': 'context-recall', 'version': '1'})
                send(server, 'notifications/initialized')
                print('id\tlang\tpool_rank\tfile_rank\tauggie_rank\ttokens\tlines\tstatus')
                results = [evaluate(server, project, encoder, *row)
                           for row in zip(cases, gold, reference, strict=True)]
            finally:
                server.stdin.close()
                if server.wait(timeout=10) != 0:
                    raise SystemExit('MCP server failed')
    failures = []
    for lang, floors in [('zh', (22, 18, 27)), ('en', (21, 18, 36))]:
        rows = [r for c, r in zip(cases, results) if c['lang'] == lang]
        pool, files, lines, auggie, lost = map(sum, zip(*rows))
        print(f'{lang}: candidates={pool}, files={files}, lines={lines}, Auggie@4={auggie}, regressions={lost}')
        if lost or any(x < floor for x, floor in zip((pool, files, lines), floors)):
            failures.append(lang)
    require(not failures, f'Context recall gate failed: {failures}')


if __name__ == '__main__':
    main()
