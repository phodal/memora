"""Check code.task against independently written source, call-site, and test-location queries."""
import argparse
from contextlib import ExitStack
import csv
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile

from lifecycle import checkout
from adr_recall import checkout as checkout_revision
from navigation import call, check_locations, inspect_response, rank, stage, task_server

MANIFEST = Path(__file__).with_name('navigation-structural-cases.json')


def anchored_cases(project, repo):
    for case in repo['cases']:
        lines = (project / case['path']).read_text().splitlines()
        matching = [i for i, line in enumerate(lines, 1) if case['anchor'] in line]
        if len(matching) != 1:
            raise ValueError(f"expected one anchor in {case['path']} for {case['id']}")
        yield dict(case, key=case['id'], start=matching[0], end=matching[0])


def verify_top_three(rpc, payload, project):
    """Check independently read coordinates without adding these bytes to ranking cost."""
    verified = 0
    read_bytes = 0
    for record in (row for row in payload['evidence'] if 'handle' in row):
        result = rpc('tools/call', name='code.read', arguments={
            'handle': record['handle'], 'max_bytes': 1024,
        })
        if result.get('isError'):
            raise ValueError(result)
        raw = result['content'][0]['text']
        read_bytes += len(raw.encode())
        preview = json.loads(raw)
        start = record['start']
        if (preview['path'], preview['start'], preview['end'], preview['page_start']) != (
            record['path'], start, record['end'], start,
        ):
            raise ValueError(f'handle did not return the stated interval: {record}')
        lines = (project / record['path']).read_text().splitlines()
        chunks = preview['text'].split('\n')
        for index, actual in enumerate(chunks, start):
            actual = actual.strip()
            expected = lines[index - 1].strip()
            last_partial = index == start + len(chunks) - 1 and preview['next_offset'] is not None
            if (actual not in (expected, '[redacted]')
                    and not (last_partial and (expected.startswith(actual)
                                               or '[redacted]'.startswith(actual)))):
                raise ValueError(f'handle returned unexpected content: {record}')
        verified += 1
        if verified == 3:
            break
    return verified, read_bytes


def test_search(binary, project, database, home, case, env):
    """Separate test indexing gaps from ranking failures before task packing."""
    uri = f"{database.resolve().as_uri()}?mode=ro"
    with sqlite3.connect(uri, uri=True) as db:
        indexed = db.execute(
            "SELECT EXISTS (SELECT 1 FROM code_symbol s JOIN code_file f ON s.file=f.id "
            "WHERE f.project=? AND f.path=? AND s.is_test=1 "
            "AND ? BETWEEN s.first_line AND s.last_line)",
            (str(project), case['path'], case['start']),
        ).fetchone()[0]
    response = json.loads(subprocess.check_output(
        [binary, '--project', project, '--db', database, '--home', home,
         'code', '--lexical', '--limit', '32', '--', case['query']],
        cwd=project, env=env, text=True,
    ))
    search_rank = next(
        (i for i, hit in enumerate(response['hits'], 1)
         if hit['path'] == case['path'] and hit['start'] <= case['start'] <= hit['end']),
        0,
    )
    return {'target_in_indexed_test': indexed, 'lexical_search_rank': search_rank}


def trace_rank(reader, case, position):
    traces = [json.loads(line.removeprefix('memora.task ')) for line in reader
              if line.startswith('memora.task ')]
    if len(traces) != 1:
        raise ValueError(f'expected one planner trace for {case["id"]}, got {len(traces)}')
    trace, = traces
    reached = stage(trace, case)
    if (reached == 'selected') != bool(position):
        raise ValueError(f'planner trace and handle evidence disagree for {case["id"]}')
    definition_rank = next(
        (i for i, (file, start, end) in enumerate(trace['definitions'], 1)
         if trace['paths'][file] == case['path'] and start <= case['start'] <= end),
        0,
    )
    return {'planner_stage': reached, 'planner_definition_rank': definition_rank}


