"""Compare opt-in location replies and normal code.task in an existing frozen corpus."""
import argparse
import contextlib
import csv
import hashlib
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'context_budget'))
from replay import copy_database, datasets, inspect_response, task_server


def call(server, args, budget):
    start = time.perf_counter()
    result = server('tools/call', name='code.task', arguments=args)
    elapsed = (time.perf_counter() - start) * 1000
    if result.get('isError'):
        raise ValueError(result)
    raw = result['content'][0]['text']
    payload = json.loads(raw)
    size = len(raw.encode())
    if not payload['untrusted'] or payload['used_bytes'] != size or size > budget:
        raise ValueError('invalid wire length or trust marker')
    return raw, payload, size, round(elapsed, 2)


def metadata(pack, locations):
    # Historical projection mode removed excerpts after selecting evidence.
    pack.pop('used_bytes')
    for record in pack['evidence']:
        if 'handle' in record:
            if locations and 'excerpt' in record:
                raise ValueError('inline source in location reply')
            record.pop('excerpt', None)
            record.pop('handle')
    return pack


def rank(payload, case):
    # One ranked source range per evidence record. A matching path
    # outside the expected declaration line never counts as a hit.
    ranges = [record for record in payload['evidence'] if 'handle' in record]
    return next(
        (i for i, record in enumerate(ranges, 1)
         if record['path'] == case['path'] and record['start'] <= case['start'] <= record['end']),
        0,
    )


def stage(page, case):
    """Where the target coordinate disappeared in the task planner."""
    path, line = case['path'], case['start']
    paths = page['paths']
    packed = [(paths[file], number) for file, number in page['packed']]
    first, last = page['selected']
    if (path, line) in packed[first:last]:
        return 'selected'
    if (path, line) in packed:
        return 'budget'
    if any(paths[file] == path and start <= line <= end
           for file, start, end in page['candidates']):
        return 'range_order'
    return 'candidate_range'


def priority_rank(page, evidence, case):
    """Counterfactual ordering using the first selected line in each span."""
    paths = page['paths']
    first, last = page['selected']
    order = {(paths[file], line): i
             for i, (file, line) in enumerate(page['packed'][first:last])}
    rows = [row for row in evidence if 'handle' in row]
    rows.sort(key=lambda row: min(order[row['path'], line]
                                 for line in range(row['start'], row['end'] + 1)))
    return rank({'evidence': rows}, case)


def location_rank_diagnostics(page, payload, case):
    """Reorder the same selected ranges only, charging identical response bytes."""
    rows = [row for row in payload['evidence'] if 'handle' in row]
    paths = page['paths']
    f = next((index for index, path in enumerate(paths) if path == case['path']), None)
    declarations = [(paths[file], start) for file, start, _ in page['definitions']]
    ranks = []
    seen = set()
    repeated_files = []
    for row in rows:
        def_rank = next((i for i, (path, line) in enumerate(declarations, 1)
                         if row['path'] == path and row['start'] <= line <= row['end']), None)
        ranks.append(def_rank)
        repeated_files.append(row['path'] in seen)
        seen.add(row['path'])

    def reordered(key):
        return rank({'evidence': [rows[i] for i in sorted(range(len(rows)), key=key)]}, case)

    def lexical(i):
        return ranks[i] if ranks[i] is not None else float('inf')

    def fused(i):
        return -(1 / (i + 1) + (1 / ranks[i] if ranks[i] is not None else 0))

    return dict(
        case_definition_rank=next((i for i, (idx, start, _) in enumerate(page['definitions'], 1)
                                  if idx == f and start == case['start']), 0),
        definition_first_rank=reordered(lexical),
        fused_rank=reordered(fused),
        distinct_first_rank=reordered(repeated_files.__getitem__),
    )


def check_locations(payload, project):
    visible = set()
    for record in payload['evidence']:
        if 'handle' not in record:
            continue
        if 'excerpt' in record:
            raise ValueError('inline source in location reply')
        source = project / record['path']
        lines = source.read_bytes().split(b'\n')
        start, end = record['start'], record['end']
        if not 1 <= start <= end <= len(lines):
            raise ValueError(f'invalid location interval for {source}')
        for line in range(start, end + 1):
            coordinate = source, line
            if coordinate in visible:
                raise ValueError(f'duplicate location {coordinate}')
            visible.add(coordinate)
    return len(visible)


