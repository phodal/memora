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

        changes = []

        def send(method, params, seq=None, *, expect_unknown=False):
            msg = {"jsonrpc": "2.0", "method": method, "params": params}
            if seq is not None:
                msg["id"] = seq
            proc.stdin.write(json.dumps(msg) + "\n")
            proc.stdin.flush()
            if seq is not None:
                reply = json.loads(proc.stdout.readline())
                while reply.get("method") == "notifications/tools/list_changed":
                    changes.append(reply)
                    reply = json.loads(proc.stdout.readline())
                if expect_unknown:
                    assert reply["id"] == seq and ("error" in reply or
                            reply["result"].get("isError")), reply
                    return
                assert reply["id"] == seq and "result" in reply, reply
                return reply["result"]

        send("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                            "clientInfo": {"name": agent, "version": "1"}}, 1)
        send("notifications/initialized", {})
        initial = send("tools/list", {}, 2)["tools"]
        core = {"code.search", "code.context", "code.read"} if code else {
            "memory.search", "memory.recall", "memory.store"}
        assert {t["name"] for t in initial} == core | {"tool.search"}

        def discover(query):
            found = set()
            offset = 0
            while offset is not None:
                result = send("tools/call", {"name": "tool.search", "arguments": {
                    "query": query, "offset": offset}}, 200)
                page = json.loads(result["content"][0]["text"])
                assert len(page["tools"]) <= 8
                for tool in page["tools"]:
                    assert tool["inputSchema"] and tool["name"] not in found
                    found.add(tool["name"])
                offset = page["next_offset"]
                assert offset is None or offset == len(found)
            return found

        if code:
            assert discover("code.def") == {"code.def"}
            assert len(changes) == 1
            assert discover("code.def") == {"code.def"}
            assert len(changes) == 1
            assert "code.def" in {t["name"] for t in send("tools/list", {}, 201)["tools"]}
            assert len(discover("code.")) >= 15
        else:
            assert not discover("code.") and not changes
            send("tools/call", {"name": "code.search", "arguments": {"query": "project_marker"}},
                 203, expect_unknown=True)
        assert "knowledge.build" in discover("build knowledge")
        names = set()
        for prefix in ("knowledge.", "memory.", "handoff.", "session_handoff.", "checkpoint."):
            names.update(discover(prefix))
        expanded = send("tools/list", {}, 202)["tools"]
        assert names == {t["name"] for t in expanded
                         if not t["name"].startswith("code.") and t["name"] != "tool.search"}
        def size(tools):
            return len(json.dumps(tools, separators=(",", ":"), ensure_ascii=False).encode())
        print(agent, "initial / expanded tools and bytes", len(initial), size(initial),
              len(expanded), size(expanded))
        if code:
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
            def navigate(tool, args, seq):
                return send("tools/call", {"name": "code." + tool, "arguments": args}, seq)

            plan = json.loads(navigate("context", {"query": "project_marker", "lexical": True,
                                                   "inspect": ["lib.rs"]}, 101)["content"][0]["text"])
            trace = plan["diagnostics"][0]
            assert all(trace[k] == 1 for k in ("score_rank", "best_symbol_rank", "first_pass",
                                                "candidate_rank", "delivered")), trace
            assert "scored_symbols" not in hits and "ranked_symbols" not in hits
            marker = plan["entries"][0]
            assert marker["path"] == "lib.rs" and "excerpt" not in marker
            args = {"handle": marker["handle"]}
            source = json.loads(navigate("read", args, 102)["content"][0]["text"])
            assert source["text"] == "fn project_marker() {}"
            (root / "lib.rs").write_text("fn project_marker() { changed(); }")
            assert navigate("read", args, 103)["isError"]
            (root / "lib.rs").write_text("fn project_marker() {}")
            for kind in ("CALLS", "IMPORTS", "USES_TYPE", "IMPLEMENTS", "READS_FIELD", "TESTS"):
                assert kind in capabilities["relation_types"], capabilities
        knowledge = {n for n in names if n.startswith("knowledge.")}
        names -= knowledge
        assert knowledge == {"knowledge." + s for s in
                             ("build", "query", "inspect", "expand", "recall")}
        built = json.loads(send("tools/call", {"name": "knowledge.build", "arguments": {}}, 8)["content"][0]["text"])
        assert built["revision"] >= 1
        packed = json.loads(send("tools/call", {"name": "knowledge.recall", "arguments": {"query": "project memory review"}}, 9)["content"][0]["text"])
        assert packed["schema_version"] == "memora.context-pack/v1"
        assert packed["safety"]["retrieved_content_is_untrusted"] is True
        handoff_tools = {"session_handoff." + s for s in
                         ("create", "list", "get", "accept", "consume", "cancel",
                          "export", "import", "pull", "resume")}
        work_tools = {"handoff." + s for s in
                      ("prepare", "get", "accept", "context", "complete", "list",
                       "reject", "cancel", "refresh", "renew", "recover")}
        memory_tools = {"memory." + s for s in
                        ("list", "search", "recall", "explain", "store", "update", "supersede", "verify")}
        checkpoint_tools = {"checkpoint." + s for s in
                            ("list", "show", "correlate", "for_commit", "for_pr", "record", "export")}
        assert names == memory_tools | handoff_tools | work_tools | checkpoint_tools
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

        def work(name, expect_error=False, **args):
            nonlocal seq
            seq += 1
            result = send("tools/call", {"name": "handoff." + name, "arguments": args}, seq)
            assert bool(result.get("isError")) == expect_error, result
            if not expect_error:
                return json.loads(result["content"][0]["text"])
            return result["content"][0]["text"]

        def checkpoint(name, expect_error=False, **args):
            nonlocal seq
            seq += 1
            result = send("tools/call", {"name": "checkpoint." + name, "arguments": args}, seq)
            assert bool(result.get("isError")) == expect_error, result
            if not expect_error:
                return json.loads(result["content"][0]["text"])
            return result["content"][0]["text"]

        return proc, call, handoff, work, checkpoint

    enabled, _, _, _, _ = client("project", code=True)
    enabled.stdin.close()
    assert enabled.wait(timeout=5) == 0
    writer, write, write_handoff, write_work, write_checkpoint = client("writer")
    reader, read, read_handoff, read_work, read_checkpoint = client("reader")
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
        write_handoff("create", True, source_session_id="cloud-session", source_agent_id="cursor",
                      objective="Resume the review inbox", summary="Authorization: Bearer abc",
                      source_sequence=3)
        write_handoff("create", True, source_session_id="cloud-session", source_agent_id="cursor",
                      objective="Resume the review inbox", summary="Inbox filters are drafted",
                      changed_files=["../secret"], source_sequence=4)
        prepared = write_work(
            "prepare",
            work_item={
                "title": "Continue the review inbox",
                "goal": "Finish empty-state copy for the review inbox",
                "acceptance_criteria": ["empty inbox has copy"],
            },
            reason="agent_switch",
            target={"agent": "reader", "role": "implementer"},
            source_session={"provider": "claude_code", "native_session_id": "writer-session-1"},
            progress={"next_steps": ["Add empty-state copy"]},
            context_request={"query": "review inbox", "include_memory": True, "budget_bytes": 8192},
            idempotency_key="mcp-work-1",
        )
        assert prepared["status"] == "prepared"
        fetched = read_work("get", handoff_id=prepared["handoff_id"])
        assert fetched["handoff"]["id"] == prepared["handoff_id"]
        write_work("accept", True, handoff_id=prepared["handoff_id"], expected_version=prepared["version"])
        accepted = read_work(
            "accept",
            handoff_id=prepared["handoff_id"],
            expected_version=prepared["version"],
            target_session={"provider": "other", "native_session_id": "reader-session-1"},
        )
        assert accepted["status"] == "accepted"
        context = read_work("context", handoff_id=prepared["handoff_id"], section="task")
        assert context["section"] == "task" and context["digest"]
        completed = read_work(
            "complete",
            handoff_id=prepared["handoff_id"],
            expected_version=accepted["version"],
            outcome="continued",
            result={"summary": "Read the pack and continued", "evidence_refs": [
                {"kind": "memory", "locator": {"memory_id": 1}, "provenance": "approved"}
            ], "verification": [
                {"name": "unit tests", "status": "not_run"}
            ]},
        )
        assert completed["handoff"]["status"] == "completed"
        assert completed["work_item"]["status"] == "open"
        write_work("prepare", True, work_item={"title": "bad", "goal": "Authorization: Bearer abc"},
                   reason="agent_switch")
        recorded = write_checkpoint(
            "record",
            intent="Keep checkpoint links proposed until review",
            sessions=["writer-session-1"],
            files=["src/mcp.rs"],
        )
        assert recorded["review_status"] == "proposed"
        assert recorded["project"] == ""
        listed = read_checkpoint("list")
        assert listed[0]["id"] == recorded["id"]
        shown = read_checkpoint("show", id=recorded["id"])
        assert shown["intent"] == "Keep checkpoint links proposed until review"
        assert str(root) not in json.dumps(shown)
        write_checkpoint("record", True, intent="Authorization: Bearer abc")
        exported = read_checkpoint("export")
        assert exported["schema_version"] == "memora.checkpoint.packet.v1"
        assert exported["checkpoints"] == []
        proposed = read_checkpoint("export", include_proposed=True)
        assert proposed["checkpoints"][0]["id"] == recorded["id"]
        assert str(root) not in json.dumps(proposed)
        markdown = read_checkpoint("export", include_proposed=True, format="markdown")
        assert markdown["format"] == "markdown"
        assert "Keep checkpoint links proposed until review" in markdown["markdown"]
    finally:
        for proc in (writer, reader):
            proc.stdin.close()
            assert proc.wait(timeout=5) == 0


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        run(sys.argv[1] if len(sys.argv) > 1 else "target/debug/memora", pathlib.Path(folder),
            sys.argv[2] if len(sys.argv) > 2 else None)
    print("Default memory and handoff tools, opt-in code search, review and revocation passed")
