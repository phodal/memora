"""Compare two code.context binaries on the same questions and four changes in phrasing."""

import argparse
from collections import defaultdict
import csv
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

import tiktoken

from check_context_recall import (CASES, PILOT_CASES, TREE, context_server, load, measure, require,
                                  with_location_request)
from replay_context_comparison import fixtures, module


def variants(q):
    # These are evaluation inputs only. Preserve the original question verbatim.
    zh = re.search(r'[\u3400-\u9fff]', q)
    yield 'base', q
    yield 'prefix', ('请结合当前仓库的实现帮我看一下这个问题。' if zh else
                     'Please look into this question in the current repository. ') + q
    yield 'suffix', with_location_request(q)
    yield 'inline', ('从现有代码来看，' if zh else 'Based on the existing code, ') + q
    yield 'wrap', (f'帮我从这个项目里找一下。{q} 最好能给出行号。' if zh else
                   f'I need a pointer in this project. {q} Line numbers would help.')


def cases(args, suite, root):
    if args.fixed:
        git = ['git', '-C', args.fixed]
        require(subprocess.check_output([*git, 'write-tree'], text=True).strip() == TREE, 'Wrong Pero tree')
        subprocess.run([*git, 'diff', '--quiet'], check=True)
        blind = suite / 'indexing/blind'
        gold = load(Path(__file__).with_name('context_recall.tsv'))
        lines = [set(map(int, row['key_lines'].split(','))) for row in gold]
        require(sum(map(len, lines)) == 92, 'Incomplete line annotations')
        yield args.fixed.resolve(), [
            ('fixed', load(blind / 'cases.tsv', CASES), lines),
            ('pilot', load(blind / 'pilot/cases.tsv', PILOT_CASES), [frozenset()] * len(gold)),
        ]
    bench = module(suite / 'cost/bench.py')
    for name in ('memora', 'entrix', 'pero'):
        source = getattr(args, name)
        if source:
            project = root / name
            bench.archive(source, project, name)
            rows = bench.questions(name)
            yield project, [(name, rows, [frozenset()] * len(rows))]


def collect(proc, project, encoder, groups, version, results, out):
    for name, rows, keys in groups:
        for n, (case, anchors) in enumerate(zip(rows, keys, strict=True), 1):
            key = (name, n)
            for label, query in variants(case['query']):
                pos, lines, tokens, size, digest = measure(proc, project, encoder, query, case['path'], anchors, key)
                out.writerow([version, name, n, label, pos, ','.join(map(str, sorted(lines))), tokens, size, digest])
                hits = results[label]
                if pos == 1:
                    hits['first'].add(key)
                if pos:
                    hits['top4'].add(key)
                hits['lines'].update((key, line) for line in lines)
        print(f'Finished {version} {name} ({len(rows)} questions)', file=sys.stderr)


def report(before, after):
    # Require the same question (or the very same annotated line) to survive
    # every variation. Taking minima of the five totals would overstate this.
    for results in (before, after):
        results['all'] = {metric: set.intersection(*(hits[metric] for hits in results.values()))
                          for metric in ('first', 'top4', 'lines')}
    for label in before:
        for metric in ('first', 'top4', 'lines'):
            left, right = before[label][metric], after[label][metric]
            print(label, metric, len(left), len(right), f'+{len(right-left)}', f'-{len(left-right)}',
                  file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ('baseline', 'candidate', 'benchmarks'):
        parser.add_argument(arg, type=Path)
    parser.add_argument('--fixed', type=Path, help='clean Pero checkout at bab5d833 for both 48-case suites')
    for name in ('memora', 'entrix', 'pero'):
        parser.add_argument('--' + name, type=Path, help=f'{name} Git history for the source-only suite')
    args = parser.parse_args()
    require(any((args.fixed, args.memora, args.entrix, args.pero)), 'Select at least one suite')
    env = {k: v for k, v in os.environ.items() if not k.startswith('MEMORA_')}
    encoder = tiktoken.get_encoding('cl100k_base')
    out = csv.writer(sys.stdout, delimiter='\t', lineterminator='\n')
    out.writerow(['binary', 'suite', 'ordinal', 'variant', 'rank', 'lines', 'tokens', 'bytes', 'response_sha256'])
    results = {version: defaultdict(lambda: defaultdict(set)) for version in ('baseline', 'candidate')}
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp).resolve()
        suite = fixtures(args.benchmarks, root)
        for project, groups in cases(args, suite, root):
            for version, scores in results.items():
                binary = getattr(args, version).resolve()
                with tempfile.TemporaryDirectory(dir=root) as db, context_server(binary, project, Path(db), env) as proc:
                    collect(proc, project, encoder, groups, version, scores, out)
    report(results['baseline'], results['candidate'])


if __name__ == '__main__':
    main()