def replay(binary, project, root, cases, budgets, env, diagnose_tests, trace=False):
    db, home = root / 'index.sqlite', root / 'home'
    with ExitStack() as files:
        options = {}
        if trace:
            log = root / 'planner.log'
            options['stderr'] = files.enter_context(log.open('wb'))
            reader = files.enter_context(log.open())
            env = dict(env, MEMORA_TASK_TRACE='1')
        process, rpc = task_server(binary, project, db, home,
                                   ['--pin-tool', 'code.read'], env=env, **options)
        diagnostics = {}
        try:
            for i, case in enumerate(cases):
                modes = [('full', budgets[0], False), ('locations', budgets[1], True)]
                for mode, cap, locations in modes[::1 if i % 2 == 0 else -1]:
                    raw, payload, size, elapsed = call(
                        rpc, dict(query=case['query'], lexical=True, budget_bytes=cap,
                                  locations_only=locations), cap)
                    if locations:
                        check_locations(payload, project)
                    else:
                        inspect_response(raw, project, case, cap)
                    position = rank(payload, case)
                    verified, read_bytes = verify_top_three(rpc, payload, project)
                    row = dict(case=case['id'], family=case['family'], mode=mode, cap=cap,
                               rank=position, response_bytes=size, elapsed_ms=elapsed,
                               verified_top_three=verified, verification_bytes=read_bytes)
                    if trace:
                        row.update(trace_rank(reader, case, position))
                    if diagnose_tests and case['family'] == 'test mapping':
                        if case['id'] not in diagnostics:
                            diagnostics[case['id']] = test_search(binary, project, db, home, case, env)
                        row.update(diagnostics[case['id']])
                    yield row
        finally:
            process.stdin.close()
            if process.wait(timeout=30) != 0:
                raise ValueError('MCP did not shut down cleanly')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, default=Path('target/debug/memora'))
    parser.add_argument('--manifest', type=Path, default=MANIFEST)
    parser.add_argument('--fixtures', type=Path, help='Directory of pinned local checkouts')
    parser.add_argument('--repo', action='append', default=[])
    parser.add_argument('--full-cap', type=int, default=4096)
    parser.add_argument('--location-cap', type=int, default=2048)
    parser.add_argument('--diagnose-tests', action='store_true',
                        help='Compare test targets with the local index and lexical CLI search')
    parser.add_argument('--trace', action='store_true',
                        help='Record the planner stage and definition rank separately from wire rank')
    args = parser.parse_args()
    encoded = args.manifest.read_bytes()
    digest = hashlib.sha256(encoded).hexdigest()
    columns = ['repo', 'language', 'head', 'manifest_sha256', 'case', 'family', 'mode', 'cap',
               'rank', 'response_bytes', 'elapsed_ms', 'verified_top_three', 'verification_bytes']
    if args.diagnose_tests:
        columns.extend(['target_in_indexed_test', 'lexical_search_rank'])
    if args.trace:
        columns.extend(['planner_stage', 'planner_definition_rank'])
    writer = csv.DictWriter(sys.stdout, fieldnames=columns, delimiter='\t', lineterminator='\n')
    writer.writeheader()
    count = 0
    env = {key: val for key, val in os.environ.items() if not key.upper().startswith('MEMORA_')}
    for entry in json.loads(encoded):
        if args.repo and entry['name'] not in args.repo:
            continue
        with tempfile.TemporaryDirectory(prefix='memora-structural-navigation-') as directory:
            root = Path(directory).resolve()
            if 'tag' in entry:
                project = checkout(entry, root, args.fixtures)
            else:
                project = root / 'repo'
                checkout_revision(entry, project, args.fixtures)
            cases = list(anchored_cases(project, entry))
            count += len(cases)
            for row in replay(args.binary.resolve(), project, root, cases,
                              (args.full_cap, args.location_cap), env, args.diagnose_tests, args.trace):
                writer.writerow(dict(repo=entry['name'], language=entry['language'],
                                     head=entry['head'], manifest_sha256=digest, **row))
                sys.stdout.flush()
    if count == 0:
        parser.error('no cases matched')


if __name__ == '__main__':
    main()