def evaluate(binary, corpus, budget, repositories=(), rebuild_index=False, compare_search=False,
             trace=False, location_budget=None, projection=False, diagnose_order=False):
    location_budget = location_budget or budget
    for repo, project, cases in datasets(corpus):
        if repositories and repo not in repositories:
            continue
        suite = {'dev': 'development', 'blind': 'validation'}.get(repo, 'external')
        manifest = hashlib.sha256(cases.read_bytes()).hexdigest()
        head = subprocess.check_output(['git', '-C', project, 'rev-parse', 'HEAD'], text=True).strip()
        with (tempfile.TemporaryDirectory(prefix='memora-location-eval-') as tmp,
              contextlib.ExitStack() as files):
            root = Path(tmp).resolve()
            database = root / 'code.db'
            env = {key: value for key, value in os.environ.items()
                   if not key.upper().startswith('MEMORA_')}
            env['MEMORA_TASK_TRACE'] = str(int(trace))
            cached = project.parent / (repo + '.db')
            if rebuild_index or not cached.is_file():
                subprocess.run(
                    [binary, '--project', project.resolve(), '--db', database,
                     '--home', root / 'home', 'code-index'],
                    cwd=project, check=True, stdout=subprocess.DEVNULL, env=env,
                )
            else:
                copy_database(cached, database)
            outputs = {}
            if trace:
                log = root / 'trace.log'
                outputs['stderr'] = files.enter_context(log.open('wb'))
                reader = files.enter_context(log.open())
            process, rpc = task_server(binary, project.resolve(), database, root / 'home',
                                       env=env, **outputs)
            try:
                for i, case in enumerate(json.loads(cases.read_text())):
                    args = dict(query=case['q'], lexical=True)
                    results = {}
                    order = (False, True) if i % 2 == 0 else (True, False)
                    for locations in order:
                        cap = location_budget if locations else budget
                        results[locations] = call(rpc, dict(args, locations_only=locations,
                                                           budget_bytes=cap), cap)
                    raw, base, base_bytes, base_ms = results[False]
                    _, compact, compact_bytes, compact_ms = results[True]
                    evidence = inspect_response(raw, project, case, budget)
                    base_rank, compact_rank = rank(base, case), rank(compact, case)
                    compact_lines = check_locations(compact, project)
                    if projection and metadata(base, False) != metadata(compact, True):
                        raise ValueError(f'location projection changed evidence in {repo}/{case["key"]}')
                    row = dict(suite=suite, repo=repo, head=head, manifest=manifest, case=case['key'],
                               base_bytes=base_bytes, compact_bytes=compact_bytes,
                               base_rank=base_rank, compact_rank=compact_rank,
                               source_lines=evidence['source_lines'], compact_lines=compact_lines,
                               base_ms=base_ms, compact_ms=compact_ms)
                    if trace:
                        pages = [json.loads(line.removeprefix('memora.task ')) for line in reader
                                 if line.startswith('memora.task ')]
                        if len(pages) != 2:
                            raise ValueError(f'expected one task trace per response, got {len(pages)}')
                        by_mode = dict(zip(order, pages))
                        a, b = [stage(by_mode[mode], case) for mode in (False, True)]
                        if ((a == 'selected') != bool(base_rank)
                                or (b == 'selected') != bool(compact_rank)):
                            raise ValueError(f'trace and MCP response disagree for {case["key"]}')
                        row['target_stage'] = a
                        row['location_target_stage'] = b
                        # Recover the flat rank directly from the full-response trace.
                        row['priority_rank'] = priority_rank(by_mode[False], json.loads(raw)['evidence'],
                                                             case)
                    if diagnose_order:
                        row.update(location_rank_diagnostics(by_mode[True], compact, case))
                    if compare_search:
                        hits = json.loads(subprocess.check_output(
                            [binary, '--project', project.resolve(), '--db', database,
                             '--home', root / 'home', 'code', '--lexical', '--limit', '32',
                             '--', case['q']],
                            cwd=project, text=True, env=env,
                        ))['hits']
                        row['search_rank'] = next(
                            (rank for rank, hit in enumerate(hits, 1)
                             if hit['path'] == case['path'] and hit['start'] == case['start']), 0,
                        )
                    yield row
            finally:
                process.stdin.close()
                process.wait(timeout=30)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, default=Path('target/debug/memora'))
    parser.add_argument('--corpus', type=Path, default=Path('target/csn-230'))
    parser.add_argument('--budget', type=int, default=4096)
    parser.add_argument('--location-budget', type=int, help='Set a separate location response cap')
    parser.add_argument('--projection', action='store_true',
                        help='Require identical ranges for an older projection-only binary')
    parser.add_argument('--repo', action='append', default=[], help='Select a corpus repository')
    parser.add_argument('--rebuild-index', action='store_true', help='Use a fresh lexical index')
    parser.add_argument('--compare-search', action='store_true', help='Compare the lexical CLI lookup')
    parser.add_argument('--trace', action='store_true', help='Attribute missing target coordinates')
    parser.add_argument('--diagnose-order', action='store_true',
                        help='Compare three counterfactual rankings without altering selection')
    args = parser.parse_args()
    writer, summary = None, {}
    for row in evaluate(args.binary.resolve(), args.corpus.resolve(), args.budget, args.repo,
                        args.rebuild_index, args.compare_search, args.trace or args.diagnose_order,
                        args.location_budget, args.projection, args.diagnose_order):
        if writer is None:
            writer = csv.DictWriter(sys.stdout, fieldnames=row, delimiter='\t', lineterminator='\n')
            writer.writeheader()
        writer.writerow(row)
        summary.setdefault((row['suite'], row['repo']), []).append(row)
    if not summary:
        parser.error('no corpus cases matched')
    for (suite, repo), rows in summary.items():
        baseline = sum(row['base_bytes'] for row in rows)
        compact = sum(row['compact_bytes'] for row in rows)
        tops = sum(0 < row['compact_rank'] <= 3 for row in rows)
        times = [round(statistics.median(row[key] for row in rows), 2)
                 for key in ('base_ms', 'compact_ms')]
        print(suite, repo, len(rows), tops, baseline, compact, times, file=sys.stderr)


if __name__ == '__main__':
    main()
