"""Check Memora's real stdio tool contract without a model or network."""
import argparse
import contextlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "context_budget"))
from replay import task_server


def git(repo, *args):
    return subprocess.check_output(
        ["git", "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false",
         "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", *args],
        cwd=repo, text=True,
    ).strip()


def init_repo(repo, files):
    repo.mkdir()
    git(repo, "init", "-q", "-b", "main")
    for name, body in files.items():
        path = repo / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(body)
    git(repo, "add", ".")
    git(repo, "commit", "-qm", "Initial project")


@contextlib.contextmanager
def server(binary, repo, db, home, *options, code=True):
    process, rpc = task_server(binary, repo, db, home, options, code=code)
    try:
        def call(name, *, error=False, **arguments):
            result = rpc("tools/call", name=name, arguments=arguments)
            failed = bool(result.get("isError"))
            if error is not None:
                assert failed == error, result
            raw = result["content"][0]["text"]
            return (raw if failed else json.loads(raw)), len(raw.encode())
        yield call
    finally:
        process.stdin.close()
        assert process.wait(timeout=20) == 0


def memora(binary, repo, db, home, *args):
    return json.loads(subprocess.check_output(
        [binary, "--project", repo, "--db", db, "--home", home, *args],
        cwd=repo, text=True,
    ))


def adr_frontmatter_checks(binary, root):
    repo = root / "adr-frontmatter"
    previous = "docs/architecture/retention-old.md"
    current = "docs/architecture/retention-new.md"
    original = ("---\ntitle: Snapshot retention\nstatus: accepted\n---\n\n"
                "## Decision\n\nExpire snapshots after eight hours.\n")
    replacement = original.replace("status: accepted", "status: accepted\npartially_supersedes:\n"
                                    "  - retention-old.md").replace("eight hours", "seven days")
    init_repo(repo, {previous: original, current: replacement})
    db, home = root / "adr-frontmatter.db", root / "adr-frontmatter-home"
    pins = ("--pin-tool", "knowledge.build", "--pin-tool", "knowledge.query",
            "--pin-tool", "knowledge.recall", "--pin-tool", "code.task")
    query = "snapshot retention expire"
    with server(binary, repo, db, home, *pins) as call:
        def assert_current(previous_expected):
            for compact in (False, True):
                pack, size = call("knowledge.recall", query=query, budget=8192, compact=compact)
                refs = {ref["path"] if isinstance(ref, dict) else ref[4:].rsplit(":", 1)[0]
                        for finding in pack["findings"] for ref in finding["source_refs"]}
                assert size == pack["budget"]["used_bytes"] <= 8192
                assert current in refs and ((previous in refs) == previous_expected), pack
                assert ("eight hours" in json.dumps(pack)) == previous_expected, pack
                task, _ = call("code.task", query=query, sources=["knowledge"], lexical=True,
                               budget_bytes=8192, budget_tokens=2048, locations_only=compact)
                task_json = json.dumps(task["evidence"])
                assert current in task_json and ((previous in task_json) == previous_expected), task

        call("knowledge.build")
        assert_current(True)
        for field, review in (("partially_superseded_by", "pending"),
                              ("superseded_by", "revoked")):
            (repo / previous).write_text(
                original.replace("status: accepted", f"status: accepted\n{field}: [{Path(current).name}]")
            )
            assert_current(False)
            call("knowledge.build")
            assert_current(False)
            # Existing approvals require review after a source edit. Check
            # the extracted lifecycle status separately on a fresh index.
            with server(binary, repo, root / f"{field}.db", home, *pins) as fresh:
                fresh("knowledge.build")
                rows, _ = fresh("knowledge.query", query=query, include_candidates=True, limit=50)
                assert any(row["path"] == previous and row["review_state"] == review for row in rows), rows
        (repo / previous).write_text(original)
        call("knowledge.build")
        assert_current(True)
    return {"incoming_states": 2, "outgoing_current": 1}


