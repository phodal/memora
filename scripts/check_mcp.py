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
            for tool in [n for n in names if n.startswith("code.")]:
                names.remove(tool)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            subprocess.run(["git", "config", "user.email", "dev@example.com"], cwd=root, check=True)
            subprocess.run(["git", "config", "user.name", "dev"], cwd=root, check=True)
            (root / "lib.rs").write_text("fn project_marker() {}")
            subprocess.run(["git", "add", "lib.rs"], cwd=root, check=True)
            subprocess.run(["git", "commit", "-q", "-m", "marker"], cwd=root, check=True)
            cli("code-index")
            result = send("tools/call", {"name": "code.search", "arguments": {"query": "project_marker"}}, 3)
            hits = json.loads(result["content"][0]["text"])
            assert hits["hits"][0]["path"] == "lib.rs" and "history" not in hits
            defined = json.loads(send("tools/call", {"name": "code.def", "arguments": {"symbol": "project_marker"}}, 4)["content"][0]["text"])
            assert defined["definitions"][0]["name"] == "project_marker"
            symbols = send("tools/call", {"name": "code.symbols", "arguments": {}}, 5)["content"][0]["text"]
            assert "project_marker" in symbols
            health = json.loads(send("tools/call", {"name": "code.health", "arguments": {}}, 6)["content"][0]["text"])
            assert health["status"] in {"ok", "degraded"} and health["symbols"] >= 1
            capabilities = json.loads(send("tools/call", {"name": "code.capabilities", "arguments": {}}, 7)["content"][0]["text"])
            assert "rust" in capabilities["semantic_languages"]
            assert "go" in capabilities["semantic_languages"]
            for kind in ("CALLS", "IMPORTS", "USES_TYPE", "IMPLEMENTS", "READS_FIELD", "TESTS"):
                assert kind in capabilities["relation_types"], capabilities
        handoff_tools = {"session_handoff." + s for s in
                         ("create", "list", "get", "accept", "consume", "cancel",
                          "complete", "reject", "export", "import", "pull", "resume")}
        memory_tools = {"memory." + s for s in
                        ("list", "search", "recall", "explain", "store", "update", "supersede")}
        assert names == memory_tools | handoff_tools
        seq = 2

        def call(name, expect_error=False, **args):
            nonlocal seq
            seq += 1
            result = send("tools/call", {"name": "memory." + name, "arguments": args}, seq)
            assert bool(result.get("isError")) == expect_error, result
            if not expect_error:
                return json.loads(result["content"][0]["text"])

        def handoff(name, expect_error=False, **args):
            nonlocal seq
            seq += 1
            result = send("tools/call", {"name": "session_handoff." + name, "arguments": args}, seq)
            assert bool(result.get("isError")) == expect_error, result
            if not expect_error:
                return json.loads(result["content"][0]["text"])

        return proc, call, handoff, send

    enabled, _, _, _ = client("project", code=True)
    enabled.stdin.close()
    assert enabled.wait(timeout=5) == 0
    writer, write, write_handoff, _ = client("writer")
    reader, read, read_handoff, read_send = client("reader")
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
        created = write_handoff(
            "create",
            source_session_id="cloud-session",
            source_agent_id="cursor",
            source_runtime="cursor-cloud",
            objective="Resume the review inbox",
            summary="Inbox filters are drafted",
            pending_steps=["Add empty-state copy"],
            changed_files=["src/mcp.rs"],
            source_sequence=3,
            idempotency_key="mcp-handoff-1",
        )
        assert created["status"] == "open"
        listed = read_handoff("list")
        assert listed[0]["id"] == created["id"]
        fetched = read_handoff("get", id=str(created["id"]))
        assert fetched["objective"] == "Resume the review inbox"
        templates = read_send("resources/templates/list", {}, 100)
        template_uris = {item["uriTemplate"] for item in templates["resourceTemplates"]}
        assert "handoff://{id}" in template_uris
        resumed = read_handoff("resume", id=str(created["id"]))
        resource = read_send(
            "resources/read",
            {"uri": f"handoff://{created['portable_id']}"},
            101,
        )
        assert "Resume the review inbox" in resource["contents"][0]["text"]
        summary_resource = read_send(
            "resources/read",
            {"uri": f"session://{created['portable_id']}/summary"},
            102,
        )
        assert json.loads(summary_resource["contents"][0]["text"])["handoff_id"] == created["portable_id"]
        write_handoff("create", True, source_session_id="cloud-session", source_agent_id="cursor",
                      objective="Resume the review inbox", summary="Authorization: Bearer abc",
                      source_sequence=3)
        write_handoff("create", True, source_session_id="cloud-session", source_agent_id="cursor",
                      objective="Resume the review inbox", summary="Inbox filters are drafted",
                      changed_files=["../secret"], source_sequence=4)
    finally:
        for proc in (writer, reader):
            proc.stdin.close()
            assert proc.wait(timeout=5) == 0


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        run(sys.argv[1] if len(sys.argv) > 1 else "target/debug/memora", pathlib.Path(folder),
            sys.argv[2] if len(sys.argv) > 2 else None)
    print("Default memory and handoff tools, opt-in code search, review and revocation passed")
