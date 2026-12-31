"""Replay the source-only repository suites and 4K task evidence against archived Auggie results."""

import argparse
import csv
import importlib.util
import os
import shutil
from pathlib import Path
import subprocess
import sys
import tempfile

from check_context_recall import call, check_excerpt, rank, require, send
import tiktoken


REVISION = '7c41f9c8bd92588db771e0a085177e04fdefcba9'


def read(path):
    with path.open(encoding='utf-8', newline='') as stream:
        return list(csv.DictReader(stream, delimiter='\t'))


def module(path):
    spec = importlib.util.spec_from_file_location(path.stem, path)
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


def fixtures(benchmarks, root):
    """Keep the published scorer and its input tables at the same revision."""
    suite = root / 'eval'
    for path in ('cost/bench.py', 'compare.py', 'memora.tsv', 'holdout.tsv', 'blind/cases.tsv',
                 'blind/auggie.tsv', 'rerank/cases.tsv', 'rerank/auggie.tsv', 'rerank/specific.tsv',
                 'rerank/specific-auggie.tsv', 'cost/auggie.tsv', 'cost/entrix.tsv', 'cost/pero.tsv',
                 'evidence/budget/task/check.py', 'evidence/budget/cases.tsv', 'evidence/budget/retrieval.tsv',
                 'indexing/blind/cases.tsv', 'indexing/blind/pilot/cases.tsv'):
        dest = suite / path
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(subprocess.check_output(['git', '-C', benchmarks, 'show', f'{REVISION}:eval/{path}']))
    return suite