def code_checks(call, head, sources):
    counts = {}
    for form, options in (
        ("legacy", {}),
        ("versioned", {"sources": ["code"], "expected_head": head}),
        ("federated", {"workspaces": ["default", "peer"]}),
    ):
        args = dict(query="quota_limit", lexical=True, budget_bytes=4096, budget_tokens=1024)
        original, n = call("code.task", **args, **options)
        compact, m = call("code.task", **args, **options, locations_only=True)
        for payload, size in ((original, n), (compact, m)):
            assert payload.pop("used_bytes") == size <= args["budget_bytes"]
            assert payload["untrusted"] and payload["limit_tokens"] == args["budget_tokens"]
        assert m < n
        rows = [item for item in compact["evidence"] if "handle" in item]
        assert rows, compact
        if form == "versioned":
            assert compact["schema"] == "memora.task-evidence/v2"
            assert compact["code_sources"]
        if form == "federated":
            assert {row["workspace"] for row in rows} == {"default", "peer"}, compact
        stale = None
        for row in rows:
            assert "excerpt" not in row, row
            alias = row.get("workspace", "default")
            result, _ = call("code.read", handle=row["handle"], workspace=alias)
            lines = row["lines"] if "lines" in row else [row["start"], row["end"]]
            path = compact["code_sources"][row["file"]]["path"] if "file" in row else row["path"]
            if alias == "default" and path == "usage.py":
                stale = row["handle"]
            assert (result["path"], result["start"], result["end"]) == (path, *lines)
            assert result["page_start"] == lines[0] and result["next_offset"] is None
            source = sources[alias][path].splitlines()
            assert result["text"] == "\n".join(source[lines[0] - 1:lines[1]])
            call("code.read", handle=row["handle"], workspace="peer" if alias == "default" else "default",
                 error=True)
        def comparable(payload):
            for row in payload["evidence"]:
                if "handle" in row:
                    row.pop("excerpt", None)
                    row.pop("handle")
            return payload
        assert stale, compact
        assert comparable(original) == comparable(compact), form
        counts[form] = {"full_bytes": n, "compact_bytes": m}
    return stale, counts


def location_budget_checks(call, head):
    for options in (
        {},
        {"sources": ["code"], "expected_head": head},
        {"workspaces": ["default", "peer"]},
    ):
        budget = dict(query="measure_pressure", lexical=True, budget_bytes=1024, budget_tokens=512)
        full, n = call("code.task", **budget, **options)
        compact, m = call("code.task", **budget, **options, locations_only=True)
        assert n == full["used_bytes"] <= 1024 and m == compact["used_bytes"] <= 1024
        assert full["limit_tokens"] == compact["limit_tokens"] == 512

        def intervals(payload):
            rows = [row for row in payload["evidence"] if "handle" in row]
            return [(row, row.get("lines") or [row["start"], row["end"]]) for row in rows]

        assert sum(b - a + 1 for _, (a, b) in intervals(compact)) > sum(
            b - a + 1 for _, (a, b) in intervals(full)), (options, full, compact)
        for row, bounds in intervals(compact):
            assert "excerpt" not in row
            branch = row.get("workspace", "default")
            result, _ = call("code.read", workspace=branch, handle=row["handle"])
            assert [result["start"], result["end"]] == bounds


