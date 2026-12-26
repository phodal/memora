"""Exercise the delivery paths for #249 without models or external services."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile

from probe import git, recall, stdio


def exercise(binary, base, split):
    git(base, "init", "-q", "main")
    git(base, "init", "-q", "unrelated")
    a, b, other = [base / name for name in ("main", "linked", "unrelated")]
    for repo in (a, other):
        git(repo, "remote", "add", "origin", "https://example.invalid/payment.git")
    (a / "pay.rs").write_text("fn retry() {}")
    git(a, "add", ".")
    git(a, "commit", "-qm", "initial")
    git(a, "worktree", "add", "--detach", "-q", b, "HEAD")
    writer = b if split else a

    def cmd(repo):
        return [binary, "--project", repo, "--home", base, "--db", base / "private.sqlite"]

    def cli(repo, *args):
        return json.loads(subprocess.check_output([*cmd(repo), *map(str, args)], timeout=20))

    def add(repo, text):
        return cli(repo, "store", text, "--kind", "constraint", "--scope", "repository")

    query = "payment retries"
    first = "In pay.rs preserve the idempotency key on payment retries."
    second = "In pay.rs generate a new idempotency key on payment retries."
    private = cli(a, "store", "pay.rs private marker")
    cli(a, "review", private, "approve")
    left = add(a, first)
    cli(a, "review", left, "approve")
    right = add(writer, second)
    assert cli(writer, "reconcile", "--pending", right)["matches"] == [
        {"approved": left, "relation": "possible_conflict"}]

    def check(repo, state, mcp, second=second, right=right):
        surfaces = [
            cli(repo, "recall", query)["text"],
            json.dumps(cli(repo, "context-pack", query)),
            json.loads(recall(mcp, {"task": query}))["text"],
            json.dumps(cli(repo, "task-context", query, "--sources", "approved_memory", "--lexical")),
            subprocess.check_output([*cmd(repo), "hook", "pre-edit"], text=True,
                                    input='{"file":"pay.rs"}', timeout=20)]
        for text in surfaces:
            if repo != a:
                assert "private marker" not in text
            if state == "blocked":
                assert "conflict" in text and f"#{left}" in text and f"#{right}" in text, text
                assert first not in text and second not in text, text
            elif state == "both":
                assert "conflict" not in text and first in text and second in text, text
            else:
                assert "conflict" not in text and second not in text, text
                assert (first in text) == (state == "one"), text

    with stdio(cmd(b), "standard") as send:
        check(b, "one", send)
        cli(writer, "review", right, "approve")
        check(b, "blocked", send)  # No sweep or MCP restart.
        for repo in (a, b):
            cli(repo, "lifecycle", "sweep")
            pair, = cli(repo, "reconcile")
            assert pair["relation"] == "possible_conflict"
            assert cli(repo, "reconcile") == [pair]
        check(b, "blocked", send)
        with stdio(cmd(a), "standard") as main:
            check(a, "blocked", main)
        with stdio(cmd(other), "standard") as foreign:
            check(other, "empty", foreign)
        cli(writer, "locus", right, "--path", "pay.rs")
        (b / "pay.rs").write_text("fn drifted() {}")
        check(b, "one", send)
        git(b, "restore", "pay.rs")
        check(b, "blocked", send)
        cli(writer, "review", right, "revoke")
        check(b, "one", send)
        assert cli(b, "reconcile") == []

        # Keep the same MCP process alive as each alternate claim enters and
        # leaves scope. Check both sides of the decision before any sweep.
        for change, relation in [
            ("use a fresh idempotency key", "possible_conflict"),
            ("generate a new trace ID", None),
            ("never generate a new idempotency key", None),
            ("use a fresh key only if the order is cancelled", "condition_change"),
        ]:
            alternative = f"In pay.rs {change} on payment retries."
            key = add(writer, alternative)
            expected = [{"approved": left, "relation": relation}] if relation else []
            assert cli(writer, "reconcile", "--pending", key)["matches"] == expected
            cli(writer, "review", key, "approve")
            state = "blocked" if relation == "possible_conflict" else "both"
            check(b, state, send, alternative, key)
            for repo in (a, b):
                cli(repo, "lifecycle", "sweep")
                pairs = cli(repo, "reconcile")
                assert [p["relation"] for p in pairs] == ([relation] if relation else []), pairs
            check(b, state, send, alternative, key)
            cli(writer, "review", key, "revoke")
            check(b, "one", send, alternative, key)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    for split in (False, True):
        with tempfile.TemporaryDirectory() as temp:
            exercise(args.binary.resolve(), Path(temp).resolve(), split)
    print("Conflict guards passed for CLI, context packs, persistent MCP, task context and pre-edit hooks")