def compare_files(binary, bench, name, source, env):
    # Use exactly the same archive rules as the original source-only runs.
    cases = bench.questions(name)
    suite = bench.HERE.parent
    stems = ['blind/auggie', 'rerank/auggie', 'rerank/specific-auggie'] if name == 'memora' else ['cost/auggie']
    reference = [r for stem in stems for r in read(suite / (stem + '.tsv'))
                 if r['provider'] == 'auggie' and (name == 'memora' or r['group'] == name)]
    encoder = tiktoken.get_encoding('cl100k_base')
    scores = []
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp).resolve()
        project = root / 'source'
        bench.archive(source, project, name)
        base = [binary, '--db', root / 'db', '--home', root / 'home', '--project', project]
        subprocess.run([*base, 'code-index'], env=env, check=True, stdout=subprocess.DEVNULL, timeout=360)
        with subprocess.Popen([*base, 'mcp', '--code-only'], env=env, text=True,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as server:
            try:
                send(server, 'initialize', protocolVersion='2025-06-18', capabilities={},
                     clientInfo={'name': 'context-comparison', 'version': '1'})
                send(server, 'notifications/initialized')
                indices = {}
                for case, ref in zip(cases, reference, strict=True):
                    group = 'blind' if case['group'] == 'dev' else case['group']
                    indices[group] = indices.get(group, 0) + 1
                    key = f'{group}/{indices[group]}'
                    require((ref['group'], int(ref['id'])) == (group, indices[group]), f'Wrong reference {key}')
                    target = case['path']
                    stored = rank(ref['files5'].split(','), target)
                    require(stored == int(ref['file_rank5']), f'Inconsistent rank {key}')
                    text, ctx = call(server, 'code.context', query=case['query'])
                    paths = list(dict.fromkeys(item['path'] for item in ctx['targets']))
                    items = ctx['targets'] + ctx['related_definitions'] + ctx['relevant_tests']
                    tokens = len(encoder.encode_ordinary(text))
                    require(len(paths) <= 4 and tokens <= 4096 and
                            sum(len(x['snippet'].encode()) for x in items) <= 8192, f'Over budget {key}')
                    for item in items:
                        check_excerpt(project, item, key)
                    scores.append((rank(paths, target), stored))
                    print(name, key, *scores[-1], tokens, sep='\t', flush=True)
            finally:
                server.stdin.close()
                require(server.wait(timeout=10) == 0, 'MCP exited with an error')
    for k in (1, 4):
        ours, theirs = [sum(0 < r <= k for r in column) for column in zip(*scores)]
        print(f'{name} file@{k}: Memora={ours}/{len(scores)}, stored Auggie={theirs}/{len(scores)}', flush=True)
        if k == 4:
            passed = ours > theirs
    return passed


def context_lines(binary, project, cases, env):
    """Score the default code-only response on the same coordinates as code.task."""
    encoder = tiktoken.get_encoding('cl100k_base')
    rows = []
    with tempfile.TemporaryDirectory() as temp:
        base = [binary, '--db', Path(temp) / 'db', '--home', Path(temp) / 'home', '--project', project]
        subprocess.run([*base, 'code-index'], env=env, check=True, stdout=subprocess.DEVNULL, timeout=360)
        with subprocess.Popen([*base, 'mcp', '--code-only'], env=env, text=True,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as server:
            try:
                send(server, 'initialize', protocolVersion='2025-06-18', capabilities={},
                     clientInfo={'name': 'context-lines', 'version': '1'})
                send(server, 'notifications/initialized')
                for case in cases:
                    for lang in ('en', 'zh'):
                        key = 'rust' + case['id'] + lang
                        text, ctx = call(server, 'code.context', query=case[lang])
                        items = ctx['targets'] + ctx['related_definitions'] + ctx['relevant_tests']
                        require(len({e['path'] for e in ctx['targets']}) <= 4 and
                                len(encoder.encode_ordinary(text)) <= 4096 and
                                sum(len(e['snippet'].encode()) for e in items) <= 8192, f'Over budget {key}')
                        seen = set()
                        for item in items:
                            lines = check_excerpt(project, item, key)
                            for n, line in enumerate(lines, item['start']):
                                if line != '[redacted]':
                                    seen.add(f"{item['path']}:{n}")
                        hits = ''.join('1' if ref in seen else '0' for ref in case['refs'].split())
                        rows.append(dict(key=key, hits=hits))
            finally:
                server.stdin.close()
                require(server.wait(timeout=10) == 0, 'MCP exited with an error')
    return rows


def compare_lines(binary, check, project, env):
    cases = [r for r in read(check.HERE.parent / 'cases.tsv') if r['refs']]
    rows = check.capture(project.resolve(), binary, cases, variants=['task-4096'], env=env)
    reference = [r for r in read(check.HERE.parent / 'retrieval.tsv')
                 if r['group'] == 'rust' and r['kind'] != 'N' and r['engine'] == 'auggie' and r['cap'] == '4096']
    expected = {'rust' + c['id'] + lang: len(c['refs'].split()) for c in cases for lang in ('en', 'zh')}
    require(len(expected) == 150 and sum(expected.values()) == 450, 'Incomplete task cases')
    metrics = []
    context = context_lines(binary, project.resolve(), cases, env)
    for name, results in [('code.context', context), ('code.task', rows), ('stored Auggie', reference)]:
        require(len(results) == len(expected) and {r['key']: len(r['hits']) for r in results} == expected,
                f'Incomplete {name} evidence')
        complete = sum(set(r['hits']) == {'1'} for r in results)
        lines = sum(r['hits'].count('1') for r in results)
        print(f'{name} @4096: complete={complete}/150, lines={lines}/450', flush=True)
        metrics.append((complete, lines))
    return all(min(context, task) > stored for context, task, stored in zip(*metrics))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('benchmarks', type=Path, help='local phodal/memora-benchmarks repository')
    for repo in ('memora', 'entrix', 'pero'):
        parser.add_argument('--' + repo, type=Path, help=f'local phodal/{repo} repository with pinned history')
    parser.add_argument('--ignore', type=Path, help='unpacked ignore 0.4.35 crate (only src and tests are copied)')
    args = parser.parse_args()
    binary = args.binary.resolve()
    env = {k: v for k, v in os.environ.items() if not k.startswith('MEMORA_')}
    results = {}
    with tempfile.TemporaryDirectory() as temp:
        suite = fixtures(args.benchmarks, Path(temp))
        bench = module(suite / 'cost/bench.py')
        for name in ('memora', 'entrix', 'pero'):
            source = getattr(args, name)
            if source:
                results[name] = compare_files(binary, bench, name, source, env)
        if args.ignore:
            require(sys.flags.optimize == 0, 'The published task scorer requires assertions')
            project = Path(temp) / 'ignore'
            for folder in ('src', 'tests'):
                shutil.copytree(args.ignore / folder, project / folder, symlinks=True)
            git = ['git', '-C', project, '-c', 'core.hooksPath=' + os.devnull]
            subprocess.run([*git, 'init', '-q'], check=True)
            subprocess.run([*git, 'add', '-f', '.'], check=True)
            # The revision is part of the response and the source handles.
            # A fresh timestamp can change the wire token cost at the cutoff.
            stamp = subprocess.check_output(['git', '-C', args.benchmarks, 'show', '-s',
                                             '--format=%cI', REVISION], text=True).strip()
            identity = {f'GIT_{role}_{key}': value for role in ('AUTHOR', 'COMMITTER')
                        for key, value in [('DATE', stamp), ('NAME', 'Snapshot'),
                                           ('EMAIL', 'snapshot@example.invalid')]}
            subprocess.run([*git, 'commit', '--no-gpg-sign', '-qm', 'Snapshot'],
                           check=True, env={**env, **identity})
            results['ignore'] = compare_lines(binary, module(suite / 'evidence/budget/task/check.py'), project, env)
    require(results, 'Select at least one project to replay')
    require(all(results.values()), f'Comparison failed: {[name for name, passed in results.items() if not passed]}')


if __name__ == '__main__':
    main()