def historical_validation_checks(binary, root):
    repo, db, home = root / "validation", root / "validation.db", root / "validation-home"
    checked = "src/limit[1].py"
    init_repo(repo, {checked: "limit = 7\n", "src/limit1.py": "limit = 8\n"})
    head = git(repo, "rev-parse", "HEAD")
    tools = ("handoff.prepare", "handoff.context", "handoff.refresh")
    options = [arg for tool in tools for arg in ("--pin-tool", tool)]
    common = dict(work_item={"title": "Review limit", "goal": "Record prior validation"},
                  reason="agent_switch", context_request={"include_memory": False})
    reports = [
        dict(name="Previous replay", reported_outcome="passed", execution_ref="report-41",
             source_commit=head, input_paths=[checked]),
        dict(name="Partial manual check", reported_outcome="inconclusive"),
        dict(name="Archived check", reported_outcome="failed", execution_ref="archive-15",
             source_commit="1" * len(head)),
    ]
    with server(binary, repo, db, home, *options) as call:
        old, _ = call("handoff.prepare", **common, idempotency_key="legacy")
        repeated, _ = call("handoff.prepare", **common, idempotency_key="legacy",
                           historical_validation=[])
        assert repeated["handoff_id"] == old["handoff_id"]
        legacy, _ = call("handoff.context", section="verification", handoff_id=old["handoff_id"])
        assert legacy["content"] == [
            dict(name="handoff checks", status="not_run", execution_ref=None, commit=None),
        ] and "validation_sources" not in legacy
        call("handoff.prepare", **common,
             historical_validation=[dict(reports[0], execution_ref="../local-runner")], error=True)
        result, _ = call("handoff.prepare", **common, historical_validation=reports,
                         idempotency_key="reports")
        call("handoff.prepare", **common, historical_validation=reports[:1],
             idempotency_key="reports", error=True)
    handoff_id = result["handoff_id"]
    args = dict(section="verification", handoff_id=handoff_id)
    content = [{"reported_at_handoff": report} for report in reports]

    def read(call, expected, **extra):
        page, size = call("handoff.context", **args, **extra)
        assert page["content"] == content, page
        assert page["validation_sources"] == [
            {"index": i, "source_state": state}
            for i, state in enumerate((expected, "unbound", "unavailable"))
        ], page
        return page, size

    (repo / "src/limit1.py").write_text("limit = 9\n")
    git(repo, "commit", "-qam", "Update an unrelated input")
    with server(binary, repo, db, home, *options) as call:
        first, full_size = read(call, "matching_committed_inputs")
        assert first["digest"] == result["context_pack"]["digest"]
        whole, _ = call("handoff.context", handoff_id=handoff_id)
        assert whole["content"]["verification"] == first["content"]
        assert "validation_sources" not in whole
        limited, _ = call("handoff.context", **args, max_bytes=32)
        assert limited["validation_sources_omitted"] == "page_budget"
        cursor, slices = limited["next_cursor"], [limited["content"]["text"]]
        while cursor is not None:
            page, _ = call("handoff.context", **args, cursor=cursor, max_bytes=32)
            assert "validation_sources" not in page and "validation_sources_omitted" not in page
            slices.append(page["content"]["text"])
            cursor = page["next_cursor"]
        assert json.loads("".join(slices)) == content

        (repo / checked).write_text("limit = 11\n")
        dirty, _ = read(call, "working_tree_changed")
        assert dirty["digest"] == first["digest"]
        git(repo, "commit", "-qam", "Update the declared input")
        call("handoff.refresh", handoff_id=handoff_id, expected_version=1)
        refreshed, _ = read(call, "committed_inputs_changed")
        assert refreshed["digest"] != first["digest"]
    return {"verification_page_bytes": full_size, "reports": len(reports)}


