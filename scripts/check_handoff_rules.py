"""Exercise live CLI review and stdio MCP against a disposable copy of Handoff."""
import json
import shutil
import sqlite3
import subprocess
import sys
import tempfile
from contextlib import contextmanager
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / "target/debug/memora"


@contextmanager
def client(project, db, actor, code=False, binary=None, *, recall_only=False):
    p = subprocess.Popen([binary or BIN, "--db", db, "--project", project, "mcp", "--agent", actor,
                          *(["--code"] if code else []), *(["--recall-only"] if recall_only else [])],
                         stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    seq = 0

    def rpc(method, params, notify=False):
        nonlocal seq
        seq += 1
        msg = dict(jsonrpc="2.0", method=method, params=params)
        if not notify:
            msg["id"] = seq
        p.stdin.write(json.dumps(msg) + "\n")
        p.stdin.flush()
        if not notify:
            reply = json.loads(p.stdout.readline())
            assert reply.get("id") == seq and "result" in reply, reply
            return reply["result"]

    def call(name, error=False, **args):
        r = rpc("tools/call", dict(name=name, arguments=args))
        assert bool(r.get("isError")) == bool(error), (name, r)
        value = r["content"][0]["text"]
        return value if error else json.loads(value)

    try:
        rpc("initialize", dict(protocolVersion="2025-06-18", capabilities={},
                               clientInfo=dict(name="handoff-study", version="1")))
        rpc("notifications/initialized", {}, True)
        yield call
    finally:
        p.stdin.close()
        p.wait(timeout=10)


def run(tmp):
    db, project = tmp / "rules.db", tmp / "workspace"
    work = "crates/handoff/src/work.rs"
    for path in [work, "src/mcp.rs", "src/mcp/handlers_workflow.rs", "src/lib.rs",
                 "Cargo.toml", "crates/runtime/Cargo.toml",
                 "crates/runtime/src/lib.rs", "crates/handoff/Cargo.toml", "crates/handoff/src/lib.rs",
                 "crates/runtime/src/work_ops.rs",
                 "crates/runtime/src/handoff_ops.rs", "crates/handoff/tests/work_lifecycle.rs"]:
        (project / path).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / path, project / path)
    # More tests than the projection limit. The implementation must survive.
    (project / "tests").mkdir()
    (project / "tests/bulk.rs").write_text("".join(
        f"#[test]\nfn regression_{i}() {{}}\n" for i in range(450)))
    subprocess.run(["git", "init", "-q"], cwd=project, check=True)
    subprocess.run(["git", "add", "."], cwd=project, check=True)
    subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.org",
                    "commit", "-qm", "Fixture"], cwd=project, check=True)

    def cli(*args, error=None):
        result = subprocess.run([BIN, "--db", db, "--project", project, "knowledge", *args],
                                capture_output=True, text=True)
        if error:
            assert result.returncode and error in result.stderr, result
        else:
            assert result.returncode == 0, result.stderr
            return json.loads(result.stdout)

    # Module-specific expectations belong only to this oracle. Production
    # discovery receives neither the names nor the desired business sentences.
    def claims(operation="WorkStore::complete"):
        hits = cli("query", operation, "--candidates", "--limit", "50")
        matched = [n for n in hits if n["source"].startswith("claim:")
                   and n["name"].startswith(operation + " · ")]
        return {n["name"].split()[-1]: n for n in matched}

    def preserves_work_item_status(rule):
        # A literal event is evidence about this operation, not proof that
        # unrelated code can never update the referenced item.
        assert "work_item_closed=false" in rule["summary"]
        assert "UPDATE handoff" in rule["evidence"]

    def requires_version_and_lease(rule):
        assert all(name in rule["evidence"] for name in
                   ["require_version", "require_lease_owner", "version=?", "lease_owner=?"])

    report = cli("build")
    with sqlite3.connect(db) as conn:
        calls = conn.execute("""
            SELECT c.name, t.qualified, c.resolution, c.inferred_type FROM code_call c
            JOIN code_symbol s ON s.id=c.caller JOIN code_file f ON s.file=f.id
            LEFT JOIN code_symbol t ON t.id=c.target
            WHERE f.path='src/mcp/handlers_workflow.rs' AND c.name LIKE '%handoff%' AND c.receiver='db'
        """).fetchall()
        assert len(calls) == 21 and all(
            (target, how, owner) == ("MemoraService::" + name, "imported_impl", "MemoraService")
            for name, target, how, owner in calls), calls
    initial = claims()
    rule = initial["event"]
    guard = initial["guarded_write"]
    assert rule["review_state"] == guard["review_state"] == "pending"
    preserves_work_item_status(rule)
    requires_version_and_lease(guard)
    rid, query = rule["id"], "work_item_closed"
    links = cli("inspect", rid)["outgoing"]
    assert any(r["kind"] == "enforced_by" for r in links)
    test = next(r for r in links if r["kind"] == "asserted_by_test" and
                "prepare_accept_complete_does_not_close_work_item" in r["evidence"])
    assert test["review_state"] == "pending"

    with client(project, db, "codex") as call:
        def recall(q=query):
            return json.dumps(call("knowledge.recall", query=q), ensure_ascii=False)

        def prepare(enabled=True):
            pack = call("handoff.prepare", work_item=dict(title="Review", goal=query),
                        reason="review", target=dict(agent="codex"),
                        context_request=dict(query=query, include_domain=enabled, include_memory=False))
            return dict(handoff_id=pack["handoff_id"])

        def domain(key):
            return call("handoff.context", section="domain_context", **key)["content"]

        assert rid not in recall() and not domain(prepare())
        assert not call("knowledge.expand", id=rid, mode="explain")["nodes"]
        cli("review", guard["id"], "reject")
        assert guard["id"] not in recall("expected_version")
        cli("review", guard["id"], "reopen")
        call("knowledge.recall", query=query, include_candidates=True, error=True)
        cli("review", rid, "approve")
        assert cli("inspect", rid)["reviews"][0]["target_digest"] == rule["digest"]
        assert rule["summary"] in recall() and guard["id"] not in recall("handoff.complete")
        assert rule["summary"] in recall("完成交接的 work_item_closed 取值是什么")
        assert rule["evidence"] in recall()
        assert rid not in recall("unrelatedzzz")
        with client(project, db, "codex", code=True) as with_code:
            pack = with_code("knowledge.recall", query=query)
            assert rid in json.dumps(pack) and guard["id"] not in json.dumps(pack)
        assert not domain(prepare(False))
        other = tmp / "other-project"
        other.mkdir()
        with client(other, db, "codex") as isolated:
            assert rid not in json.dumps(isolated("knowledge.recall", query=query))
        # The link to a test is separately reviewed. Editing the test removes
        # that link from live expansion without removing implementation evidence.
        def related():
            return [r["id"] for r in call("knowledge.expand", id=rid, mode="explain")["relations"]]

        assert test["id"] not in related()
        test_path = project / "crates/handoff/tests/work_lifecycle.rs"
        original_test = test_path.read_text()
        test_path.write_text(original_test + "\n// changed\n")
        cli("review", test["id"], "approve", error="code evidence changed")
        test_path.write_text(original_test)
        cli("review", test["id"], "approve")
        assert test["id"] in related()
        test_path.write_text(original_test + "\n// changed\n")
        assert test["id"] not in related() and rid in recall()
        test_path.write_text(original_test)
        key = prepare()
        item = domain(key)[0]
        assert item["id"] == rid and item["review"]["target_digest"] == rule["digest"]
        assert item["review"]["actor"] == "local" and item["origin"] == "static_analysis"
        assert item["evidence"] == rule["evidence"]
        evidence = call("handoff.context", section="evidence", **key)["content"]
        assert any(e["locator"].get("domain_id") == rid and
                   e["source_digest"] == rule["source_digest"] for e in evidence)
        cli("review", rid, "revoke")
        assert rid not in recall() and not domain(prepare())
        assert call("handoff.get", **key)["freshness"] == "stale"
        assert "stale_domain" in call("handoff.context", error=True, **key)
        cli("review", rid, "reopen")
        cli("review", rid, "approve")
        cli("build")
        key = prepare()
        assert domain(key)[0]["id"] == rid
        original = (project / work).read_text()
        changed = original.replace('"work_item_closed": false', '"work_item_closed": true')
        assert changed != original
        (project / work).write_text(changed)
        assert rid not in recall() and not domain(prepare())
        cli("review", guard["id"], "approve", error="code evidence changed")
        assert call("handoff.get", **key)["freshness"] == "stale"
        call("handoff.context", section="domain_context", error=True, **key)
        call("handoff.refresh", expected_version=1, **key)
        assert not domain(key)
        cli("build")
        assert "work_item_closed=true" in claims()["event"]["summary"]
        assert claims()["guarded_write"]["id"] != guard["id"]
        cli("review", rid, "approve", error="superseded")
        history = cli("inspect", rid)
        assert history["node"]["review_state"] == "revoked" and len(history["reviews"]) == 4
        # The old audit flag alone is insufficient if another write was added.
        event = '        self.append_event(\n            &tx,\n            handoff_id,\n            "completed",'
        write = '        tx.execute("UPDATE handoff_work_item SET status=1", [])?;\n'
        extra = original.replace(event, write + event)
        assert extra != original
        (project / work).write_text(extra)
        cli("build")
        assert rid != claims()["event"]["id"]
        assert claims()["event"]["review_state"] == "pending"
        assert "UPDATE handoff_work_item" in claims()["transaction"]["summary"]
        (project / work).write_text(original)
        cli("build")
        assert claims()["event"]["review_state"] == "pending"
        assert rid not in recall()
    renamed = original.replace("WorkStore", "TransferStore")
    (project / work).write_text(renamed)
    cli("build")
    assert not claims()
    other_rules = claims("TransferStore::complete")
    preserves_work_item_status(other_rules["event"])
    requires_version_and_lease(other_rules["guarded_write"])
    with sqlite3.connect(db) as conn:
        assert conn.execute("SELECT count(*) FROM memory").fetchone()[0] == 0
    print(f"PASS: {len(calls)} typed MCP calls, {report['nodes']} nodes, {len(initial)} patterns. "
          "CLI review, MCP recall, revoke, edit, stale snapshot, refresh and rebuild verified.")


if __name__ == "__main__":
    if len(sys.argv) > 1:
        BIN = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory() as temp:
        run(Path(temp))
