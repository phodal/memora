"""Exercise the local CLI across processes with a disposable Git project. No model required."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile


def probe(binary, root):
    repo = root / 'repo'
    (repo / 'docs/adr').mkdir(parents=True)
    command = [binary, '--project', repo, '--home', root / 'home', '--db', root / 'test.db']

    def run(*args):
        return subprocess.check_output(args, cwd=repo, text=True).strip()

    def memora(*args):
        return json.loads(run(*command, *args))

    def write_source(n):
        (repo / 'payments.rs').write_text(
            'fn submit() -> u32 { retry_limit() }\n'
            'fn retry_limit() -> u32 { ' + str(n) + ' }\n'
        )

    write_source(3)
    (repo / 'docs/adr/001-retry.md').write_text(
        '# ADR 001 Payment retry\n\n## Decision\n\n'
        'Payments must limit retries to three to avoid duplicate settlement.\n'
    )
    git = ['git', '-c', 'core.hooksPath=/dev/null', '-c', 'user.name=Fixture',
           '-c', 'user.email=fixture@example.invalid', '-c', 'commit.gpgsign=false']
    run(*git, 'init', '-q', '-b', 'main')
    run(*git, 'add', 'payments.rs', 'docs')
    run(*git, 'commit', '-qm', 'Payment retry example')
    memora('code-index')
    decision = 'Payment retry_limit is three to prevent duplicate settlement.'
    mid = memora('store', decision, '--kind', 'decision', '--topic', 'payment')
    memora('review', str(mid), 'approve')
    memora('locus', str(mid), '--path', 'payments.rs', '--symbol', 'retry_limit')
    memora('knowledge', 'build')
    handoff = memora('handoff', 'create', '--source-session-id', 'demo-session',
                     '--source-agent-id', 'agentA', '--objective', 'Verify payment retry_limit',
                     '--summary', 'Current retry_limit is 3', '--pending', 'Test duplicate settlement',
                     '--file', 'payments.rs', '--head-commit', run(*git, 'rev-parse', 'HEAD'))

    def snapshot():
        resume = memora('handoff', 'resume', str(handoff['id']))
        recall = memora('recall', 'payment retry_limit', '--symbol', 'retry_limit')
        graph = memora('code', 'neighbors', 'retry_limit', '--file', 'payments.rs')
        nodes = memora('knowledge', 'query', 'payment retry')
        pack = memora('context-pack', 'payment retry_limit')
        definition = graph['definitions'][0]
        return dict(location=f"{definition['path']}:{definition['start']}",
                    current_source=definition['snippet'],
                    callers=[item['symbol']['name'] for item in graph['neighbors']
                             if item['direction'] == 'in' and item['relation'] == 'CALLS'],
                    declared=sorted({n['source'] for n in nodes if n['modality'] == 'declared'}),
                    indexed_decision=any(n.get('memory_id') == mid for n in nodes),
                    status=next(a['applicability'] for a in recall['applicability'] if a['id'] == mid),
                    recalled=mid in recall['selected'], withheld=mid in recall.get('withheld', []),
                    pack_contains_decision=decision in json.dumps(pack),
                    workspace=resume['workspace']['status'],
                    prior_summary=resume['handoff']['summary'],
                    pending=resume['handoff']['pending_steps'],
                    resume_includes_decision=mid in resume['context_pack']['memory_selected'])

    before = snapshot()
    write_source(5)
    after = snapshot()
    assert before['workspace'] == 'aligned' and after['workspace'] == 'dirty'
    assert before['status'] == 'current' and before['recalled'] and before['resume_includes_decision']
    assert after['status'] == 'stale' and after['withheld'] and not after['recalled']
    assert not after['pack_contains_decision'] and not after['resume_includes_decision']
    assert before['pending'] == after['pending'] == ['Test duplicate settlement']
    assert before['prior_summary'] == after['prior_summary'] == 'Current retry_limit is 3'
    for row, value in [(before, 3), (after, 5)]:
        assert row['callers'] == ['submit'] and row['declared']
        assert row['current_source'].endswith('{ ' + str(value) + ' }')
    return dict(before=before, after=after)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, default=Path('target/release/memora'))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        print(json.dumps(probe(args.binary.resolve(), Path(tmp).resolve()), indent=2))