def historical_read_checks(binary, root):
    repo, db, home = root / "source-read", root / "source-read.db", root / "source-read-home"
    path = "nested/check[1].rs"
    init_repo(repo, {
        path: 'fn check() {\n    let password = (\n        "synthetic-value"\n    );\n    observe();\n}\n',
        "nested/check1.rs": "fn unrelated() {}\n",
    })
    head = git(repo, "rev-parse", "HEAD")
    tools = ("handoff.prepare", "handoff.context", "handoff.refresh")
    opts = [arg for tool in tools for arg in ("--pin-tool", tool)]
    args = dict(work_item={"title": "Preserve a read", "goal": "Resume source review"},
                reason="agent_switch", context_request={"include_memory": False})
    read = {"read_ref": "tool-44", "source_commit": head, "path": path, "start_line": 5,
            "lines": ["    observe();", "}"]}
    with server(binary, repo, db, home, *opts) as call:
        prepared, _ = call("handoff.prepare", **args, source_reads=[
            read, dict(read, start_line=3, lines=['        "synthetic-value"']),
            dict(read, start_line=1, lines=["fn changed() {"]),
        ])
        assert "source_observations" in prepared["context_pack"]["sections"]
        assert "source_observation_unavailable" in prepared["warnings"]
        old, _ = call("handoff.prepare", **args, idempotency_key="old-reader")
        repeated, _ = call("handoff.prepare", **args, idempotency_key="old-reader", source_reads=[])
        assert old["handoff_id"] == repeated["handoff_id"]
        old_page, _ = call("handoff.context", handoff_id=old["handoff_id"])
        assert "source_observations" not in old_page["content"]
    scope = dict(section="source_observations", handoff_id=prepared["handoff_id"])
    with server(binary, repo, db, home, *opts, code=False) as call:
        call("handoff.context", **scope, error=True)
        call("handoff.context", handoff_id=prepared["handoff_id"], error=True)
        call("handoff.prepare", **args, source_reads=[read], error=True)

    source = repo / path
    source.write_text("fn current() {}\n")
    git(repo, "commit", "-qam", "Change the observed file")
    with server(binary, repo, db, home, *opts) as call:
        page, count = call("handoff.context", **scope)
        assert page["content"] == [{"reported_read": read}]
        assert page["digest"] == prepared["context_pack"]["digest"]
        call("handoff.refresh", handoff_id=prepared["handoff_id"], expected_version=1)
        refreshed, _ = call("handoff.context", **scope)
        assert refreshed["content"] == page["content"]
        assert refreshed["digest"] != page["digest"]
        assert "source_observation_unavailable" in refreshed["warnings"]
    return {"source_observation_page_bytes": count, "delivered": len(page["content"])}


