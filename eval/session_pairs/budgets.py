"""Local budget sweep of the first successful code.task query, without further model calls."""
import argparse
import csv
import json
from pathlib import Path
import sys

from score import TASK, inspect

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'context_budget'))
from replay import task_server


def first_query(folder):
    calls = {}
    for line in (folder/'B.events').read_text().splitlines():
        event = json.loads(line)
        if event['type'] == 'assistant':
            for block in event['message']['content']:
                if block.get('name') == TASK:
                    calls[block['id']] = block['input']
        elif event['type'] == 'user':
            for block in event['message']['content']:
                if block.get('tool_use_id') in calls and not block.get('is_error'):
                    return calls[block['tool_use_id']]
    return None


def replay(binary, folder):
    query = first_query(folder)
    if query is None:
        return
    process, send = task_server(binary, folder/'repo', folder/'db', folder/'home')
    try:
        for budget in (1024, 1536, 2048):
            args = dict(query, lexical=True, budget_bytes=budget)
            result = send('tools/call', name='code.task', arguments=args)
            if result.get('isError'):
                raise ValueError(folder.name)
            content = result['content'][0]['text']
            yield dict(pair=int(folder.name), budget=budget, **inspect(folder, content))

    finally:
        process.stdin.close()
        process.wait(timeout=10)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--end', type=int, default=100)
    args = parser.parse_args()
    writer = None
    for i in range(1, args.end+1):
        for row in replay(args.binary.resolve(), args.out.resolve()/f'{i:03}'):
            if writer is None:
                writer = csv.DictWriter(sys.stdout, fieldnames=list(row), delimiter='\t', lineterminator='\n')
                writer.writeheader()
            writer.writerow(row)
