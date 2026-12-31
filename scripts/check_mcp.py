"""Exercise the compiled stdio server in an isolated, synthetic project."""
import json
import os
import pathlib
import subprocess
import sys
import tempfile


def run(binary, root, server=None):
    base = [binary, "--db", str(root / "test.db"), "--project", str(root)]
    def cli(*args):
        return json.loads(subprocess.check_output([*base, *map(str, args)]))

    for target in ("tool.search", "memory.store", "code.def", "code.history", "session.convert",
                   "knowledge.build", "code.*", "missing"):
        mode = [] if target == "code.def" else ["--code"]
        refused = subprocess.run([server or binary, *base[1:], "mcp", *mode, "--allow-tool-call", target],
                                 input="", capture_output=True, text=True, timeout=5)
        assert refused.returncode != 0 and "unsupported --allow-tool-call" in refused.stderr, refused

    for name in ("code.def", "graph.path", "missing", "memory.*"):
        refused = subprocess.run([server or binary, *base[1:], "mcp", "--pin-tool", name],
                                 input="", capture_output=True, text=True, timeout=5)
        assert refused.returncode and "unknown --pin-tool" in refused.stderr, refused

    for flags in (["--tool-min-cosine", "0.7"], ["--tool-min-cosine", "1.1", "--tool-embedding-port", "42"],
                  ["--tool-rerank-port", "42"], ["--tool-rerank-model", "fixture"],
                  ["--tool-rerank-port", "0", "--tool-rerank-model", "fixture"],
                  ["--tool-rerank-port", "42", "--tool-rerank-model", "fixture", "--tool-expansion-only"],
                  ["--tool-expansion-only"], ["--tool-expansion-model", "unknown"], ["--tool-rrf"], ["--tool-task-tokens", "30"], ["--tool-group", "code"], ["--tool-task", " "],
                  ["--tool-task", "测" * 86], ["--tool-embedding-port", "0"]):
        refused = subprocess.run([server or binary, *base[1:], "mcp", *flags],
                                 input="", capture_output=True, text=True, timeout=5)
        assert refused.returncode and flags[0] in refused.stderr, refused

    for flags in (["--tool-expansion-only"], ["--code"], ["--pin-tool", "memory.list"], ["--allow-tool-call", "code.def"]):
        refused = subprocess.run([server or binary, *base[1:], "mcp", "--code-only", *flags],
                                 input="", capture_output=True, text=True, timeout=5)
        assert refused.returncode and "--code-only" in refused.stderr, refused

    for flags in (["--code"], ["--context-only"], ["--code-only"], ["--pin-tool", "memory.search"],
                  ["--allow-tool-call", "memory.list"], ["--tool-task", "example"]):
        refused = subprocess.run([server or binary, *base[1:], "mcp", "--recall-only", *flags],
                                 input="", capture_output=True, text=True, timeout=5)
        assert refused.returncode and "--recall-only" in refused.stderr, refused

    def configured(flags, check, project_base=base, trace=None):
        env = dict(os.environ, MEMORA_TASK_TRACE="0", MEMORA_TASK_EVIDENCE_TRACE="1") if trace else None
        proc = subprocess.Popen([server or binary, *project_base[1:], "mcp", *flags],
                                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=trace,
                                env=env, text=True)
        def send(method, **params):
            msg = dict(jsonrpc="2.0", method=method, params=params)
            if not method.startswith("notifications/"):
                msg["id"] = 1
            proc.stdin.write(json.dumps(msg) + "\n")
            proc.stdin.flush()
            while "id" in msg:
                reply = json.loads(proc.stdout.readline())
                if "id" in reply:
                    return reply.get("result", reply.get("error"))
        try:
            send("initialize", protocolVersion="2025-06-18", capabilities={},
                 clientInfo={"name": "discovery", "version": "1"})
            send("notifications/initialized")
            def catalog():
                return {t["name"]: t["inputSchema"] for t in send("tools/list")["tools"]}
            def call(name, **args):
                return send("tools/call", name=name, arguments=args)
            def find(query, **extra):
                page = json.loads(call("tool.search", query=query, **extra)["content"][0]["text"])
                return [t["name"] for t in page["tools"]]
            check(catalog, call, find)
        finally:
            proc.stdin.close()
            assert proc.wait(timeout=5) == 0

    def recall_only(catalog, call, find):
        assert set(catalog()) == {"memory.recall"}
        assert "bytes" in catalog()["memory.recall"]["properties"]["budget"]["description"]
        for name, args in [("tool.search", {"query": "memory"}),
                           ("memory.search", {"query": "review"}),
                           ("memory.store", {"content": "no write", "kind": "decision"})]:
            denied = call(name, **args)
            assert "code" in denied or denied.get("isError"), denied
        assert set(catalog()) == {"memory.recall"}
        result = call("memory.recall", task="review")
        assert not result.get("isError")
        empty = json.loads(result["content"][0]["text"])
        assert empty["text"] == "" and "follow_up" in empty
        tiny = call("memory.recall", task="review", budget=1)
        assert "follow_up" not in json.loads(tiny["content"][0]["text"])

    configured(["--recall-only"], recall_only)

    def ordinary_miss(catalog, call, find):
        result = json.loads(call("memory.recall", task="review")["content"][0]["text"])
        assert result["text"] == "" and "follow_up" not in result

    configured([], ordinary_miss)

    with tempfile.TemporaryDirectory() as tmp:
        args = [binary, "--db", str(pathlib.Path(tmp) / "test.db"), "--project", tmp]
        saved = json.loads(subprocess.check_output([*args, "store", "Refunds require sandbox approval"]))
        subprocess.check_output([*args, "review", str(saved), "approve"])
        subprocess.check_output([*args, "store", "Refunds pending only"])
        cli_task = json.loads(subprocess.check_output([
            *args, "task-context", "Refunds", "--sources", "approved_memory", "--lexical"]))
        assert cli_task.get("head") is None and len(cli_task["evidence"]) == 1, cli_task

        def lean_recall(catalog, call, find):
            assert set(catalog()["memory.recall"]["properties"]) == {"task"}
            result = call("memory.recall", task="Refunds")
            assert "sandbox approval" in result["content"][0]["text"]
            assert call("memory.recall", task="Refunds", shared="true")["isError"]

        configured(["--tool-profile", "lean"], lean_recall, args)

        def recall_hit(catalog, call, find):
            result = json.loads(call("memory.recall", task="Refunds")["content"][0]["text"])
            assert "sandbox approval" in result["text"] and "follow_up" not in result

        configured(["--recall-only"], recall_hit, args)

        def memory_only(catalog, call, find):
            result = call("code.task", query="Refunds", sources=["approved_memory"], lexical=True)
            assert not result.get("isError"), result
            task = json.loads(result["content"][0]["text"])
            assert task.get("head") is None and task["evidence"] == cli_task["evidence"], task
            assert call("code.task", query="Refunds", sources=["code"])["isError"]

        configured(["--code", "--pin-tool", "code.task"], memory_only, args)

    # Keep the same stdio process across approval, worktree drift and revoke.
    with tempfile.TemporaryDirectory() as tmp:
        base_dir = pathlib.Path(tmp)
        main = base_dir / "main"
        linked = base_dir / "linked"

        def git_scope(repo, *args):
            subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                            "-c", "commit.gpgsign=false", *args], cwd=repo, check=True)

        git_scope(base_dir, "init", "-q", "main")
        (main / "pay.rs").write_text("fn pay() {}")
        git_scope(main, "add", ".")
        git_scope(main, "commit", "-qm", "pay")
        git_scope(main, "worktree", "add", "-q", "--detach", str(linked), "HEAD")
        db_args = [binary, "--db", str(base_dir / "db.sqlite"), "--home", tmp, "--project"]

        def author(*args):
            return json.loads(subprocess.check_output([*db_args, str(main), *map(str, args)]))

        rule = "payment retries use pay.rs"
        shared = author("store", rule, "--scope", "repository")
        private = author("store", "payment private rule")
        author("review", private, "approve")

        def linked_recall(catalog, call, find):
            def check(expected):
                for name, query in [("memory.recall", dict(task="payment")),
                                    ("code.task", dict(query="payment", sources=["approved_memory"], lexical=True))]:
                    result = call(name, **query)
                    assert not result.get("isError"), result
                    wire = result["content"][0]["text"]
                    assert "private rule" not in wire and (rule in wire) == expected, (name, wire)

            check(False)
            author("review", shared, "approve")
            check(True)
            author("locus", shared, "--path", "pay.rs")
            (linked / "pay.rs").write_text("fn refund() {}")
            check(False)
            git_scope(linked, "restore", "pay.rs")
            check(True)
            author("review", shared, "revoke")
            check(False)
            # A group grant is bound to a logical project and one host channel.
            revision = author("shared", "propose", "review retries together", "--topic", "payments",
                              "--group", "restricted-team", "--when", "payment", "--support", private)
            author("shared", "review", revision, "approve")
            author("shared", "join", "restricted-team", main)
            author("shared", "grant", revision, main, "cli")

            def shared_recall(expected, **options):
                result = call("memory.recall", task="payment", **options)
                assert not result.get("isError"), result
                wire = result["content"][0]["text"]
                assert ("review retries together" in wire) == expected, wire
                assert "private rule" not in wire and "restricted-team" not in wire, wire

            shared_recall(False, shared=True)
            author("shared", "grant", revision, main, "mcp")
            shared_recall(False)
            shared_recall(True, shared=True)
            author("shared", "withdraw", revision, main, "mcp")
            shared_recall(False, shared=True)

        configured(["--code", "--pin-tool", "code.task"], linked_recall, [*db_args, str(linked)])

    def preloaded(catalog, call, find):
        initial = catalog()
        assert 5 <= len(initial) <= 7 and "memory.list" in initial
        assert "call" in initial["tool.search"]["properties"]
        compact = json.loads(call("tool.search", query="memory.explain")["content"][0]["text"])
        assert "参与" not in compact["tools"][0]["description"]
        initial = catalog()
        assert not any("$schema" in schema for schema in initial.values())
        denied = call("tool.search", call="memory.list", arguments={})
        assert denied["isError"] and "discover" in denied["content"][0]["text"]
        assert find("memory.list") == ["memory.list"]
        result = call("tool.search", call="memory.list", arguments={})
        assert not result.get("isError") and "memora.dev/nextTools" not in result.get("_meta", {})
        assert catalog() == initial
        find("handoff.")
        assert "memory.list" not in catalog()
        assert call("tool.search", call="memory.list", arguments={})["isError"]

    configured(["--tool-task", "list memories", "--compact-tools", "--tool-window", "8",
                "--allow-tool-call", "memory.list"], preloaded)

    def localized(catalog, call, find):
        assert "memory.list" in catalog()
        denied = call("tool.search", call="memory.list", arguments={})
        assert denied["isError"] and "discover" in denied["content"][0]["text"]
        assert "memory.list" in find("列出已采纳的记忆")
        assert not call("tool.search", call="memory.list", arguments={}).get("isError")
        assert not find("检查点检查点")

    configured(["--tool-task", "列出已采纳的记忆", "--allow-tool-call", "memory.list"], localized)

    def budgeted(catalog, call, find):
        initial = catalog()
        assert len(initial) == 5 and "checkpoint.list" in initial
        assert find("show checkpoint changes") == ["checkpoint.show"]
        assert "checkpoint.show" in catalog()

    configured(["--tool-task", "checkpoint.show",
                "--tool-task-tokens", "0", "--pin-tool", "checkpoint.list"], budgeted)

    def evidence(catalog, call, find):
        assert catalog()["code.search"]["properties"]["full"]["type"] == "boolean"
        def search(query, **opts):
            result = call("code.search", query=query, **opts)
            assert not result.get("isError"), result
            return json.loads(result["content"][0]["text"])

        java = search("ParcelBuilder disableRetry")
        method = next(h for h in java["hits"] if h["name"] == "ParcelBuilder::disableRetry")
        assert method["start"] == 2 and method["declaration_line"] == 3
        assert method["line_prefixes"]["3"].startswith("public ParcelBuilder")
        single = search("Draft.ready()")
        assert single["hits"][0]["name"] == "Draft::ready"
        assert single["hits"][0]["line_prefixes"]["4"] == "self.confirmed"
        assert any(h["name"] == "Receipt::ready" for h in single["secondary_matches"])
        restored = search("Draft.ready()", full=True)
        assert "secondary_matches" not in restored
        assert any(h["name"] == "Receipt::ready" and h["snippet"] for h in restored["hits"])
        pair = search("Draft.ready Receipt::ready", limit=2)
        assert {h["name"] for h in pair["hits"]} == {"Draft::ready", "Receipt::ready"}
        assert "secondary_matches" not in pair
        whole = search("splitResponse")["hits"][0]
        assert whole["snippet_start"] == whole["start"] and whole["snippet_end"] == whole["end"]
        assert "return false" in whole["snippet"] and "return true" in whole["snippet"]
        for query in ("normalizeHeaders test unicode", "normalizeHeaders 测试 unicode"):
            context = call("code.context", query=query, limit=1, excerpt_bytes=1024)
            entry = json.loads(context["content"][0]["text"])["entries"][0]
            assert entry["path"] == "src/normalizeHeaders.spec.js"
            assert "toBe('ok')" in entry["excerpt"]
        first = search("normalizeHeaders")
        assert first["hits"][0]["path"] == "src/header.js"
        assert first["generated_matches"][0]["path"] == "dist/header.js"
        second = search("normalizeHeaders whitespace")
        assert second["hits"][0]["snippet"]
        repeated = [h for h in second["hits"] if h.get("snippet_repeated")]
        assert repeated and all(h["snippet"] == "" and "line_prefixes" not in h for h in repeated)
        retry = search("normalizeHeaders whitespace")
        assert all(h["snippet"] for h in retry["hits"])
        full = search("normalizeHeaders", full=True)
        assert "generated_matches" not in full
        assert any(h["path"] == "dist/header.js" and h["snippet"] for h in full["hits"])
        assert all(h["snippet"] for h in full["hits"])
        explicit = search("normalizeHeaders dist/header.js")
        assert explicit["hits"][0]["path"] == "dist/header.js"
        assert "generated_matches" not in explicit
        assert call("memory.search", query="test", full=True)["isError"]
        only = search("unpackBundleOnly")
        assert any(h["path"] == "dist/header.js" and h["name"] == "unpackBundleOnly"
                   and h["snippet"] for h in only["hits"])
        for read in (False, True):
            context = call("code.context", query="normalizeHeaders", limit=1, excerpt_bytes=0 if read else 4096)
            entry = json.loads(context["content"][0]["text"])["entries"][0]
            if read:
                assert not call("code.read", handle=entry["handle"]).get("isError")
            after = search("normalizeHeaders whitespace")
            assert after["hits"][0]["snippet"] and any(h.get("snippet_repeated") for h in after["hits"])
        search("normalizeHeaders")

    def independent(catalog, call, find):
        result = call("code.search", query="normalizeHeaders whitespace")
        hits = json.loads(result["content"][0]["text"])["hits"]
        assert len(hits) > 1 and all(h["snippet"] for h in hits)
        assert not any("snippet_repeated" in h for h in hits)

    with tempfile.TemporaryDirectory() as tmp:
        fixture = pathlib.Path(tmp)
        subprocess.run(["git", "init", "-q"], cwd=fixture, check=True)
        for directory in ("src", "dist"):
            (fixture / directory).mkdir()
            (fixture / directory / "header.js").write_text("".join(
                f"function {name}(value) {{\n" + "  value = value.trim(); // whitespace\n" * 6 + "  return value;\n}\n"
                for name in ("normalizeHeaders", "normalizeHeadersExtra", "normalizeHeadersAgain")))
        (fixture / "src/ParcelBuilder.java").write_text(
            "class ParcelBuilder {\n  @Deprecated\n  public ParcelBuilder disableRetry() { return this; }\n}\n")
        (fixture / "src/normalizeHeaders.spec.js").write_text(
            "it('unicode', () => {\n  expect(normalizeHeaders('ok')).toBe('ok');\n});\n")
        (fixture / "src/status.rs").write_text(
            "struct Draft { confirmed: bool }\nimpl Draft {\n    fn ready(&self) -> bool {\n"
            "        self.confirmed\n    }\n}\nstruct Receipt;\nimpl Receipt { fn ready(&self) -> bool { true } }\n")
        (fixture / "src/split.js").write_text(
            "function splitResponse(v) {\n  if (!v) return false;\n"
            + "  v = v.trim(); // " + "padding " * 150 + "\n  return true;\n}\n")
        with (fixture / "dist/header.js").open("a") as bundle:
            bundle.write("export function unpackBundleOnly() { return true; }\n")
        subprocess.run(["git", "add", "src", "dist"], cwd=fixture, check=True)
        args = [binary, "--db", str(fixture / "fixture.db"), "--project", tmp]
        subprocess.run([*args, "code-index"], check=True, stdout=subprocess.DEVNULL)
        configured(["--code"], evidence, args)
        configured(["--code"], independent, args)

        def code_only(catalog, call, find):
            tools = catalog()
            assert set(tools) == {"code.context", "code.def", "code.search"}
            assert set(tools["code.context"]["properties"]) == {"query", "source_bytes"}
            # Replay common client mistakes. The minimal example in the error
            # should parse and recover on this same code-only connection.
            for name, bad, field, group in (
                ("code.context", {"query": "normalizeHeaders", "path": "."}, "query", "targets"),
                ("code.def", {"query": "normalizeHeaders"}, "symbol", "definitions"),
                ("code.search", {"pattern": "normalizeHeaders"}, "query", "hits"),
            ):
                rejected = call(name, **bad)
                assert rejected.get("isError"), rejected
                hint = rejected["content"][-1]["text"]
                example, _ = json.JSONDecoder().raw_decode(hint[hint.index("{"):])
                assert set(example) == {field} == set(tools[name]["required"])
                assert example[field] == f"<{field}>", hint
                assert not any(other in hint for other in tools if other != name), hint
                example[field] = "normalizeHeaders"
                retried = call(name, **example)
                assert not retried.get("isError"), retried
                rows = json.loads(retried["content"][0]["text"])[group]
                assert any(row["path"] == "src/header.js" for row in rows), rows
                assert set(catalog()) == set(tools)
            for disabled in ("memory.list", "tool.search", "code.read", "handoff.list", "graph.path"):
                denied = call(disabled)
                assert "code" in denied or denied.get("isError"), denied
            def context(query, **options):
                reply = call("code.context", query=query, **options)
                assert not reply.get("isError"), reply
                data = json.loads(reply["content"][0]["text"])
                groups = ("targets", "related_definitions", "relevant_tests")
                excerpts = [item for key in groups for item in data[key]]
                assert sum(len(item["snippet"].encode()) for item in excerpts) <= options.get("source_bytes", 8192)
                for item in excerpts:
                    lines = (fixture / item["path"]).read_text().splitlines()
                    assert item["snippet"].splitlines() == lines[item["start"]-1:item["end"]]
                return data

            for limit in [0, 1023, 24577]:
                assert call("code.context", query="applyLedgerStep", source_bytes=limit)["isError"]
            for limit in [1024, 8192, 24576]:
                assert context("applyLedgerStep", source_bytes=limit)["targets"]

            # A long symbol should expose exactly the holes around the returned
            # lines, including the gap following a separately shown opening.
            data = context("applyLedgerStep")
            item = next(t for t in data["targets"] if t["path"] == "src/ledger.js")
            assert data["truncated"] and item.get("omitted_ranges"), data
            page = call("code.search", query="applyLedgerStep", full=True)
            hits = json.loads(page["content"][0]["text"])["hits"]
            hit = next(t for t in hits if t["path"] == "src/ledger.js")
            for block in (item, hit):
                start = block.get("snippet_start", block["start"])
                end = block.get("snippet_end", block["end"])
                shown = set(range(start, end + 1))
                shown.update(range(1, 1 + len(block.get("opening_lines", []))))
                gaps = {n for a, b in block["omitted_ranges"] for n in range(a, b + 1)}
                assert gaps == set(range(1, len(ledger.splitlines()) + 1)) - shown, block

            data = context("normalizeHeaders")
            assert any(x["path"] == "src/header.js" and x["start"] == 1 and x["end"] == 9
                       for x in data["targets"]), data
            data = context("normalizeHeaders", source_bytes=8192)
            assert any(x["path"] == "src/header.js" and x["start"] == 1 and x["end"] == 27
                       for x in data["targets"]), data
            tests = context("normalizeHeaders tests")["relevant_tests"]
            assert len(tests) == 1 and "expect(normalizeHeaders" in tests[0]["snippet"], tests
            (fixture / ".gitignore").write_text("src/normalizeHeaders.spec.js\n")
            assert not context("normalizeHeaders tests")["relevant_tests"]
            assert call("code.context", query="api_key=secret")["isError"]
            data = context("computeInvoice checkInvoice")
            assert not data["relevant_tests"], data
            assert {d["name"] for d in data["related_definitions"]} == (
                {"computeInvoice", "checkInvoice"} - {data["targets"][0]["name"]}), data

        ledger = ("function applyLedgerStep(value) {\n" +
                  "".join(f"  value = value + {i}; // adjust balance\n" for i in range(170)) +
                  "  return value;\n}\n")
        (fixture / "src/ledger.js").write_text(ledger)
        (fixture / "src/other.test.js").write_text(
            "function unrelatedInvoice() { return true; }\n")
        (fixture / "src/invoice.js").write_text(
            "    function computeInvoice(v) { return v + 1; }\n" + "// unrelated padding\n" * 200 +
            "    function checkInvoice(v) { return v > 0; }\n")
        subprocess.run(["git", "add", "src/invoice.js", "src/other.test.js", "src/ledger.js"], cwd=fixture, check=True)
        subprocess.run([*args, "code-index"], check=True, stdout=subprocess.DEVNULL)
        configured(["--code-only"], code_only, args)

        (fixture / "guide.md").write_text("# Invoice policy\n\nSee `src/ledger.rs::issue`.\n")
        (fixture / "src/ledger.rs").write_text("fn issue() { record(); }\nfn record() {}\n")
        subprocess.run(["git", "add", "guide.md", "src/ledger.rs"], cwd=fixture, check=True)

        def evidence_graph(catalog, call, find):
            assert set(catalog()) == {"code.search", "code.context", "code.read", "tool.search"}
            for hint, tool in (("多跳查询", "graph.query"), ("文档到代码的最短路径", "graph.path"),
                               ("directed call chain", "graph.chain"), ("community detection", "graph.communities"),
                               ("graph.build", "graph.build")):
                assert tool in find(hint) and tool in catalog(), (hint, tool)

            def read(tool, **arguments):
                result = call(tool, **arguments)
                assert not result.get("isError"), result
                return json.loads(result["content"][0]["text"])

            assert read("graph.build")["relation_counts"]["REFERENCES"] >= 1
            context = read("graph.query", seeds=["Invoice policy"], direction="out", depth=2)
            assert {n["label"] for n in context["nodes"]} == {"Invoice policy", "issue", "record"}
            route = read("graph.path", source="Invoice policy", target="record", weighted=True)
            assert [(e["relation"], e["source_file"], e["line"]) for e in route["edges"]] == [
                ("REFERENCES", "guide.md", 3), ("CALLS", "src/ledger.rs", 1)]
            assert read("graph.chain", source="issue", target="record")["hops"] == 1
            assert not read("graph.chain", source="record", target="issue")["found"]
            assert read("graph.communities", limit=3)["communities"]
            assert call("graph.query", query="invoice", include_candidates=True)["isError"]
            (fixture / "guide.md").write_text("# Invoice policy\n\nNo implementation link.\n")
            assert not read("graph.path", source="Invoice policy", target="record")["found"]

        def without_code(catalog, call, find):
            assert "graph.path" not in find("graph.path")
            denied = call("graph.path", source="Invoice policy", target="record")
            assert "code" in denied or denied.get("isError"), denied

        configured([], without_code, args)
        configured(["--code"], evidence_graph, args)

    with tempfile.TemporaryDirectory() as tmp:
        parent = pathlib.Path(tmp)
        projects = [parent / name for name in ("default", "other", "branch")]
        def git(project, *args):
            subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                            "-c", "commit.gpgSign=false", *args], cwd=project, check=True)
        args = [binary, "--db", str(parent / "shared.db"), "--project", str(projects[0])]
        for i, project in enumerate(projects):
            if i == 2:
                git(projects[0], "worktree", "add", "-q", "--detach", str(project))
            else:
                project.mkdir()
                git(project, "init", "-q")
            (project / "same.rs").write_text(f"pub fn shared_function() -> u8 {{ {i} }}\n")
            git(project, "add", "same.rs")
            git(project, "commit", "-qm", f"shared_function revision {i}")
            prefix = [*args[:-1], str(project)]
            saved = json.loads(subprocess.check_output([*prefix, "store", f"shared_function rule {i}"]))
            subprocess.check_output([*prefix, "review", str(saved), "approve"])
            subprocess.check_output([*prefix, "store", "shared_function unapproved"])
        def workspaces(catalog, call, find):
            assert "code.task" in find("code.task")
            props = catalog()["code.task"]["properties"]
            assert "sessions" not in props and "budget_tokens" in props
            assert call("code.task", query="shared_function", budget_tokens=511)["isError"]
            limited = call("code.task", query="shared_function", lexical=True, budget_tokens=512)
            assert not limited.get("isError"), limited
            pack = json.loads(limited["content"][0]["text"])
            assert pack["limit_tokens"] == 512 and pack["limit_bytes"] == 65536
            assert not pack["history_semantic"]
            assert call("code.task", workspace=str(projects[1]), query="shared_function")["isError"]
            previous = None
            for i in (0, 1, 2, 0):
                workspace = projects[i].name
                reply = call("code.task", query="shared_function", lexical=True, workspace=workspace)
                assert not reply.get("isError"), reply
                text = reply["content"][0]["text"]
                result = json.loads(text)
                assert result["workspace"] == workspace and result["used_bytes"] == len(text.encode())
                assert f"shared_function rule {i}" in text and "unapproved" not in text
                assert all(f"shared_function rule {j}" not in text for j in range(3) if i != j)
                if previous:
                    assert call("code.read", handle=previous, workspace=workspace)["isError"]
                handle = next(e["handle"] for e in result["evidence"] if e.get("path") == "same.rs")
                read = call("code.read", handle=handle, workspace=workspace)
                assert f"{{ {i} }}" in read["content"][0]["text"], read
                previous = handle
            read = call("code.task", query="shared_function", lexical=True, workspace="other",
                        sources=["code", "approved_memory"], budget_bytes=4096, budget_tokens=1024)
            assert not read.get("isError"), read
            wire = read["content"][0]["text"]
            result = json.loads(wire)
            assert result["schema"] == "memora.task-evidence/v2"
            assert result["used_bytes"] == len(wire.encode()) <= 4096
            assert "shared_function rule 1" in wire
            assert "shared_function rule 0" not in wire and "unapproved" not in wire
            code = next(e for e in result["evidence"] if "file" in e)
            assert result["code_sources"][code["file"]]["path"] == "same.rs"
            assert code["digest"].startswith("blake3:")
            assert code["lines"] == [1, 1]
            read = call("code.read", workspace="other", handle=code["handle"])
            assert json.loads(read["content"][0]["text"])["text"] == code["excerpt"]
            assert "{ 1 }" in code["excerpt"]
            assert call("code.read", workspace="default", handle=code["handle"])["isError"]
            assert call("code.task", query="shared_function", workspace="other",
                        sources=["code"], expected_head="old")["isError"]
            assert call("code.task", query="shared_function",
                        workspaces=["default", "other"], sources=["code"])["isError"]
            # A small federated wire budget drops some independently selected memories.
            import sqlite3
            for project in projects:
                prefix = [*args[:-1], str(project)]
                note = "federatedpolicy " + "additional content " * 13
                saved = json.loads(subprocess.check_output([*prefix, "store", note]))
                subprocess.check_output([*prefix, "review", str(saved), "approve"])
            with sqlite3.connect(parent / "shared.db") as db:
                mark = db.execute("SELECT coalesce(max(id),0) FROM memory_vitality").fetchone()[0]
                result = call("code.task", query="federatedpolicy", intent="should", lexical=True,
                              workspaces=["default","other","branch"], budget_bytes=1024)
                assert not result.get("isError"), result
                rows = json.loads(result["content"][0]["text"])["evidence"]
                selected = sorted(e["id"] for e in rows if e["source"] == "approved_memory")
                receipts = db.execute("SELECT memory_id FROM memory_vitality WHERE id>? ORDER BY memory_id", (mark,))
                assert 0 < len(selected) < 3, rows
                assert [row[0] for row in receipts] == selected, rows
            other = projects[1]
            oid = lambda: subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=other, text=True).strip()
            base = oid()
            (other / "same.rs").write_text("pub fn shared_function() -> u8 { 41 }\n")
            git(other, "commit", "-qam", "Change shared function rule")
            pinned = dict(query="shared_function", lexical=True, workspace="other",
                          sources=["code", "history", "knowledge"], review_base=base,
                          expected_head=oid(), budget_bytes=8192, budget_tokens=2048)
            reply = call("code.task", **pinned)
            assert not reply.get("isError"), reply
            review = json.loads(reply["content"][0]["text"])
            assert review["review"]["base"] == base
            assert review["review"]["conclusion"] == "not_evaluated"
            assert any(e["kind"] == "changed_symbol" and "{ 41 }" in e["excerpt"]["text"]
                       for e in review["evidence"]), review
            assert call("code.task", **{**pinned, "workspace": "default"})["isError"]
            assert call("code.task", **{**pinned, "expected_head": None})["isError"]
        configured(["--code", "--workspace", f"other={projects[1]}",
                    "--workspace", f"branch={projects[2]}"], workspaces, args)

    # A real match on one deliberately oversized line is budget-limited,
    # unlike an absent identifier. Neither case has packed intervals.
    with tempfile.TemporaryDirectory() as tmp, tempfile.TemporaryFile(mode="w+") as trace:
        project = pathlib.Path(tmp) / "manifest"
        project.mkdir()
        subprocess.run(["git", "init", "-q"], cwd=project, check=True)
        (project / "berth.rs").write_text(
            "pub fn pier_receipt_guard() -> bool { /* " + "weathered ledger mark " * 57
            + "*/ true }\n", encoding="utf-8")
        subprocess.run(["git", "add", "berth.rs"], cwd=project, check=True)
        project_base = [binary, "--db", str(project.parent / "coverage.sqlite3"), "--project", str(project)]
        states = ("available", "budget_limited", "no_match")

        def checked_coverage(catalog, call, find):
            for (q, cap), state, count in zip(
                    (("pier_receipt_guard", 8192), ("pier_receipt_guard", 1024),
                     ("azurite_cartographer_absent_222", 1024)), states, (0, 1, 0)):
                result = call("code.task", query=q, lexical=True, sources=["code"], budget_bytes=cap)
                assert not result.get("isError"), result
                wire = result["content"][0]["text"]
                pack = json.loads(wire)
                assert len(wire.encode()) == pack["used_bytes"] <= cap
                coverage = pack["providers"][0]
                assert coverage["state"] == state, pack
                assert coverage.get("ranked_unmaterialized_lines", 0) == count, pack
                assert coverage["budget_omitted"] == 0, pack
                assert coverage["candidates"] == len(pack["evidence"]) == int(cap == 8192), pack

        configured(["--code", "--pin-tool", "code.task"], checked_coverage, project_base, trace=trace)
        trace.seek(0)
        payloads = []
        for line in trace:
            if line.startswith("memora.task_evidence "):
                assert "berth.rs" not in line and "pier_receipt_guard" not in line, line
                payloads.append(json.loads(line.removeprefix("memora.task_evidence ")))
        assert len(payloads) == 3, payloads
        for item, state, ranked, materialized in zip(payloads, states, (1, 1, 0), (1, 0, 0)):
            assert item["verification"] == "passed", item
            assert item["code"]["ranked_lines"] == ranked, item
            assert item["code"]["materialized_lines"] == materialized, item
            provider = item["providers"][0]
            assert provider["state"] == state and provider["budget_omitted"] == 0, item
            assert provider["ranked_unmaterialized_lines"] == ranked - materialized, item

    def grouped(catalog, call, find):
        initial = catalog()
        assert {"code.history", "knowledge.expand", "session_handoff.get", "memory.verify",
                "graph.query", "graph.path", "graph.chain", "graph.communities"} <= initial.keys()
        assert set(initial["tool.search"]["properties"]) == {"query", "offset"}
        assert call("tool.search", call="memory.list", arguments={})["isError"]
        assert "code.read" in str(call("code.read", handle="unknown"))
        assert "tool.search" in str(call("memory.lsit"))
        assert "memory.list" in str(call("memory.list", limit="bad"))
        assert catalog() == initial
        find("handoff.")
        assert initial.keys() <= catalog().keys()

    configured(["--code", "--compact-tools", "--tool-window", "8", "--pin-tool", "memory.list",
                "--tool-group", "graph", "--tool-group", "session", "--tool-group", "code",
                "--tool-group", "memory", "--tool-group", "memory"], grouped)

    def adaptive(catalog, call, find):
        assert len(catalog()) == 4
        assert "code.search" not in str(call("code.def", symbol="abc"))
        first = find("find")
        assert set(first) == {"checkpoint.for_pr", "checkpoint.for_commit", "checkpoint.for_symbol"}
        assert find("find")[0] == first[1]
        assert call(first[0], invalid=True)["isError"]
        assert find("find")[0] == first[1]
        assert find("checkpoint.for_commit") == ["checkpoint.for_commit"]
        page = find("handoff.")
        assert len(page) == 8 and page == find("handoff.")

    configured(["--tool-task", "code.def", "--tool-feedback"], adaptive)

    # Fixed synthetic unit vectors test fusion, transport and fallback, not model quality.
    from http.server import BaseHTTPRequestHandler, HTTPServer
    from threading import Thread
    requests = []

    class Embeddings(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            texts = body["input"]
            requests.append(texts)
            def vector(text):
                query = text.split("\nQuery: ")[-1]
                if query == "show memory":
                    return [0]  # Invalid dimension must preserve BM25 ordering.
                if text.startswith("Instruct:"):
                    dim = {"find": 0, "雨燕掠过海面": 1}.get(query, 2)
                elif text.startswith(lexical["find"][1] + " "):
                    dim = 0
                elif text.startswith("memory.store "):
                    dim = 1
                else:
                    dim = 3
                return [int(i == dim) for i in range(4)] + [0] * 1020
            rows = [dict(index=i, embedding=vector(t)) for i, t in enumerate(texts)]
            response = json.dumps(dict(model=body["model"], data=rows)).encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(response)))
            self.end_headers()
            self.wfile.write(response)

    lexical = {}
    def reference(catalog, call, find):
        lexical["find"] = find("find")
        lexical["show memory"] = find("show memory")
        definition = json.loads(call("tool.search", query="memory.explain")["content"][0]["text"])
        assert definition["tools"][0]["annotations"]["readOnlyHint"]
        lexical["description"] = definition["tools"][0]["description"]
        assert "参与" not in lexical["description"]
    configured([], reference)

    def hybrid(catalog, call, find):
        assert find("checkpoint.for_commit") == ["checkpoint.for_commit"]
        assert not find("code.") and not find("topic=hidden")
        assert "checkpoint.show" in find("checkpoint.")
        assert find("checkpoint.list then checkpoint.show") == ["checkpoint.show"]
        assert not requests
        assert find("find")[0] == lexical["find"][1]
        assert requests[-1][0].startswith("Instruct:")
        assert requests[-1][0].endswith("\nQuery: find")
        docs = [text for batch in requests[:-1] for text in batch]
        embedded = {text.split(" ", 1)[0] for text in docs}
        assert {"checkpoint.for_symbol", "graph.traverse", "memory.anchored",
                "memory.store", "memory.update", "graph.backfill"} <= embedded
        assert "tool.search" not in embedded and all(not n.startswith("code.") for n in embedded)
        assert any(t.startswith("memory.explain ") and t.endswith(lexical["description"]) for t in docs)
        assert any(t.startswith("memory.store Input: ") for t in docs)
        before = len(requests)
        assert find("show memory topic=42删除") == lexical["show memory"]
        assert requests[-1][0].endswith("\nQuery: show memory")
        assert find("verify memory")[0] == "memory.verify"
        assert find("update memory")[0] == "memory.update"
        assert not find("荒漠上的骆驼")
        result = json.loads(call("tool.search", query="雨燕掠过海面")["content"][0]["text"])
        assert [t["name"] for t in result["tools"]] == ["memory.store"]
        assert not result["callable"]
        assert call("tool.search", call="memory.store", arguments={})["isError"]
        assert len(requests) == before + 5

    with HTTPServer(("127.0.0.1", 0), Embeddings) as api:
        worker = Thread(target=api.serve_forever, daemon=True)
        worker.start()
        try:
            configured(["--tool-embedding-port", str(api.server_port)], hybrid)
            requests.clear()

            configured(["--tool-embedding-port", str(api.server_port), "--tool-rrf"], hybrid)
        finally:
            api.shutdown()
            worker.join()

    # Generate from a single public declaration per request, before MCP sees
    # any query. Replay the cache with the chat server stopped.
    generated = []
    class Generator(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def reply(self, body):
            payload = json.dumps(body).encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def do_GET(self):
            assert self.path == "/v1/models"
            self.reply({"data": [{"id": "fixture"}]})

        def do_POST(self):
            assert self.path == "/v1/chat/completions"
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            system, user = body["messages"]
            doc = json.loads(user["content"])
            assert set(doc) == {"name", "description", "inputs", "outputs"}
            assert body["model"] == "fixture" and system["role"] == "system"
            generated.append((system["content"], doc["name"]))
            queries = [f"synthetic{len(generated)} phrase{n}" for n in range(10)]
            if len(generated) == 1:
                queries = queries[:1] * 10  # Force the common repair prompt.
            raw = json.dumps({"queries": queries})
            self.reply({"choices": [{"finish_reason": "stop", "message": {"content": raw}}]})

    with HTTPServer(("127.0.0.1", 0), Generator) as api:
        flags = ["--tool-expansion-cache", str(root / "expansion.sqlite"),
                 "--tool-expansion-model", "fixture", "--tool-expansion-port", str(api.server_port)]
        worker = Thread(target=api.serve_forever, daemon=True)
        worker.start()
        try:
            subprocess.run([server or binary, *base[1:], "mcp", *flags, "--tool-expansion-only"],
                           check=True, timeout=20)
        finally:
            api.shutdown()
            worker.join()
    assert generated[0][1] == generated[1][1] and generated[0][0] != generated[1][0]
    assert len({prompt for prompt, _ in generated[2:]}) == 1
    names = [name for _, name in generated[1:]]
    assert names == sorted(set(names)) and "memory.store" in names and "tool.search" not in names
    assert not any(name.startswith("code.") for name in names)
    def expanded(catalog, call, find):
        assert find("synthetic2") == [names[0]]
        assert not find("synthetic1")
    configured(flags, expanded)
    offline = flags[:-2]
    before = (root / "expansion.sqlite").read_bytes()
    configured(offline, expanded)
    # New definitions have no generated phrases and must remain discoverable.
    def partial(catalog, call, find):
        expanded(catalog, call, find)
        assert "code.search" in find("code search")
    configured([*offline, "--code"], partial)
    def miss(catalog, call, find):
        assert not find("synthetic2")
    configured([*offline[:-1], "another-model"], miss)
    assert (root / "expansion.sqlite").read_bytes() == before

    # The judge can only reorder the supplied pool. A valid empty response
    # suppresses retrieval, while malformed output preserves ordinary ranking.
    requests = []
    class Judge(Generator):
        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            request = json.loads(body["messages"][1]["content"])
            assert set(request) == {"request", "candidates"}
            expected = ["memory", "memory do not include private items", "memory，不要包含私人条目", "memory"]
            assert request["request"] == expected[len(requests)]
            pool = request["candidates"]
            assert 2 <= len(pool) <= 10
            assert [c["id"] for c in pool] == list(range(1, len(pool) + 1))
            assert all(set(c["tool"]) == {"name", "description", "inputs", "outputs"} for c in pool)
            requests.append([c["tool"]["name"] for c in pool])
            if len(requests) == 4:
                self.send_error(503)
                return
            ids = [[2, 1], [], [999]][len(requests) - 1]
            raw = json.dumps({"ids": ids})
            self.reply({"choices": [{"finish_reason": "stop", "message": {"content": raw}}]})

    def ranked(catalog, call, find):
        assert find("memory.list") == ["memory.list"]
        assert find("memory.") and not requests
        assert find("memory secret=private") == requests[0][:2][::-1]
        assert not find("memory do not include private items secret=private")
        assert find("memory，不要包含私人条目") == requests[0][:3]
        assert find("memory") == requests[0][:3]
        assert len(requests) == 4
    with HTTPServer(("127.0.0.1", 0), Judge) as api:
        worker = Thread(target=api.serve_forever, daemon=True)
        worker.start()
        try:
            configured(["--tool-rerank-model", "fixture", "--tool-rerank-port", str(api.server_port)], ranked)
        finally:
            api.shutdown()
            worker.join()

    def client(agent, code=False, grants=(), window=None, pins=()):
        flags = [arg for name in grants for arg in ("--allow-tool-call", name)]
        flags.extend(arg for name in pins for arg in ("--pin-tool", name))
        if code:
            flags.append("--code")
        if window is not None:
            flags.extend(["--tool-window", str(window)])
        proc = subprocess.Popen([server or binary, *base[1:], "mcp", "--agent", agent, *flags],
                                stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)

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
        expected = core | {"tool.search"} | set(pins)
        assert [t["name"] for t in initial] == sorted(expected)

        schemas = {t["name"]: t["inputSchema"] for t in initial}
        discovery = schemas["tool.search"]
        if grants:
            assert discovery["properties"]["arguments"]["type"] == "object"
            assert discovery["properties"]["call"]["type"] == "string"
            assert not discovery.get("required")
        else:
            assert discovery["required"] == ["query"]
            assert set(discovery["properties"]) == {"query", "offset"}
        if code:
            for name, field, kind in (("code.search", "limit", "integer"),
                                      ("code.context", "supplement", "boolean"),
                                      ("code.context", "inspect", "array"),
                                      ("code.read", "offset", "integer")):
                assert schemas[name]["properties"][field]["type"] == kind
                assert field not in schemas[name].get("required", [])

        def invoke(name, args, error=None, **extra):
            result = send("tools/call", {"name": "tool.search", "arguments": {
                "call": name, "arguments": args, **extra}}, 204)
            text = result["content"][0]["text"]
            if error:
                assert result.get("isError") and error in text, result
            else:
                assert not result.get("isError"), result
                return json.loads(text)

        for target in grants:
            invoke(target, {}, "discover")
        assert not changes

        def discover(query):
            found = set()
            offset = 0
            while offset is not None:
                result = send("tools/call", {"name": "tool.search", "arguments": {
                    "query": query, "offset": offset}}, 200)
                page = json.loads(result["content"][0]["text"])
                assert len(page["tools"]) <= 8
                assert set(page["callable"]) == {t["name"] for t in page["tools"]} & set(grants)
                for tool in page["tools"]:
                    assert tool["inputSchema"] and tool["name"] not in found
                    found.add(tool["name"])
                offset = page["next_offset"]
                assert offset is None or offset == len(found)
            return found

        if pins:
            try:
                # A direct read and a pin both leave the discovery check intact.
                direct = send("tools/call", {"name": "memory.list", "arguments": {}}, 207)
                assert not direct.get("isError"), direct
                if grants:
                    invoke("memory.list", {}, "discover")
                assert discover("memory.list") == {"memory.list"} and not changes
                if grants:
                    assert invoke("memory.list", {}) == []
                else:
                    invoke("memory.list", {}, "not authorized")
                first = send("tools/call", {"name": "tool.search", "arguments": {
                    "query": "handoff."}}, 208)
                page = json.loads(first["content"][0]["text"])
                assert len(page["tools"]) == window
                visible = send("tools/list", {}, 209)["tools"]
                assert [t["name"] for t in visible] == sorted(expected | {t["name"] for t in page["tools"]})
                assert len(changes) == 1
                if grants:
                    assert invoke("memory.list", {}) == []
                invoke("checkpoint.list", {}, "not authorized")
            finally:
                proc.stdin.close()
                assert proc.wait(timeout=5) == 0
            return

        if window is not None:
            try:
                def listed():
                    tools = send("tools/list", {}, 210)["tools"]
                    names = [t["name"] for t in tools]
                    assert names == sorted(set(names))
                    assert core | {"tool.search"} <= set(names)
                    assert len(names) <= 4 + window
                    return set(names)

                assert discover("memory.list") == {"memory.list"}
                before = listed()
                first = json.loads(send("tools/call", {"name": "tool.search", "arguments": {
                    "query": "handoff."}}, 211)["content"][0]["text"])
                page = [t["name"] for t in first["tools"]]
                assert len(page) == window and first["next_offset"] == window
                assert set(page) <= listed() and "memory.list" not in listed()
                assert len(changes) == 2
                assert discover(page[-1]) == {page[-1]}
                assert not discover("unknown.tool")
                assert not discover("code.") and len(changes) == 2
                if grants:
                    invoke("memory.list", {}, "discover")
                # Direct typed calls still work after eviction.
                result = send("tools/call", {"name": "memory.list", "arguments": {}}, 212)
                assert not result.get("isError"), result
                assert "memory.list" not in listed() and len(changes) == 2
                assert discover("memory.list") == {"memory.list"}
                after = listed()
                assert before <= after and page[-1] in after and page[-2] not in after
                assert len(changes) == 3  # same size, different membership
                # Successful reads survive a scan. Failed calls must not earn priority.
                if grants:
                    assert invoke("memory.list", {}) == []
                else:
                    result = send("tools/call", {"name": "memory.list", "arguments": {}}, 214)
                    assert not result.get("isError"), result
                assert discover("checkpoint.list") == {"checkpoint.list"}
                send("tools/call", {"name": "checkpoint.list", "arguments": {"limit": "bad"}},
                     215, expect_unknown=True)
                assert len(discover("knowledge.")) == 5
                assert len(discover("session.")) == 2
                assert "memory.list" in listed() and "checkpoint.list" not in listed()
                assert len(discover("handoff.")) == 11 and len(listed()) == 4 + window
                assert "memory.list" not in listed()
                send("tools/call", {"name": "code.search", "arguments": {"query": "hidden"}},
                     213, expect_unknown=True)
            finally:
                proc.stdin.close()
                assert proc.wait(timeout=5) == 0
            return

        if code:
            assert discover("code.def") == {"code.def"}
            assert len(changes) == 1
            assert discover("code.def") == {"code.def"}
            assert len(changes) == 1
            assert "code.def" in {t["name"] for t in send("tools/list", {}, 201)["tools"]}
            assert len(discover("code.")) >= 15
            for item in send("tools/list", {}, 214)["tools"]:
                if item["name"] in {"code.def", "code.explain", "code.neighbors", "code.impact"}:
                    props = item["inputSchema"]["properties"]
                    assert "committed revision" in props["path_rules"]["description"]
            props = schemas["code.context"]["properties"]
            assert "8192" in props["budget_bytes"]["description"]
            assert "budget_bytes" in props["excerpt_bytes"]["description"]
        else:
            assert not discover("code.") and not changes
            send("tools/call", {"name": "code.search", "arguments": {"query": "project_marker"}},
                 203, expect_unknown=True)
        # Only full definitions expand the connection. A hint alone stays unlisted.
        page = json.loads(send("tools/call", {"name": "tool.search", "arguments": {
            "query": "handoff"}}, 205)["content"][0]["text"])
        shown = {t["name"] for t in page["tools"]}
        assert len(shown) == 3 and all("handoff." in name for name in shown)
        visible = {t["name"] for t in send("tools/list", {}, 206)["tools"]}
        assert shown <= visible and not visible.intersection(page["more_names"])
        hint = page["more_names"][0]
        assert discover(hint) == {hint}
        assert hint in {t["name"] for t in send("tools/list", {}, 207)["tools"]}
        assert "knowledge.build" in discover("build knowledge")
        names = set()
        for prefix in ("knowledge.", "memory.", "handoff.", "session_handoff.", "session.", "checkpoint.", "graph.", "patterns."):
            names.update(discover(prefix))
        for target in ("memory.store", "session.convert", "knowledge.build", "tool.search",
                       "code.history", "code.explain", "missing"):
            if target not in grants:
                invoke(target, {}, "not authorized")
        if "memory.list" in grants:
            assert invoke("memory.list", {"limit": 1}) == []
            invoke("memory.list", {"project": "/other"}, "invalid tool arguments")
            invoke("memory.list", {}, "cannot be combined", query="memory.list")
        else:
            invoke("memory.list", {}, "not authorized")
        if not code:
            invoke("code.def", {"symbol": "project_marker"}, "not authorized")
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
            marker_source = (
                "fn project_marker() {\n    println!(\"marker\");\n}\n"
                "fn middle() { project_marker(); }\nfn entry() { middle(); }\n"
            )
            (root / "lib.rs").write_text(marker_source)
            subprocess.run(["git", "add", "lib.rs"], cwd=root, check=True)
            subprocess.run(["git", "commit", "-q", "-m", "marker"], cwd=root, check=True)
            cli("code-index")
            result = send("tools/call", {"name": "code.search", "arguments": {"query": "project_marker"}}, 3)
            hits = json.loads(result["content"][0]["text"])
            over = send("tools/call", {"name": "code.context", "arguments": {
                "query": "project_marker", "excerpt_bytes": 12000}}, 215)
            assert over["isError"] and "exceeds budget_bytes (8192)" in over["content"][0]["text"]
            assert hits["hits"][0]["path"] == "lib.rs" and "history" not in hits
            defined = json.loads(send("tools/call", {"name": "code.def", "arguments": {"symbol": "project_marker"}}, 4)["content"][0]["text"])
            assert defined["definitions"][0]["name"] == "project_marker"
            assert invoke("code.def", {"symbol": "project_marker"}) == defined
            for target in ("code.explain", "code.neighbors", "code.impact"):
                args = {"symbol": "project_marker"}
                direct = send("tools/call", {"name": target, "arguments": args}, 205)
                report = invoke(target, args)
                assert report == json.loads(direct["content"][0]["text"])
                if target == "code.impact":
                    first, second = report["callers"]
                    assert (first["depth"], first["line"]) == (1, 4)
                    assert (second["depth"], second["line"]) == (2, 5)
                    assert second["via_id"] == first["symbol"]["id"]
            for rev in ({}, {"revision": "HEAD"}):
                for direction, expected, canonical in [
                    ("outgoing", "project_marker", "out"), ("outbound", "project_marker", "out"),
                    ("incoming", "entry", "in"), ("inbound", "entry", "in"),
                ]:
                    report = invoke("code.neighbors", dict(symbol="middle", direction=direction, **rev))
                    edge, = report["neighbors"]
                    assert (edge["symbol"]["name"], edge["direction"]) == (expected, canonical)
                invoke("code.neighbors", dict(symbol="middle", direction="sideways", **rev),
                       "expected direction")
            invoke("code.def", {}, "invalid tool arguments")
            invoke("code.def", {"symbol": "project_marker", "db": "other"}, "invalid tool arguments")
            symbols = send("tools/call", {"name": "code.symbols", "arguments": {}}, 5)["content"][0]["text"]
            assert "project_marker" in symbols
            health = json.loads(send("tools/call", {"name": "code.health", "arguments": {}}, 6)["content"][0]["text"])
            assert health["status"] in {"ok", "degraded"} and health["symbols"] >= 1
            capabilities = json.loads(send("tools/call", {"name": "code.capabilities", "arguments": {}}, 7)["content"][0]["text"])
            assert "rust" in capabilities["semantic_languages"]
            assert "go" in capabilities["semantic_languages"]
            def navigate(tool, args, seq):
                return send("tools/call", {"name": "code." + tool, "arguments": args}, seq)

            revision = {"revision": "HEAD", "path_rules": {"exclude": ["/lib.rs"]}}
            excluded = navigate("def", {**revision, "symbol": "project_marker"}, 206)
            assert not json.loads(excluded["content"][0]["text"])["definitions"]
            excluded = navigate("snapshot", revision, 207)
            assert not any(json.loads(line)["record_type"] == "file"
                           for line in json.loads(excluded["content"][0]["text"]).splitlines())
            revision["path_rules"]["include"] = ["/lib.rs"]
            included = navigate("def", {**revision, "symbol": "project_marker"}, 208)
            assert json.loads(included["content"][0]["text"])["definitions"][0]["path"] == "lib.rs"
            invalid = navigate("def", {"symbol": "project_marker", "path_rules": {"exclude": ["/lib.rs"]}}, 209)
            assert invalid["isError"] and "requires a committed revision" in invalid["content"][0]["text"]

            syntax_args = {"profile": "syntax-only", "revision": "HEAD"}
            syntax = json.loads(navigate("snapshot", syntax_args, 210)["content"][0]["text"])
            syntax_records = [json.loads(line) for line in syntax.splitlines()]
            assert syntax_records[0]["relation_set"] == ["DEFINES", "CONTAINS"]
            assert {record["type"] for record in syntax_records if record["record_type"] == "relation"} == {"DEFINES"}
            edges = json.loads(navigate("edges", {**syntax_args, "relation": "DEFINES"}, 211)["content"][0]["text"])
            cli_edges = subprocess.check_output(
                [*base, "code", "edges", "--head", "HEAD", "--profile", "syntax-only", "--relation", "DEFINES"],
                text=True,
            )
            assert edges == cli_edges

            (root / "exclude.txt").write_text("/lib.rs\n")
            (root / "include.txt").write_text("/lib.rs\n")
            worktree_rules = {"exclude": ["/lib.rs"]}
            worktree = navigate("snapshot", {"path_rules": worktree_rules}, 212)
            worktree_ndjson = json.loads(worktree["content"][0]["text"])
            assert not any(json.loads(line)["record_type"] == "file" for line in worktree_ndjson.splitlines())
            cli_worktree = subprocess.check_output(
                [*base, "code", "snapshot", "--ignore-file", "exclude.txt"],
                text=True,
            )
            assert worktree_ndjson == cli_worktree
            enabled = navigate("symbols", {"path_rules": {**worktree_rules, "include": ["/lib.rs"]}}, 213)
            assert "project_marker" in json.loads(enabled["content"][0]["text"])
            omitted = cli("code", "def", "project_marker", "--head", "HEAD",
                          "--ignore-file", "exclude.txt")
            assert not omitted["definitions"]
            restored = cli("code", "def", "project_marker", "--head", "HEAD",
                           "--ignore-file", "exclude.txt", "--include-file", "include.txt")
            assert restored["definitions"][0]["path"] == "lib.rs"

            compact = navigate("context", {"query": "project_marker", "lexical": True,
                                           "budget_tokens": 512, "budget_bytes": 1024}, 310)
            body = compact["content"][0]["text"]
            assert len(body.encode()) <= 1024
            page = json.loads(body)
            assert page["tokenizer"] == "cl100k_base"
            first = page["entries"][0]["ranges"][0]
            read = navigate("read", {"handle": first["handle"]}, 311)
            assert json.loads(read["content"][0]["text"])["text"] == first["text"]
            more = navigate("context", {"context_id": page["context_id"], "additional_tokens": 512}, 312)
            assert json.loads(more["content"][0]["text"])["context_id"] == page["context_id"]
            assert navigate("context", {"context_id": "missing", "additional_tokens": 512}, 313)["isError"]
            assert navigate("context", {"query": "project_marker", "budget_tokens": 0}, 314)["isError"]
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
            assert source["text"] == marker_source.rstrip()
            assert source["start"] == source["page_start"] == 1
            offset = marker_source.index("\n") + 1
            page = navigate("read", {**args, "offset": offset}, 216)
            body = json.loads(page["content"][0]["text"])
            assert body["start"] == 1 and body["page_start"] == 2
            assert body["text"] == source["text"][offset:]
            (root / "lib.rs").write_text("fn project_marker() { changed(); }")
            assert navigate("read", args, 103)["isError"]
            (root / "lib.rs").write_text(marker_source)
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
                        ("list", "search", "recall", "explain", "store", "update", "supersede", "verify",
                         "anchored", "lifecycle", "lifecycle_sweep")}
        checkpoint_tools = {"checkpoint." + s for s in
                            ("list", "show", "correlate", "for_commit", "for_pr", "for_symbol",
                             "record", "export")}
        session_tools = {"session.convert", "session.continue"}
        graph_tools = {"graph." + s for s in ("backfill", "traverse", "anchored")}
        if code:
            graph_tools.update("graph." + s for s in ("build", "query", "path", "chain", "communities"))
        assert {name for name in names if name.startswith("graph.")} == graph_tools
        pattern_tools = {"patterns." + s for s in ("distill", "list")}
        names -= graph_tools
        names -= pattern_tools
        assert names == memory_tools | handoff_tools | work_tools | checkpoint_tools | session_tools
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

        def graph_tool(name, expect_error=False, **args):
            nonlocal seq
            seq += 1
            result = send("tools/call", {"name": "graph." + name, "arguments": args}, seq)
            assert bool(result.get("isError")) == expect_error, result
            if not expect_error:
                return json.loads(result["content"][0]["text"])
            return result["content"][0]["text"]

        def patterns_tool(name, expect_error=False, **args):
            nonlocal seq
            seq += 1
            result = send("tools/call", {"name": "patterns." + name, "arguments": args}, seq)
            assert bool(result.get("isError")) == expect_error, result
            if not expect_error:
                return json.loads(result["content"][0]["text"])
            return result["content"][0]["text"]

        def session_tool(tool, expect_error=False, raw=False, **args):
            nonlocal seq
            seq += 1
            result = send("tools/call", {"name": "session." + tool, "arguments": args}, seq)
            assert bool(result.get("isError")) == expect_error, result
            if expect_error:
                return result["content"][0]["text"]
            text = result["content"][0]["text"]
            return text if raw else json.loads(text)

        return proc, call, handoff, work, checkpoint, session_tool, invoke, graph_tool, patterns_tool

    invalid = subprocess.run([server or binary, *base[1:], "mcp", "--tool-window", "7"],
                             input="", capture_output=True, text=True, timeout=5)
    assert invalid.returncode and "--tool-window must be at least 8" in invalid.stderr
    client("pins", window=8, pins=("memory.list", "memory.list", "tool.search", "checkpoint.list"))
    client("pins-granted", code=True, window=8, grants=("memory.list",),
           pins=("code.def", "memory.list", "checkpoint.list"))
    client("window", window=8)
    client("granted-window", window=8, grants=("memory.list",))
    enabled, *_ = client("project", code=True, grants=(
        "code.def", "code.explain", "code.neighbors", "code.impact", "memory.list"))
    enabled.stdin.close()
    assert enabled.wait(timeout=5) == 0
    writer, write, write_handoff, write_work, write_checkpoint, write_session, delegated, write_graph, write_patterns = client(
        "writer", grants=("memory.list",))
    reader, read, read_handoff, read_work, read_checkpoint, read_session, _, read_graph, read_patterns = client("reader")
    try:
        first = write("store", kind="decision", topic="cache", content="Cache uses oak")
        assert delegated("memory.list", {}) == read("list") == []
        read("explain", True, id=first)
        assert cli("review", first, "approve") == "active"
        assert read("search", query="oak")[0]["id"] == first
        assert delegated("memory.list", {})[0]["id"] == first
        explanation = read("explain", id=first)
        assert explanation["agents"] == ["writer"] and str(root) not in json.dumps(explanation)
        assert explanation["applicability"]["applicability"] == "unchecked", explanation
        candidate = write("update", id=first, content="Cache uses pine")
        assert read("recall", task="Cache")["selected"] == [first]
        cli("review", candidate, "reject")
        current = write("supersede", replaces=first, content="Cache uses birch", kind="decision")
        cli("review", current, "approve")
        assert read("recall", task="Cache")["selected"] == [current]
        read("explain", True, id=first)
        cli("review", current, "revoke")
        assert delegated("memory.list", {}) == read("list") == []
        rule = write("store", kind="decision", content="src/store.rs owns MemoryStore")
        hints = dict(task="lookup", files=["src/store.rs"])
        assert read("recall", **hints)["selected"] == []
        cli("review", rule, "approve")
        (root / "src").mkdir(exist_ok=True)
        (root / "src" / "store.rs").write_text("pub struct MemoryStore;\n")
        subprocess.run(["git", "add", "src/store.rs"], cwd=root, check=True)
        cli("locus", rule, "--path", "src/store.rs", "--symbol", "MemoryStore")
        anchored = read("anchored", path="src/store.rs", symbol="MemoryStore")
        assert anchored[0]["memory_id"] == rule
        result = read("recall", **hints)
        assert {"text", "selected", "over_budget", "bytes"} <= set(result)
        assert set(result) <= {
            "text", "selected", "over_budget", "bytes", "drift", "demotions",
            "applicability", "withheld", "excerpts",
        }
        assert result["selected"] == [rule]
        assert result.get("applicability"), result
        assert any(
            item["id"] == rule and item["applicability"] in {"current", "uncertain"}
            for item in result["applicability"]
        ), result
        if "demotions" in result:
            assert result["demotions"], result
            for item in result["demotions"]:
                assert {"id", "demotion", "health", "reasons"} <= set(item), item
                assert item["demotion"] > 0 and item["reasons"], item
            assert any(item["id"] == rule for item in result["demotions"]), result
        assert read("recall", task="lookup", symbols=["MemoryStore"])["selected"] == [rule]
        assert read("recall", task="lookup", files=["src/other.rs"], symbols=["Store"])["selected"] == []
        read("recall", True, include_pending=True, **hints)
        (root / "src" / "store.rs").write_text("pub struct MemoryStore { changed: bool }\n")
        stale_explain = read("explain", id=rule)
        stale_applicability = json.dumps(stale_explain["applicability"])
        assert stale_explain["applicability"]["applicability"] == "stale", stale_explain
        assert "src/store.rs" not in stale_applicability and "src/" not in stale_applicability, stale_explain
        assert str(root) not in json.dumps(stale_explain)
        (root / "src" / "store.rs").write_text("pub struct MemoryStore;\n")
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
        write_work("prepare", True, work_item={"title":"Denied"}, reason="agent_switch",
                   source_session={"provider":"other","imported_session_ref":"imp_arbitrary"},
                   progress={"next_steps":["test"]}, context_request={"include_sessions":True})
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
        found = read_checkpoint("for_symbol", symbol="mcp")
        assert isinstance(found, list)
        synced = write_graph("backfill")
        assert synced["nodes"] >= 0 and synced["edges"] >= 0
        walked = read_graph("traverse", kind="checkpoint", key=recorded["id"], depth=2)
        assert walked["start"]["key"] == recorded["id"]
        assert "nodes" in walked and "edges" in walked and "paths" in walked
        exported = read_checkpoint("export")
        assert exported["schema_version"] == "memora.checkpoint.packet.v1"
        assert exported["checkpoints"] == []
        proposed = read_checkpoint("export", include_proposed=True)
        assert proposed["checkpoints"][0]["id"] == recorded["id"]
        assert str(root) not in json.dumps(proposed)
        markdown = read_checkpoint("export", include_proposed=True, format="markdown")
        assert markdown["format"] == "markdown"
        assert "Keep checkpoint links proposed until review" in markdown["markdown"]
        write_checkpoint(
            "record",
            intent="Touch the same file again for distillation",
            sessions=["writer-session-2"],
            files=["src/mcp.rs"],
        )
        distilled = write_patterns("distill")
        assert distilled["created"] >= 1
        listed = read_patterns("list")
        pending = [item for item in listed if item["state"] == "pending"]
        assert pending and pending[0]["evidence"]["checkpoints"]
        assert pending[0]["content"] == ""
        leaked = read_graph("traverse", kind="checkpoint", key=recorded["id"], depth=3)
        assert all("Recurring change" not in node.get("label", "") for node in leaked["nodes"])
        again = write_patterns("distill")
        assert again["created"] == 0
        assert {item["id"] for item in read_patterns("list")} == {item["id"] for item in listed}
        claude = (
            '{"type":"user","uuid":"u1","sessionId":"claude-1","cwd":"/repo",'
            '"message":{"role":"user","content":"inspect TODO.md"}}\n'
            '{"type":"assistant","uuid":"a1","message":{"role":"assistant",'
            '"content":[{"type":"text","text":"Done."}]}}\n'
        )
        converted = json.loads(write_session("convert", raw=True, content=claude, portable=True))
        assert '"schema":"memora.session/v1"' in converted
        assert "inspect TODO.md" in converted
        assert "/repo" not in converted
        write_session("convert", True, content=claude, transcript_path="/tmp/secret.jsonl")
        continued = write_session("continue", content=claude, on="bundle", name="todo")
        assert continued["schema_version"] == "memora.continue/v1"
        assert continued["landing"]["target"] == "bundle"
        assert "inspect TODO.md" in continued["brief"]
        escaped = (
            '{"schema":"memora.session/v1","record":"session","id":"../../../../pr69-mcp-escape","provider":"universal"}\n'
            '{"schema":"memora.session/v1","record":"item","id":"itm_1","seq":1,"kind":"message","role":"user","text":"escape"}\n'
        )
        rejected = write_session("continue", True, content=escaped, on="bundle")
        assert "session id" in rejected
        assert not (root / "pr69-mcp-escape.jsonl").exists()
        resumed = json.loads(read_session("convert", raw=True, content=converted, provider="universal"))
        assert "Done." in resumed
    finally:
        for proc in (writer, reader):
            proc.stdin.close()
            assert proc.wait(timeout=5) == 0

    check_session_binding(binary, root, server)


