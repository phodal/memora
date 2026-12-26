"""Isolated Rust discovery benchmark. Score only after all three reports exist."""
import argparse
import json
import re
import shutil
import sqlite3
import subprocess
import tempfile
from pathlib import Path

from check_handoff_rules import client

ROOT = Path(__file__).resolve().parents[1]
MODULES = ("handoff", "memory", "code")


def collect(tmp, args):
    project, db = tmp / "project", tmp / "discovery.db"
    project.mkdir()
    # Source inputs only. Skip docs, prior snapshots, external tests and personal data.
    paths = subprocess.check_output(
        ["git", "ls-files", "-z", "Cargo.toml", *(f"crates/{m}/Cargo.toml" for m in MODULES),
         *(f"crates/{m}/src" for m in MODULES)], cwd=ROOT, text=True).split("\0")
    # Pick up new Rust source files in an uncommitted development checkout.
    paths += subprocess.check_output(
        ["git", "ls-files", "-z", "--others", "--exclude-standard",
         *(f"crates/{m}/src" for m in MODULES)], cwd=ROOT, text=True).split("\0")
    for path in sorted(set(paths) - {""}):
        source = ROOT / path
        if source.suffix not in {'.rs', '.toml', '.sql'} or not source.is_file() or source.is_symlink():
            continue
        (project / path).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, project / path)
    for cmd in [["init", "-q"], ["add", "."], ["-c", "user.name=Test",
                "-c", "user.email=test@example.org", "commit", "-qm", "Frozen fixture"]]:
        subprocess.run(["git", *cmd], cwd=project, check=True)
    base = [args.binary, "--project", project, "--db", db, "knowledge"]
    results = {}
    # Analyze all sources together before consulting module labels.
    joint = subprocess.check_output([*base, "discover"])
    if args.out:
        args.out.mkdir(parents=True, exist_ok=True)
        (args.out / "joint.json").write_bytes(joint)
    results["joint"] = json.loads(joint)
    for module in MODULES:
        cmd = [*base, "discover", "--scope", f"crates/{module}"]
        if args.llm_port:
            cmd.extend(["--llm-port", str(args.llm_port), "--limit", str(args.limit), "--stage"])
        raw = subprocess.check_output(cmd)
        if args.out:
            args.out.mkdir(parents=True, exist_ok=True)
            (args.out / f"{module}.json").write_bytes(raw)
        results[module] = json.loads(raw)
    subprocess.run([*base, "build"], stdout=subprocess.DEVNULL, check=True)
    with sqlite3.connect(db) as conn:
        assert not conn.execute("SELECT 1 FROM knowledge_node WHERE present=1 "
                                "AND source LIKE 'claim:%' AND review_state!='pending'").fetchone()
        assert conn.execute("SELECT count(*) FROM memory").fetchone()[0] == 0
    check_renamed(args, tmp, project, results["joint"]["architecture"])
    receipts = check_boundaries(args.binary, project, db)
    if args.out:
        (args.out / "verified.json").write_text(json.dumps(receipts, indent=2, ensure_ascii=False))
    return results


