"""Exercise the compiled stdio server in an isolated, synthetic project."""
import json
import pathlib
import subprocess
import sys
import tempfile


def run(binary, root, server=None):
    base = [binary, "--db", str(root / "test.db"), "--project", str(root)]
    def cli(*args):
        return json.loads(subprocess.check_output([*base, *map(str, args)]))

    def client(agent, code=False):
        proc = subprocess.Popen([server or binary, *base[1:], "mcp", "--agent", agent, *(["--code"] if code else [])], stdin=subprocess.PIPE,
                                stdout=subprocess.PIPE, text=True)

        def send(method, params, seq=None):
            msg = {"jsonrpc": "2.0", "method": method, "params": params}
            if seq is not None:
                msg["id"] = seq
            proc.stdin.write(json.dumps(msg) + "\n")
            proc.stdin.flush()
            if seq is not None:
                reply = json.loads(proc.stdout.readline())
                assert reply["id"] == seq and "result" in reply, reply
                return reply["result"]

        send("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                            "clientInfo": {"name": agent, "version": "1"}}, 1)
        send("notifications/initialized", {})
        names = {t["name"] for t in send("tools/list", {}, 2)["tools"]}
        if code:
            names.remove("code.search")
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            (root / "lib.rs").write_text("fn project_marker() {}")
            subprocess.run(["git", "add", "lib.rs"], cwd=root, check=True)
            cli("code-index")
            result = send("tools/call", {"name": "code.search", "arguments": {"query": "project_marker"}}, 3)
            hits = json.loads(result["content"][0]["text"])
            assert hits["hits"][0]["path"] == "lib.rs" and "history" not in hits
        assert names == ({"memory." + s for s in
                          ("list", "search", "recall", "explain", "store", "update", "supersede")}
                         | {"session_handoff." + s for s in
                            ("create", "list", "get", "accept", "consume")})
        seq = 2

        def call(name, expect_error=False, **args):
            nonlocal seq
            seq += 1
            result = send("tools/call", {"name": "memory." + name, "arguments": args}, seq)
            assert bool(result.get("isError")) == expect_error, result
            if not expect_error:
                return json.loads(result["content"][0]["text"])

        def raw(name, arguments, expect_error=False):
            nonlocal seq
            seq += 1
            result = send("tools/call", {"name": name, "arguments": arguments}, seq)
            assert bool(result.get("isError")) == expect_error, result
            if not expect_error:
                return json.loads(result["content"][0]["text"])

        return proc, call, raw

    enabled, _, _ = client("project", code=True)
    enabled.stdin.close()
    assert enabled.wait(timeout=5) == 0
    writer, write, write_raw = client("writer")
    reader, read, _ = client("reader")
    try:
        first = write("store", kind="decision", topic="cache", content="Cache uses oak")
        assert read("list") == []
        read("explain", True, id=first)
        assert cli("review", first, "approve") == "active"
        assert read("search", query="oak")[0]["id"] == first
        explanation = read("explain", id=first)
        assert explanation["agents"] == ["writer"] and str(root) not in json.dumps(explanation)
        candidate = write("update", id=first, content="Cache uses pine")
        assert read("recall", task="Cache")["selected"] == [first]
        cli("review", candidate, "reject")
        current = write("supersede", replaces=first, content="Cache uses birch", kind="decision")
        cli("review", current, "approve")
        assert read("recall", task="Cache")["selected"] == [current]
        read("explain", True, id=first)
        cli("review", current, "revoke")
        assert read("list") == []
        rule = write("store", kind="decision", content="src/store.rs owns MemoryStore")
        hints = dict(task="lookup", files=["src/store.rs"])
        assert read("recall", **hints)["selected"] == []
        cli("review", rule, "approve")
        result = read("recall", **hints)
        assert set(result) == {"text", "selected", "over_budget", "bytes"}
        assert result["selected"] == [rule]
        assert read("recall", task="lookup", symbols=["MemoryStore"])["selected"] == [rule]
        assert read("recall", task="lookup", files=["src/other.rs"], symbols=["Store"])["selected"] == []
        read("recall", True, include_pending=True, **hints)
        cli("review", rule, "revoke")
        assert read("recall", **hints)["selected"] == []

        handoff = write_raw("session_handoff.create", {
            "source_session_id": "source-session",
            "source_agent_id": "writer",
            "allowed_agent_ids": ["reader"],
            "required_capabilities": ["memory"],
            "objective": "Continue the cache task",
            "summary": "The source session completed the first pass",
            "decisions": ["Keep the existing cache key"],
            "pending_steps": ["Run the integration test"],
            "blockers": [],
            "changed_files": ["src/cache.rs"],
            "artifact_refs": ["report://cache"],
            "source_sequence": 3,
            "source_checkpoint": "checkpoint-1",
            "idempotency_key": "check-mcp-handoff",
        })
        assert handoff["status"] == "open"
        accepted = write_raw("session_handoff.accept", {
            "id": handoff["id"],
            "actor": "reader",
            "successor_session_id": "successor-session",
        })
        assert accepted["status"] == "accepted"
        consumed = write_raw("session_handoff.consume", {
            "id": handoff["id"],
            "successor_session_id": "successor-session",
        })
        assert consumed["status"] == "consumed"
    finally:
        for proc in (writer, reader):
            proc.stdin.close()
            assert proc.wait(timeout=5) == 0


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        run(sys.argv[1] if len(sys.argv) > 1 else "target/debug/memora", pathlib.Path(folder),
            sys.argv[2] if len(sys.argv) > 2 else None)
    print("Default memory tools, opt-in code search, review and revocation passed")