def check(binary, root):
    repo, peer, db, home = root / "project", root / "peer", root / "project.db", root / "home"
    sources = {
        "default": {
            "usage.py": "def quota_limit():\n    authorized = 9\n    return authorized\n",
            "fallback.py": "def quota_limit():\n    return 10\n",
        },
        "peer": {"usage.py": "def quota_limit():\n    threshold = 13\n    return threshold\n"},
    }
    # A long verified source block should be priced as a location from the
    # start, so available wire space can cover more lines under both caps.
    for branch in sources.values():
        branch["pressure.py"] = (
            "def measure_pressure():\n"
            + "".join(f"    pressure = {i} + pressure" + " + pressure" * 15 + "\n"
                      for i in range(15))
            + "    return pressure\n"
        )
    init_repo(repo, sources["default"])
    init_repo(peer, sources["peer"])
    command = lambda *args: memora(binary, repo, db, home, *args)
    command("code-index")

    def decision(text, path):
        mid = command("store", text, "--kind", "decision")
        command("review", str(mid), "approve")
        command("locus", str(mid), "--path", path, "--symbol", "quota_limit")
        return mid

    decisions = [
        decision("Preserve reserve capacity for premium traffic.", "usage.py"),
        decision("Hold spare capacity for background jobs.", "fallback.py"),
    ]
    head = git(repo, "rev-parse", "HEAD")
    pins = ["code.read", "memory.anchored", "memory.recall", "knowledge.recall", "graph.anchored",
            "session_handoff.create", "session_handoff.resume"]
    options = ["--workspace", f"peer={peer}"] + [arg for pin in pins for arg in ("--pin-tool", pin)]
    with server(binary, repo, db, home, *options) as call:
        stale, counts = code_checks(call, head, sources)
        location_budget_checks(call, head)
        keys = dict(path="usage.py", symbol="quota_limit")
        for tool in ("memory.anchored", "graph.anchored"):
            rows, _ = call(tool, **keys)
            assert [row["memory_id"] for row in rows] == decisions[:1], rows
            assert rows[0]["stable_id"], rows
        recall_args = dict(files=["usage.py"], symbols=["quota_limit"], budget=8192)
        pack, _ = call("knowledge.recall", query="Unexpected admission results", **recall_args)
        assert [row["id"] for row in pack["memory_context"]] == decisions[:1], pack
        compact_pack, compact_bytes = call("knowledge.recall", query="Unexpected admission results",
                                           compact=True, **recall_args)
        assert compact_pack["memory_context"] == pack["memory_context"]
        assert compact_pack["budget"]["used_bytes"] == compact_bytes
        assert compact_pack["schema_version"] == "memora.context-pack-compact/v1"
        assert "domain_context" not in compact_pack

        handoff_args = dict(
            source_session_id="capture-17", source_agent_id="fixture-writer", source_sequence=3,
            objective="Verify the quota_limit deployment", summary="Configuration review completed",
            decisions=["Use the staged deployment until the approval arrives"],
            pending_steps=["Run the peak traffic validation"],
            blockers=["Await the staging window"], changed_files=["usage.py"], head_commit=head,
        )
        handoff, _ = call("session_handoff.create", **handoff_args)

    # The successor runs in a different MCP process with the same persistent store.
    with server(binary, repo, db, home, *options) as call:
        # Handles belong to the capturing process and must not cross sessions.
        call("code.read", handle=stale, error=True)
        stale, _ = code_checks(call, head, sources)
        (repo / "usage.py").write_text(sources["default"]["usage.py"].replace("authorized = 9", "authorized = 8"))
        call("code.read", handle=stale, error=True)
        for tool in ("memory.anchored", "graph.anchored"):
            rows, _ = call(tool, **keys)
            assert rows == [], rows
            rows, _ = call(tool, path="fallback.py", symbol="quota_limit")
            assert [row["memory_id"] for row in rows] == decisions[1:], rows
        compact_pack, _ = call("knowledge.recall", query="Unexpected admission results",
                               compact=True, **recall_args)
        assert decisions[0] not in [item["id"] for item in compact_pack["memory_context"]]
        args = dict(id=handoff["portable_id"])
        full, n = call("session_handoff.resume", **args)
        brief, m = call("session_handoff.resume", **args, brief_only=True)
        assert n > m and brief["brief"] == full["brief"]
        assert brief["workspace_status"] == full["workspace"]["status"] == "dirty"
        assert brief["captured_at"] == handoff["created_at"]
        assert brief["brief"].index("Workspace at resume") < brief["brief"].index("At handoff")
        for state in [handoff_args["objective"], handoff_args["summary"],
                      *handoff_args["decisions"], *handoff_args["pending_steps"],
                      *handoff_args["blockers"], *handoff_args["changed_files"]]:
            assert state in brief["brief"], brief
        assert decisions[0] not in full["context_pack"]["memory_selected"]
        assert "reserve capacity for premium traffic" not in brief["brief"]
        counts["handoff"] = {"full_bytes": n, "compact_bytes": m}

        (repo / "admission.py").write_text("# External admission filter\n")
        git(repo, "add", "usage.py", "admission.py")
        git(repo, "commit", "-qm", "Update quota and admission")
        full, _ = call("session_handoff.resume", **args)
        brief, _ = call("session_handoff.resume", **args, brief_only=True)
        assert brief["workspace_status"] == "ahead"
        assert full["workspace"]["committed_delta"] == {
            "paths": ["usage.py", "admission.py"], "omitted_paths": 0,
        }
        assert "admission.py" in brief["brief"].split("At handoff", 1)[0]
        assert decisions[0] not in full["context_pack"]["memory_selected"]
        command("review", str(decisions[1]), "revoke")
        for tool in ("memory.anchored", "graph.anchored"):
            rows, _ = call(tool, path="fallback.py", symbol="quota_limit")
            assert rows == [], rows
        recall, _ = call("memory.recall", task="Hold spare capacity for background jobs.",
                         files=["fallback.py"], symbols=["quota_limit"])
        assert decisions[1] not in recall["selected"]
    counts["historical_validation"] = historical_validation_checks(binary, root)
    counts["historical_read"] = historical_read_checks(binary, root)
    counts["adr_frontmatter"] = adr_frontmatter_checks(binary, root)
    return counts


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/debug/memora"))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="memora-context-protocol-") as root:
        print(json.dumps(check(args.binary.resolve(), Path(root).resolve()), indent=2))


if __name__ == "__main__":
    main()