def check_renamed(args, tmp, project, original):
    """Metamorphic check on source text. The renamed fixture need not compile."""
    names = {table: f"relation_{i:02}" for i, table in enumerate(
        sorted(set(original["matrix"]) - {"sqlite_master"}))}
    owners = {s["operation"].split("::")[0] for s in original["symbols"].values()
              if "::" in s["operation"] and s["operation"][0].isupper()}
    names.update({ty: f"Type{i:03}" for i, ty in enumerate(sorted(owners))})
    for i, module in enumerate(MODULES):
        names.setdefault(module, f"module_{i}")

    def mask(text):
        return re.sub(r"\b[A-Za-z_][a-zA-Z0-9_]*\b", lambda m: names.get(m[0], m[0]), text)

    renamed = tmp / "renamed"
    for path in project.rglob("*"):
        rel = path.relative_to(project)
        if rel.parts[0] == ".git" or not path.is_file():
            continue
        dest = renamed / mask(str(rel))
        dest.parent.mkdir(exist_ok=True, parents=True)
        dest.write_text(mask(path.read_text()))
    for command in [["init", "-q"], ["add", "."]]:
        subprocess.run(["git", *command], cwd=renamed, check=True)
    raw = subprocess.check_output([args.binary, "--project", renamed, "--db", tmp / "renamed.db",
                                   "knowledge", "discover"])
    if args.out:
        (args.out / "renamed.json").write_bytes(raw)
        (args.out / "renaming.json").write_text(json.dumps(names, indent=2))
    actual = json.loads(raw)["architecture"]

    def groups(view, kind, convert):
        return sorted((convert(g["anchor"]), sorted(map(convert, g["entities"])),
                       sorted(convert(view["symbols"][cmd]["operation"]) for cmd in g["commands"]),
                       sorted(map(convert, g.get("common_writes", [])))) for g in view[kind])

    for kind in ["aggregates", "contexts"]:
        assert groups(original, kind, mask) == groups(actual, kind, str), kind
    def invariants(view, convert):
        def witness(obs):
            path = view["paths"][obs["path"]]
            steps = [path["entry"], *(s["target"] for s in path["steps"])]
            scope = obs.get("applicability", {})
            actors = sorted((convert(view["symbols"][view["paths"][key]["entry"]]["operation"]), value)
                            for key, value in scope.get("actor_paths", {}).items())
            return (obs["reason"], tuple(convert(view["symbols"][s]["operation"]) for s in steps),
                    tuple(scope.get(k) for k in ("verdict", "operation", "target", "actor", "reason")), actors)

        return sorted((rule["kind"], convert(rule["constraint"]), sorted(map(convert, rule["tables"])),
                       [sorted(map(witness, rule[group])) for group in ("supports", "exceptions", "unknown")])
                      for rule in view["invariants"])

    assert invariants(original, mask) == invariants(actual, str)
    print(f"PASS: boundary and invariant samples unchanged after renaming {len(names)} identifiers")


def check_boundaries(binary, project, db):
    """Use a disposable copy only. Check before/after an unindexed working-tree edit."""
    def cli(*args):
        return json.loads(subprocess.check_output(
            [binary, "--project", project, "--db", db, "knowledge", *args]))

    cases = [("handoff", "aggregate", "handoff_event", "crates/handoff/src/work.rs"),
             ("memory", "aggregate", "memory", "crates/memory/src/domain.rs"),
             ("CodeIndex", "context", "code_symbol", "crates/code/src/revision.rs"),
             ("handoff", "invariant · predicate · version:parameter", "version", "crates/handoff/src/work.rs"),
             ("memory", "invariant · transition · state:Memory::transition", "transition",
              "crates/memory/src/domain.rs"),
             ("code_chunk,code_module,code_vector", "invariant · affected_rows · vector",
              "code_vector", "crates/code/src/automatic.rs")]
    receipts = []
    with client(project, db, "codex", binary=binary) as call:
        for anchor, kind, query, source in cases:
            name = f"{anchor} · {kind}"
            nodes = cli("query", kind.split()[0], "--candidates", "--limit", "50")
            node = next(n for n in nodes if n["name"] == name)
            target = node["id"]
            assert node["review_state"] == "pending"
            proof = cli("inspect", target)["boundary"]
            assert source in proof["files"]
            if kind.startswith("invariant"):
                assert proof["invariant"]["supports"]
                for obs in proof["invariant"]["exceptions"]:
                    assert obs["path"] in proof["paths"]
                    assert obs["applicability"]["verdict"]
                    assert all(k in proof["paths"] for k in obs["applicability"]["actor_paths"])
            def recalled():
                return target in json.dumps(call("knowledge.recall", query=query))
            assert not recalled()
            cli("review", target, "approve")
            assert recalled(), name
            key = call("handoff.prepare", work_item=dict(title="Verify", goal=query),
                       reason="review", target=dict(agent="codex"),
                       context_request=dict(query=query, include_domain=True, include_memory=False))
            params = dict(handoff_id=key["handoff_id"], section="domain_context")
            assert target in json.dumps(call("handoff.context", **params))
            path = project / source
            original = path.read_bytes()
            try:
                path.write_bytes(original + b"\n// edited during verification\n")
                assert not recalled()
                assert "stale_domain" in call("handoff.context", error=True, **params)
            finally:
                path.write_bytes(original)
            cli("review", target, "revoke")
            assert not recalled()
            receipts.append(dict(name=name, id=target, digest=node["digest"], edited=source,
                                 files=proof["files"], checks=["pending_hidden", "approved_recalled",
                                 "handoff_snapshot", "edit_hidden", "stale_domain", "revoked_hidden"]))
    print("PASS: boundary review, MCP recall, Handoff snapshot, stale evidence and revocation")
    return receipts