def mcp_session_client(binary, root, db, agent=None, session=None, server=None):
    command = [server or binary, "--db", str(db), "--project", str(root), "mcp"]
    if agent is not None:
        command.extend(["--agent", agent])
    if session is not None:
        command.extend(["--session", session])
    proc = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    seq = 0

    def send(method, params, notify=False):
        nonlocal seq
        msg = {"jsonrpc": "2.0", "method": method, "params": params}
        if not notify:
            seq += 1
            msg["id"] = seq
        proc.stdin.write(json.dumps(msg) + "\n")
        proc.stdin.flush()
        if notify:
            return None
        reply = json.loads(proc.stdout.readline())
        while reply.get("method") == "notifications/tools/list_changed":
            reply = json.loads(proc.stdout.readline())
        assert reply["id"] == seq and "result" in reply, reply
        return reply["result"]

    send("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                        "clientInfo": {"name": agent or "mcp", "version": "1"}})
    send("notifications/initialized", {}, notify=True)

    def work(name, **args):
        result = send("tools/call", {"name": "handoff." + name, "arguments": args})
        assert not result.get("isError"), result
        return json.loads(result["content"][0]["text"])

    return proc, work


def check_session_binding(binary, root, server=None):
    bound = root / "session-bind"
    bound.mkdir()
    db = bound / "bind.db"
    base = [server or binary, "--db", str(db), "--project", str(bound)]

    for invalid in ("../escape", "sess/../x", "file:transcript", "a" * 257):
        failed = subprocess.run([*base, "mcp", "--session", invalid],
                                input="", capture_output=True, text=True, timeout=5)
        assert failed.returncode != 0, invalid
        assert "native session id" in failed.stderr or "opaque identifier" in failed.stderr, failed.stderr

    blank, blank_work = mcp_session_client(binary, bound, db, agent="claude", session="   ",
                                           server=server)
    try:
        prepared = blank_work(
            "prepare",
            work_item={"title": "Blank session stays unbound",
                       "goal": "Whitespace --session must not inject an empty SessionRef"},
            reason="agent_switch",
        )
        view = blank_work("get", handoff_id=prepared["handoff_id"])
        assert view["handoff"]["from_session"]["native_session_id"] is None
    finally:
        blank.stdin.close()
        assert blank.wait(timeout=5) == 0

    default_agent, default_work = mcp_session_client(binary, bound, db, session="default-sess",
                                                     server=server)
    try:
        prepared = default_work(
            "prepare",
            work_item={"title": "Bind default MCP agent",
                       "goal": "Default --agent mcp stores provider other"},
            reason="agent_switch",
            target={"agent": "codex", "role": "implementer"},
        )
        view = default_work("get", handoff_id=prepared["handoff_id"])
        assert view["handoff"]["from_session"]["native_session_id"] == "default-sess"
        assert view["handoff"]["from_session"]["provider"] == "other"
    finally:
        default_agent.stdin.close()
        assert default_agent.wait(timeout=5) == 0

    writer, write_work = mcp_session_client(binary, bound, db, agent="claude",
                                            session="  claude-native-1  ", server=server)
    try:
        prepared = write_work(
            "prepare",
            work_item={"title": "Bind Claude session",
                       "goal": "Implicit source_session comes from --session"},
            reason="agent_switch",
            target={"agent": "codex", "role": "implementer"},
        )
        view = write_work("get", handoff_id=prepared["handoff_id"])
        assert view["handoff"]["from_session"]["native_session_id"] == "claude-native-1"
        assert view["handoff"]["from_session"]["provider"] == "claude_code"
        overridden = write_work(
            "prepare",
            work_item={"title": "Explicit source session wins",
                       "goal": "Explicit source_session overrides --session"},
            reason="agent_switch",
            target={"agent": "codex", "role": "implementer"},
            source_session={"provider": "claude_code", "native_session_id": "explicit-writer"},
            idempotency_key="explicit-source",
        )
        view = write_work("get", handoff_id=overridden["handoff_id"])
        assert view["handoff"]["from_session"]["native_session_id"] == "explicit-writer"
    finally:
        writer.stdin.close()
        assert writer.wait(timeout=5) == 0

    reader, read_work = mcp_session_client(binary, bound, db, agent="codex",
                                           session="codex-native-1", server=server)
    try:
        accepted = read_work("accept", handoff_id=prepared["handoff_id"],
                             expected_version=prepared["version"])
        assert accepted["status"] == "accepted"
        view = read_work("get", handoff_id=prepared["handoff_id"])
        assert view["handoff"]["target_session"]["native_session_id"] == "codex-native-1"
        assert view["handoff"]["target_session"]["provider"] == "codex"
    finally:
        reader.stdin.close()
        assert reader.wait(timeout=5) == 0

    writer, write_work = mcp_session_client(binary, bound, db, agent="claude",
                                            session="claude-native-2", server=server)
    try:
        prepared = write_work(
            "prepare",
            work_item={"title": "Override target session",
                       "goal": "Explicit target_session overrides --session"},
            reason="agent_switch",
            target={"agent": "codex", "role": "implementer"},
            idempotency_key="override-target",
        )
    finally:
        writer.stdin.close()
        assert writer.wait(timeout=5) == 0

    reader, read_work = mcp_session_client(binary, bound, db, agent="codex",
                                           session="codex-native-2", server=server)
    try:
        accepted = read_work(
            "accept",
            handoff_id=prepared["handoff_id"],
            expected_version=prepared["version"],
            target_session={"provider": "codex", "native_session_id": "explicit-reader"},
        )
        assert accepted["status"] == "accepted"
        view = read_work("get", handoff_id=prepared["handoff_id"])
        assert view["handoff"]["target_session"]["native_session_id"] == "explicit-reader"
    finally:
        reader.stdin.close()
        assert reader.wait(timeout=5) == 0


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        run(sys.argv[1] if len(sys.argv) > 1 else "target/debug/memora", pathlib.Path(folder),
            sys.argv[2] if len(sys.argv) > 2 else None)
    print("Default memory and handoff tools, opt-in code search, review and revocation passed")
