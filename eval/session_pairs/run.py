"""Paid paired Qoder runs. Build all source and prompts exclusively from bounded integers."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import random
import subprocess
import time

MODEL = "DeepSeek-Flash"
PROMPT = """Read-only retrieval in the current toy repository. Stay inside it. Find the Python definition of {entry} and follow its direct function calls until the returned string literal. Return only the ordered relative paths of the {hops} definitions and the final literal. Inspect actual source. If Memora is available, first use code.task with lexical=true and budget_bytes=2048. Use built-in search or read as needed. Be concise."""


def fixture(project, index, spec):
    for key, lo, hi in [('depth', 1, 4), ('files', 12, 80), ('scale', 1, 4), ('hops', 1, 3)]:
        if type(spec[key]) is not int or not lo <= spec[key] <= hi:
            raise ValueError(key)
    rng = random.Random(42117 + index)
    hops = spec['hops']
    project.mkdir(parents=True)
    ids = rng.sample(range(10000, 99999), spec['files'] * 3)
    names = ['route_' + str(i) for i in ids[:spec['files']]]
    paths, labels = [], []
    for j, name in enumerate(names):
        key = ids[spec['files']+j]
        prefix = '/'.join(f'pkg{(key//10**k)%6}' for k in range(spec['depth']))
        path = f'{prefix}/component_{key}.py'
        paths.append(path)
        labels.append('lane_' + str(ids[2*spec['files']+j]))
        dest = project / path
        dest.parent.mkdir(parents=True, exist_ok=True)
        target = j+1 if j % hops != hops-1 and j+1 < len(names) else None
        expr = f'{names[target]}()' if target is not None else repr(labels[j])
        code = ''
        if target is not None:
            n = ids[spec['files']+target]
            pkg = '.'.join(f'pkg{(n//10**k)%6}' for k in range(spec['depth']))
            code += f'from {pkg}.component_{n} import {names[target]}\n\n'
        code += f'def {name}():\n    return {expr}\n\n'
        for k in range(spec['scale'] * 3):
            code += f'def cost_{key}_{k}(count):\n    return count * {rng.randrange(1, 100)}\n\n'
        dest.write_text(code)
    for args in [['init','-q'], ['add', '--', '*.py']]:
        subprocess.run(['git', *args], cwd=project, check=True)
    return PROMPT.format(entry=names[0], hops=hops), paths[:hops]+[labels[hops-1]]


def execute(folder, binary, arm, prompt):
    project = folder / 'repo'
    config = {'mcpServers': {}}
    flags = []
    if arm == 'B':
        args = ['--project', str(project), '--db', str(folder/'db'), '--home', str(folder/'home')]
        subprocess.run([binary, *args, 'code-index'], check=True, cwd=project, stdout=subprocess.DEVNULL)
        config['mcpServers']['memora'] = dict(command=str(binary),
            args=args+['mcp', '--context-only', '--tool-profile', 'guided'])
        flags = ['--allowed-mcp-server-names', 'memora', '--allowed-tools', 'mcp__memora__*']
    cmd = ['qodercli', '--agent', 'Explore', '--model', MODEL, '--thinking', 'disabled',
           '--no-session-persistence', '--setting-sources', 'project', '--permission-mode', 'dont_ask',
           '--strict-mcp-config', '--mcp-config', json.dumps(config), *flags,
           '--output-format', 'stream-json', '--max-model-request-retries', '1',
           '--max-output-tokens', '512', '--tools', 'Grep', 'Glob', 'Read', '-p', prompt]
    start = time.monotonic()
    with (folder / (arm+'.events')).open('x') as out, (folder / (arm+'.err')).open('x') as err:
        try:
            rc = subprocess.run(cmd, stdin=subprocess.DEVNULL, stdout=out, stderr=err,
                                cwd=project, timeout=150).returncode
        except subprocess.TimeoutExpired:
            rc = 124
    elapsed = round(time.monotonic()-start, 2)
    (folder/(arm+'.stats')).write_text(json.dumps(dict(rc=rc, seconds=elapsed)))
    print(folder.name, arm, rc, elapsed, flush=True)
    return rc


def pair(out, binary, index, spec):
    folder = out / f'{index:03}'
    if not (folder/'key').exists():
        prompt, key = fixture(folder/'repo', index, spec)
        (folder/'key').write_text(json.dumps([prompt, key]))
    prompt, key = json.loads((folder/'key').read_text())
    for arm in ('AB' if index % 2 else 'BA'):
        if (folder/(arm+'.stats')).exists():
            continue
        if execute(folder, binary, arm, prompt):
            raise RuntimeError(f'failed {index} {arm}')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--start', type=int, default=1)
    parser.add_argument('--end', type=int, required=True)
    parser.add_argument('--jobs', type=int, default=3)
    args = parser.parse_args()
    out = args.out.resolve()
    specs = json.loads((out/'sample.json').read_text())['scenarios']
    if not 1 <= args.start <= args.end <= len(specs):
        parser.error('Range must be within the sample')
    with ThreadPoolExecutor(args.jobs) as pool:
        jobs = [pool.submit(pair, out, args.binary.resolve(), i, specs[i-1])
                for i in range(args.start, args.end+1)]
        try:
            for job in jobs:
                job.result()
        except Exception:
            for job in jobs:
                job.cancel()
            raise
