"""Exercise confirmed dependencies from a linked worktree over real CLI, MCP and hook."""
import json
import os
from pathlib import Path
import runpy
import sqlite3
import subprocess
import sys
import tempfile

probe = runpy.run_path(str(Path(__file__).resolve().parents[1] / "continuous/probe.py"))
git = probe["git"]


def run(root, binary):
    main = root / "main"
    linked = root / "linked"
    main.mkdir()
    git(main, "init", "-q")
    (main / "payment.py").write_text("from policy import days\ndef retry(): return days()\n")
    (main / "policy.py").write_text("def days(): return 7\n")
    git(main, "add", ".")
    git(main, "commit", "-qm", "payment")
    git(main, "worktree", "add", "-q", "--detach", linked, "HEAD")

    def cmd(repo):
        return [binary, "--db", root / "db", "--home", root, "--project", repo]

    def cli(repo, *args):
        return json.loads(subprocess.check_output([*cmd(repo), *map(str, args)], timeout=20))

    cli(main, "code-index")
    fact = "For payment retries in payment.py allow seven days."
    rule = "For payment retries in payment.py ask for independent review."
    for text in (rule, fact):
        key = cli(main, "store", text, "--kind", "decision", "--scope", "repository")
        cli(main, "review", key, "approve")
    cli(main, "locus", key, "--path", "payment.py", "--symbol", "retry")
    plan = cli(main, "dependencies", key)
    target, = plan["suggestions"]
    assert target["symbol_name"] == "days"
    cli(main, "dependencies", key, "--confirm", plan["revision"], "--select", target["stable_id"])
    os.environ["MEMORA_DEPENDENCY_SUGGESTIONS"] = "0"
    assert not cli(main, "dependencies", key)["suggestions"]
    with probe["stdio"](cmd(linked), "standard") as send:
        def check(stage, expect):
            texts = [
                cli(linked, "recall", "payment")["text"],
                json.loads(probe["recall"](send, {"task": "payment"}))["text"],
                subprocess.check_output([*cmd(linked), "hook", "pre-edit"],
                                        text=True, input='{"file":"payment.py"}', timeout=15),
            ]
            print(stage, [(fact in t, rule in t) for t in texts])
            assert all((fact in t) == expect and rule in t for t in texts), texts

        check("before", True)
        # Simulate a failed refresh while the previous index remains readable.
        with sqlite3.connect(root / "db") as db:
            for op in ("INSERT", "UPDATE", "DELETE"):
                db.execute(f"CREATE TRIGGER fail_{op} BEFORE {op} ON code_file "
                           "BEGIN SELECT RAISE(ABORT, 'index unavailable'); END")
            (linked / "policy.py").write_text("def days(): return 8\n")
            check("refresh_failed", False)
            for op in ("INSERT", "UPDATE", "DELETE"):
                db.execute(f"DROP TRIGGER fail_{op}")
        check("changed", False)
        assert fact in cli(main, "recall", "payment")["text"]
        git(linked, "restore", "policy.py")
        (linked / ".gitignore").write_text("policy.py\n")
        check("ignored", False)
        (linked / ".gitignore").unlink()
        check("restored", True)
        cli(main, "review", key, "revoke")
        check("revoked", False)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        run(Path(folder).resolve(), Path(sys.argv[1]).resolve())
