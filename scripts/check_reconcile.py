"""Offline CLI contract check. The loopback stub is not a model quality test."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import subprocess
import sys
import tempfile
from threading import Thread


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def respond(self, data):
        payload = json.dumps(data).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self):
        assert self.path == "/v1/models"
        self.respond({"data": [{"id": "fixture"}]})

    def do_POST(self):
        assert self.path == "/v1/chat/completions"
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        evidence = json.loads(request["messages"][1]["content"])
        self.server.inputs.append(evidence)
        action = "insufficient" if len(evidence) == 2 else "retain_both"
        citations = [{"source": k, "quote": evidence[k]} for k in ["left", "right"]]
        revision = ""
        if self.server.case == "fabricated":
            citations[0]["quote"] = "a fabricated quote"
        if self.server.case in ("invented", "grounded"):
            action = "review_revision"
            revision = evidence["right"]
            if self.server.case == "invented":
                revision += " Unless the network is offline."
            if len(evidence) > 2:
                citations.append({"source": "worktree:pay.rs", "quote": evidence["worktree:pay.rs"]})
        if self.server.case in ("retire", "race") and "worktree:pay.rs" in evidence:
            if self.server.case == "race":
                # Stage retain_both while the first caller is still generating retirement.
                self.server.case = "ok"
                self.server.winner = self.server.compete()
            action = "review_retirement"
            citations.append({"source": "worktree:pay.rs", "quote": evidence["worktree:pay.rs"]})
        if self.server.case == "loss":
            action = "review_revision"
            revision = "Generate a new key."
        reply = dict(action=action, citations=citations, explanation="check conditions", revision=revision)
        self.respond({"choices": [{"finish_reason": "stop", "message": {"content": json.dumps(reply)}}]})


def run(binary, root, server):
    def git(*args):
        subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                        "-c", "commit.gpgsign=false", *args], cwd=root, check=True)

    def cli(*args):
        proc = subprocess.run([binary, "--db", root / "db.sqlite", "--project", root, "--home", root,
                               *map(str, args)], capture_output=True, text=True, timeout=10)
        assert not proc.returncode, proc.stderr
        return json.loads(proc.stdout)

    git("init", "-q")
    (root / "pay.rs").write_text("fn payment(key: String) -> String { key }")
    large = root / "large.rs"
    large.write_text("// header\n" * 512 + "fn rules() {}")
    git("add", "pay.rs", "large.rs")
    git("commit", "-qm", "add payment")
    a = cli("store", "Preserve the idempotency key on payment retries.")
    b = cli("store", "Only generate a new idempotency key on payment retries if the order is closed.")
    for key in [a, b]:
        cli("review", key, "approve")
    cli("locus", a, "--path", "pay.rs")
    pair, = cli("reconcile")
    assert pair["relation"] == "condition_change", pair
    inspect = ("reconcile", "--inspect", pair["id"])
    assert "preview" not in cli(*inspect)
    args = (*inspect, "--chat-port", server.server_port)
    server.inputs = []
    server.case = "ok"
    preview = cli(*args)["preview"]
    assert preview["stages"] == ["claims", "code"] and not preview["applied"], preview
    assert set(server.inputs[0]) == {"left", "right"}
    assert "worktree:pay.rs" in server.inputs[1]
    server.case = "invented"
    advice = cli(*args)["preview"]["advice"]
    assert advice["action"] == "insufficient" and not advice["revision"], advice
    server.case = "grounded"
    preview = cli(*args)["preview"]
    assert preview["stages"] == ["claims", "code"]
    assert preview["advice"]["action"] == "review_revision" and not preview["applied"]
    for server.case, reason in [("fabricated", "citation is not supported"), ("loss", "omits a condition")]:
        advice = cli(*args)["preview"]["advice"]
        assert advice["action"] == "insufficient" and reason in advice["explanation"], advice
        assert not advice["revision"] and not advice["citations"]
    assert all(cli("explain", key)["memory"]["state"] == "active" for key in [a, b])
    assert cli("inbox") == []
    server.case = "grounded"
    stage = (*args, "--stage-for", a)
    suggested = cli(*stage)["suggestion"]
    assert cli("reconcile", "--suggestions")[0]["state"] == "pending"
    assert cli("reconcile", "--reject-suggestion", suggested)["state"] == "rejected"
    calls = len(server.inputs)
    assert cli(*stage)["state"] == "rejected" and len(server.inputs) == calls
    path = root / "pay.rs"
    path.write_text(path.read_text() + "\n// clarified")
    cli("locus", a, "--path", "pay.rs")
    fresh = cli(*stage)["suggestion"]
    assert fresh != suggested
    path.write_text(path.read_text() + "\n// changed again")
    assert cli("reconcile", "--suggestions")[0]["state"] == "stale"
    bad = subprocess.run([binary, "--db", root / "db.sqlite", "--project", root, "--home", root,
                          "reconcile", "--approve-suggestion", str(fresh)], capture_output=True)
    assert bad.returncode and cli("explain", a)["memory"]["state"] == "active"
    cli("locus", a, "--path", "pay.rs")
    cli("locus", a, "--path", "large.rs")
    pre_rebind = cli(*stage)["suggestion"]
    large.write_text(large.read_text() + "\n// new revision")
    cli("locus", a, "--path", "large.rs")
    staged = {r["suggestion"]: r for r in cli("reconcile", "--suggestions")}
    assert staged[pre_rebind]["state"] == "stale"
    final = cli(*stage)["suggestion"]
    assert final != pre_rebind
    approved = cli("reconcile", "--approve-suggestion", final)
    assert cli("explain", approved["memory"])["memory"]["replaces"] == a
    assert cli("explain", a)["memory"]["state"] == "superseded"
    assert "Preserve the idempotency" not in cli("recall", "payment retries")["text"]


def check_owner(binary, root, server, case):
    # Separate locally trusted Git roots, shared DB, no access to owner source rows.
    a, b = root / "owner", root / "linked"
    def git(*args):
        subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                        "-c", "commit.gpgsign=false", *args], cwd=root, check=True)

    def cli(repo, *args, denied=False):
        proc = subprocess.run([binary, "--db", root / "db.sqlite", "--project", repo,
                               "--home", root, *map(str, args)], capture_output=True, text=True,
                              timeout=15)
        if denied:
            assert proc.returncode, proc.stdout
            return
        assert not proc.returncode, proc.stderr
        return json.loads(proc.stdout)

    git("init", "-q", "owner")
    (a / "pay.rs").write_text("fn retry(key: String) -> String { key }")
    git("-C", "owner", "add", "pay.rs")
    git("-C", "owner", "commit", "-qm", "pay")
    git("-C", "owner", "worktree", "add", "-q", "--detach", "../linked", "HEAD")
    for repo, claim in [(a, "Preserve the idempotency key on payment retries."),
                        (b, "Generate a new idempotency key on payment retries.")]:
        key = cli(repo, "store", claim, "--scope", "repository")
        cli(repo, "review", key, "approve")
    cli(a, "locus", 1, "--path", "pay.rs")
    pair, = cli(a, "reconcile")
    args = ("reconcile", "--inspect", pair["id"], "--chat-port", server.server_port, "--stage-for")
    server.case = case
    before = len(server.inputs)
    cli(a, *args, 2, denied=True)
    assert len(server.inputs) == before
    if case == "race":
        server.compete = lambda: cli(a, *args, 1)
        loser = cli(a, *args, 1)
        del server.compete
        assert loser == server.winner == cli(a, *args, 1)
        assert loser["advice"]["action"] == "retain_both"
        suggestion = loser["suggestion"]
    else:
        suggestion = cli(a, *args, 1)["suggestion"]
    assert cli(b, "reconcile", "--suggestions") == []
    cli(b, "reconcile", "--approve-suggestion", suggestion, denied=True)
    for repo in (a, b):
        assert "conflict" in cli(repo, "recall", "payment retries")["text"]
    result = cli(a, "reconcile", "--approve-suggestion", suggestion)["memory"]
    cli(a, "reconcile", "--approve-suggestion", suggestion, denied=True)
    local = cli(a, "recall", "payment retries")["text"]
    linked = cli(b, "recall", "payment retries")["text"]
    if case in ("ok", "race"):
        # Deciding that two rules can coexist only affects this worktree.
        assert result is None and "Preserve" in local and "Generate" in local, local
        assert "conflict" in linked and "Generate" not in linked, linked
        return
    for text in [local, linked]:
        assert "Preserve" not in text and "Generate" in text and "conflict" not in text, text
    if case == "retire":
        assert result == 1 and cli(a, "explain", 1)["memory"]["state"] == "revoked"
    else:
        assert cli(b, "explain", result)["evidence"] == []
        assert cli(a, "explain", 1)["memory"]["state"] == "superseded"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            binary = sys.argv[1] if len(sys.argv) > 1 else "target/debug/memora"
            run(binary, Path(tmp), server)
            for case in ("grounded", "ok", "retire", "race"):
                with tempfile.TemporaryDirectory() as extra:
                    check_owner(binary, Path(extra), server, case)
        finally:
            server.shutdown()
            thread.join()
    print("Local comparison preview, evidence escalation and invalid output rejection passed")
