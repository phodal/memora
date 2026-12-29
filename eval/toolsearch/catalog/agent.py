"""OpenCode discovery experiment. macOS; existing local OpenAI-compatible endpoint only."""
import argparse
import csv
import json
import os
from pathlib import Path
import random
import shutil
import subprocess
import tempfile
import time

HERE = Path(__file__).resolve().parent
MODEL = "Qwen4-35B-A3B"
SANDBOX = '(version 1)(allow default)(deny network-outbound)(allow network-outbound (remote ip "localhost:*"))'
READS = "tool_search code_context code_search code_read code_task code_def code_explain code_neighbors code_path code_outline code_callers code_impact code_history code_symbols code_edges code_commit code_diff".split()
# Small, executable project. None of the expected literals go to the planner.
SOURCE = """def surcharge():
    return 754

def due():
    return surcharge() + 629

def receipt():
    return due() * 37

def service_fee():
    return 428

def refund():
    return due() - service_fee()

def shipping():
    return 691

def dispatch():
    return shipping() * 3

def deposit():
    return 357

def reserve():
    return deposit() - 85

def settle():
    return receipt() + dispatch() - reserve()
"""


def run(binary, prompt, expected, port, focus=False, *, files=None, observe=None, steps=4):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        repo = root / 'billing'
        repo.mkdir()
        files = files or {"ledger.py": SOURCE.encode()}
        for name, content in files.items():
            target = repo / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(content)
        for command in [('init', '-q'), ('add', '-f', '.'), ('commit', '-qm', 'Create billing helpers')]:
            subprocess.run(['git', '-c', 'user.email=lab@example.invalid', '-c', 'user.name=Lab',
                            '-c', 'commit.gpgsign=false', *command], cwd=repo, check=True)
        home = root / 'home'
        home.mkdir()
        model = 'local/' + MODEL
        cfg = dict(model=model, small_model=model, enabled_providers=['local'],
                   permission={'*': 'deny', **{'memora_'+name: 'allow' for name in READS}},
                   agent={'build': {'steps': steps, 'temperature': 0}},
                   provider={'local': {'npm': '@ai-sdk/openai-compatible', 'name': 'Local',
                            'options': {'baseURL': f'http://127.0.0.1:{port}/v1', 'apiKey': 'local'},
                            'models': {MODEL: {'name': MODEL, 'limit': {'context': 24576, 'output': 384},
                                               'tool_call': True}}}},
                   mcp={'memora': {'type': 'local', 'enabled': True, 'command': [
                        str(binary), '--project', str(repo), '--home', str(root/'server'),
                        '--db', str(root/'server.db'), 'mcp', '--code', '--tool-task', prompt]}})
        if focus:
            # Set this on the MCP process even if the client filters its own environment.
            cfg["mcp"]["memora"]["command"][:0] = ["/usr/bin/env", "MEMORA_TOOL_TASK_FOCUS=1"]
        (home / 'config.json').write_text(json.dumps(cfg))
        env = dict(PATH=os.environ['PATH'], HOME=str(home), LANG='en_US.UTF-8', TMPDIR=tmp,
                   OPENCODE_CONFIG=str(home/'config.json'), OPENCODE_DISABLE_MODELS_FETCH='1',
                   OPENCODE_DISABLE_AUTOUPDATE='1', OPENCODE_DISABLE_DEFAULT_PLUGINS='1',
                   OPENCODE_DISABLE_PROJECT_CONFIG='1', OPENCODE_DISABLE_CLAUDE_CODE='1',
                   OPENCODE_DISABLE_GIT='1', GIT_CONFIG_NOSYSTEM='1', GIT_TERMINAL_PROMPT='0')
        start = time.monotonic()
        try:
            result = subprocess.run(['/usr/bin/sandbox-exec', '-p', SANDBOX, shutil.which('opencode'),
                                     'run', '--format', 'json', '-m', model, prompt], cwd=repo,
                                    env=env, capture_output=True, text=True, timeout=90)
        except subprocess.TimeoutExpired as exc:
            if observe is None:
                return 'timeout', '', 0, 0, 0, 90
            result = exc
        seconds = round(time.monotonic()-start, 2)
        assert all((repo / name).read_bytes() == content for name, content in files.items())
        if observe is not None:
            return observe(result, seconds)
        calls, answers, business, rounds = [], [], [], 0
        for line in result.stdout.splitlines():
            if not line.startswith('{'):
                continue
            event = json.loads(line)
            part = event.get('part', {})
            if event['type'] == 'tool_use':
                name = part['tool'].removeprefix('memora_')
                state = part['state']
                out = state.get('output', '')
                ok = state['status'] == 'completed'
                calls.append(name if ok else name+'!')
                if name == 'tool_search':
                    rounds += 1
                else:
                    business.append((ok and expected in out, 'ledger.py' in out))
            elif event['type'] == 'text':
                answers.append(part['text'])
            elif event['type'] == 'error':
                calls.append('ERROR')
        text = ' '.join(' '.join(answers).replace(tmp, '$RUN').split())
        first = bool(business and business[0][0])
        strict = expected in text and 'ledger.py' in text and any(x and y for x, y in business)
        return ','.join(calls), text, int(first), int(strict), rounds, round(time.monotonic()-start, 2)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('baseline', type=Path)
    p.add_argument('candidate', type=Path)
    p.add_argument('output', type=Path)
    p.add_argument('--port', type=int, default=18886)
    p.add_argument("--focus-candidate", action="store_true",
                   help="Enable the optional symbol task profile in the candidate server only")
    args = p.parse_args()
    with (HERE/'agent-cases.tsv').open() as f:
        cases = list(csv.DictReader(f, delimiter='\t'))
    jobs = [(i, lang, arm) for i in range(len(cases)) for lang in ['zh', 'en']
            for arm in ['baseline', 'candidate']]
    random.Random(287).shuffle(jobs)
    with args.output.open('x') as f:
        w = csv.writer(f, delimiter='\t', lineterminator='\n')
        w.writerow('id language arm calls answer first_evidence strict discovery seconds'.split())
        for i, lang, arm in jobs:
            prompt = cases[i][lang] + (' 仅答结果与文件名。' if lang == 'zh' else ' Reply with the answer and filename only.')
            focus = args.focus_candidate and arm == "candidate"
            result = run(getattr(args, arm).resolve(), prompt, cases[i]['expected'], args.port, focus)
            w.writerow((i+1, lang, arm, *result))
            f.flush()


if __name__ == '__main__':
    main()
