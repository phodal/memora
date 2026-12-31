"""Compare two compatible release builds on the pinned Pero code.context workload."""

import argparse
from contextlib import ExitStack
import csv
import hashlib
import math
import os
from pathlib import Path
import random
import statistics
import subprocess
import tempfile
import time

from check_context_recall import CASES, TREE, call, load, mcp_server, rank, require


LABELS = ('baseline', 'candidate')


def paired_order(count, rounds):
    # Each question goes first equally often on each binary, in shuffled blocks.
    require(rounds > 0 and rounds % 2 == 0, 'Use a positive even number of paired rounds')
    rng = random.Random(10)
    for repeat in range(rounds):
        order = list(range(count))
        rng.shuffle(order)
        for i in order:
            labels = LABELS if (i + repeat) % 2 == 0 else LABELS[::-1]
            for position, label in enumerate(labels, 1):
                yield repeat + 1, i, position, label


def requests(args, cases, shared, temp, env):
    def start(stack, label, home):
        base = [getattr(args, label).resolve(), *shared, '--home', temp / home]
        server = stack.enter_context(mcp_server(base, env))
        call(server, 'code.context', query=cases[-1]['query'])
        return server

    if args.interleave is not None:
        with ExitStack() as stack:
            servers = {label: start(stack, label, label) for label in LABELS}
            for repeat, i, position, label in paired_order(len(cases), args.interleave):
                yield repeat, i, position, label, servers[label]
    else:
        for block, label in enumerate(LABELS + LABELS[::-1]):
            with ExitStack() as stack:
                server = start(stack, label, str(block))
                for i in range(len(cases)):
                    yield block // 2 + 1, i, block % 2 + 1, label, server


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('baseline', 'candidate', 'pero', 'benchmarks'):
        parser.add_argument(name, type=Path)
    parser.add_argument('--interleave', type=int, metavar='ROUNDS',
                        help='alternate engines per question for an even number of shuffled rounds (default: ABBA)')
    parser.add_argument('--samples', type=Path, help='save per-request timing and response digests to a TSV')
    args = parser.parse_args()
    project = args.pero.resolve()
    git = ['git', '-C', project]
    require(subprocess.check_output([*git, 'write-tree'], text=True).strip() == TREE, 'Wrong Pero tree')
    subprocess.run([*git, 'diff', '--quiet'], check=True)
    cases = load(args.benchmarks / 'eval/indexing/blind/cases.tsv', CASES)
    env = {k: v for k, v in os.environ.items() if not k.startswith('MEMORA_')}
    samples = {label: [[] for _ in cases] for label in LABELS}
    results = {}
    with ExitStack() as stack:
        temp = Path(stack.enter_context(tempfile.TemporaryDirectory()))
        shared = ['--db', temp / 'db', '--project', project]
        subprocess.run([args.baseline.resolve(), *shared, '--home', temp / 'index', 'code-index'],
                       env=env, check=True, stdout=subprocess.DEVNULL, timeout=360)
        if args.samples:
            stream = stack.enter_context(args.samples.open('w', encoding='utf-8', newline=''))
            out = csv.writer(stream, delimiter='\t', lineterminator='\n')
            out.writerow(['round', 'ordinal', 'lang', 'position', 'engine', 'ms', 'rank', 'response_sha256'])
        for repeat, i, position, label, server in requests(args, cases, shared, temp, env):
            case = cases[i]
            start = time.perf_counter_ns()
            text, ctx = call(server, 'code.context', query=case['query'])
            ms = (time.perf_counter_ns() - start) / 1e6
            paths = list(dict.fromkeys(e['path'] for e in ctx['targets']))
            require(len(paths) <= 4, 'Unexpected page depth')
            result = rank(paths, case['path']), hashlib.sha256(text.encode()).hexdigest()
            require(results.setdefault((label, i), result) == result, f'Unstable response for {label} case {i+1}')
            samples[label][i].append(ms)
            if args.samples:
                out.writerow([repeat, i + 1, case['lang'], position, label, ms, *result])
    for label, times in samples.items():
        for lang in [None, *sorted({case['lang'] for case in cases})]:
            selected = [i for i, case in enumerate(cases) if lang is None or case['lang'] == lang]
            values = [ms for i in selected for ms in times[i]]
            ranks = [results[label, i][0] for i in selected]
            p95 = sorted(values)[math.ceil(.95 * len(values)) - 1]
            print(f"{label} lang={lang or 'all'} n={len(values)} "
                  f'p50={statistics.median(values):.1f} ms p95={p95:.1f} ms '
                  f'file@1={ranks.count(1)}/{len(ranks)} file@4={sum(map(bool, ranks))}/{len(ranks)}')


if __name__ == '__main__':
    main()
