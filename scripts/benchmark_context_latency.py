"""Compare two compatible release builds on the pinned Pero code.context workload."""

import argparse
import math
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time

from check_context_recall import CASES, TREE, call, load, rank, require, send


def run(base, cases, env):
    elapsed = []
    ranks = []
    with subprocess.Popen([*base, 'mcp', '--code-only'], env=env, text=True,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as server:
        try:
            send(server, 'initialize', protocolVersion='2025-06-18', capabilities={},
                 clientInfo={'name': 'context-latency', 'version': '1'})
            send(server, 'notifications/initialized')
            call(server, 'code.context', query=cases[-1]['query'])
            for case in cases:
                start = time.perf_counter_ns()
                _, ctx = call(server, 'code.context', query=case['query'])
                elapsed.append((time.perf_counter_ns() - start) / 1e6)
                paths = list(dict.fromkeys(e['path'] for e in ctx['targets']))
                require(len(paths) <= 4, 'Unexpected page depth')
                ranks.append(rank(paths, case['path']))
        finally:
            server.stdin.close()
            require(server.wait(timeout=10) == 0, 'MCP server failed')
    return elapsed, ranks


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('baseline', 'candidate', 'pero', 'benchmarks'):
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    project = args.pero.resolve()
    git = ['git', '-C', project]
    require(subprocess.check_output([*git, 'write-tree'], text=True).strip() == TREE, 'Wrong Pero tree')
    subprocess.run([*git, 'diff', '--quiet'], check=True)
    cases = load(args.benchmarks / 'eval/indexing/blind/cases.tsv', CASES)
    env = {k: v for k, v in os.environ.items() if not k.startswith('MEMORA_')}
    samples = {'baseline': [], 'candidate': []}
    rankings = {}
    with tempfile.TemporaryDirectory() as temp:
        shared = ['--db', Path(temp) / 'db', '--project', project]
        subprocess.run([args.baseline.resolve(), *shared, '--home', Path(temp) / 'index', 'code-index'],
                       env=env, check=True, stdout=subprocess.DEVNULL, timeout=360)
        for i, label in enumerate(('baseline', 'candidate', 'candidate', 'baseline')):
            base = [getattr(args, label).resolve(), *shared, '--home', Path(temp) / str(i)]
            elapsed, ranks = run(base, cases, env)
            require(rankings.setdefault(label, ranks) == ranks, f'Unstable ranks for {label}')
            samples[label].extend(elapsed)
            print(f'pass {i + 1} {label} median={statistics.median(elapsed):.1f} ms', flush=True)
    for label, times in samples.items():
        ranks = rankings[label]
        for lang in [None, *sorted({case['lang'] for case in cases})]:
            selected = [i for i, case in enumerate(cases) if lang is None or case['lang'] == lang]
            values = [times[begin + i] for begin in range(0, len(times), len(cases)) for i in selected]
            results = [ranks[i] for i in selected]
            p95 = sorted(values)[math.ceil(.95 * len(values)) - 1]
            print(f"{label} lang={lang or 'all'} n={len(values)} "
                  f'p50={statistics.median(values):.1f} ms p95={p95:.1f} ms '
                  f'file@1={results.count(1)}/{len(results)} file@4={sum(map(bool, results))}/{len(results)}')


if __name__ == '__main__':
    main()