def score(reports):
    joint = reports["joint"]
    arch = joint["architecture"]
    names = {k: v["operation"] for k, v in arch["symbols"].items()}
    paths = {(names[p["entry"]], *(names[s["target"]] for s in p["steps"]))
             for p in arch["paths"].values()}
    assert ("MemoryStore::review", "decide", "Memory::transition") in paths
    assert ("WorkStore::complete", "WorkStore::append_event") in paths
    assert ("CodeIndex::refresh_tree", "CodeIndex::refresh_watched",
            "CodeIndex::refresh_inner", "CodeIndex::replace_file") in paths
    assert ("CodeIndex::refresh_and_optimize", "CodeIndex::refresh_inner",
            "CodeIndex::replace_file") in paths
    def invariant(kind, constraint, table):
        return next(rule for rule in arch["invariants"] if rule["kind"] == kind
                    and rule["constraint"] == constraint and table in rule["tables"])

    for rule in arch["invariants"]:
        for key in ("supports", "exceptions", "unknown"):
            for obs in rule[key]:
                assert obs["fact"] in arch["paths"][obs["path"]]["facts"]
                assert all(k in arch["paths"] for k in obs["via"] + obs["entries"])
    version = invariant("predicate", "version:parameter", "handoff")
    assert {names[arch["paths"][o["path"]]["entry"]] for o in version["exceptions"]} == {
        "WorkStore::recover_due", "WorkStore::release_expired_lease"}
    assert not invariant("increment", "version", "handoff")["exceptions"]
    scopes = {}
    for rule in arch["invariants"]:
        for item in rule["exceptions"]:
            scope = item["applicability"]
            op = names[arch["paths"][item["path"]]["entry"]]
            scopes.setdefault(op, set()).add((scope["verdict"], scope["operation"]))
            if op == "WorkStore::release_expired_lease":
                assert scope["actor"] == "mixed"
                assert {names[arch["paths"][k]["entry"]]: v for k, v in scope["actor_paths"].items()} == {
                    "WorkStore::recover": "parameter", "WorkStore::recover_due": "fixed"}
            if op == "decide":
                assert scope["projection"] == "m.replaces" and scope["bindings"]["id"] == ["old"]
    for op, expected in {
        "WorkStore::release_expired_lease": ("likely_exception", "guarded_recovery"),
        "WorkStore::recover_due": ("needs_review", "recovery_candidate"),
        "HandoffStore::expire_due": ("likely_exception", "bulk_expiry"),
        "WorkStore::link_session_handoff": ("needs_review", "other_fields"),
        "MemoryStore::publish_brief": ("likely_exception", "fill_missing"),
        "decide": ("likely_exception", "companion_update"),
    }.items():
        assert scopes[op] == {expected}, (op, scopes[op])
    print("PASS: applicability and actor evidence checked on six divergent writes")
    transition = invariant("transition", "state:Memory::transition", "memory")
    assert any(o["reason"] == "literal_assignment" for o in transition["exceptions"])
    vectors = invariant("affected_rows", "vector", "code_vector")
    assert len(vectors["supports"]) == 3 and not vectors["exceptions"]
    print(f"joint: {len(arch['invariants'])} invariant candidates")
    aggregates = {g["anchor"]: g for g in arch["aggregates"]}
    assert {"handoff", "handoff_event"} <= set(aggregates["handoff"]["common_writes"])
    assert {"memory", "audit"} <= set(aggregates["memory"]["common_writes"])
    for anchor in ("CodeIndex", "WorkStore", "MemoryStore"):
        assert any(g["anchor"] == anchor for g in arch["contexts"])
    for row in arch["matrix"].values():
        for access in row["reads"] + row["writes"]:
            assert access["fact"] in arch["paths"][access["path"]]["facts"]
    print(f"joint: {len(paths)} distinct call sequences, {len(arch['matrix'])} tables, "
          f"{len(aggregates)} aggregates, {len(arch['contexts'])} context hypotheses")
    for module in MODULES:
        data = reports[module]
        assert all(s["path"].startswith(f"crates/{module}/")
                   for s in data["architecture"]["symbols"].values())
        ops = data["operations"]
        facts = sum(len(o["facts"]) for o in ops)
        patterns = sum(len(o["candidates"]) for o in ops)
        for op in ops:
            assert op["path"].startswith(f"crates/{module}/")
            ids = {f["id"] for f in op["facts"]}
            for proposal in op["candidates"] + [d["candidate"] for d in op["diagnostics"]]:
                assert proposal["fact_ids"] and set(proposal["fact_ids"]) <= ids
        print(f"{module}: {facts} facts, {patterns} static proposals, "
              f"{data['staged'] or 0} staged model proposals, {len(data['model_errors'])} errors")

    def has(module, operation, pattern, *terms, diagnostic=False):
        matches = [candidate for op in reports[module]["operations"] if op["operation"] == operation
                   for candidate in ([d["candidate"] for d in op["diagnostics"]]
                                     if diagnostic else op["candidates"]) if candidate["pattern"] == pattern]
        assert any(all(t in c["statement"] for t in terms) for c in matches), (operation, terms)

    has("handoff", "WorkStore::complete", "event", "work_item_closed=false")
    has("handoff", "WorkStore::refresh", "branch_check", "if current.status", "require_lease_owner")
    has("handoff", "WorkStore::refresh", "branch_check", "else of current.status", "require_refresh_actor")
    has("handoff", "WorkStore::complete", "guarded_write", "require_version", "require_lease_owner")
    for action, state in [("Approve", "Active"), ("Reject", "Rejected"),
                          ("Revoke", "Revoked"), ("Reopen", "Pending")]:
        has("memory", "Memory::transition", "mapping", action, f"Ok({state})")
    has("memory", "Memory::transition", "branch_check", "Approve", "current == self.replaces")
    has("memory", "MemoryStore::propose_with_scope", "branch_check", "prev.topic == p.topic")
    has("code", "AutoQueue::commit_if", "conditional_write", "wanted=1")
    has("code", "AutoQueue::commit_if", "checks", "batch.0.len() == vectors.len()", "active()")
    has("code", "AutoQueue::commit_if", "branch_check", "n == 1", diagnostic=True)
    has("code", "CodeIndex::dependencies", "branch", "verify", "edge.source", "edge.target", diagnostic=True)
    print("PASS: regression expectations evaluated after discovery")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/memora")
    parser.add_argument("--llm-port", type=int)
    parser.add_argument("--limit", type=int, default=5)
    parser.add_argument("--out", type=Path)
    options = parser.parse_args()
    with tempfile.TemporaryDirectory() as temp:
        score(collect(Path(temp), options))
