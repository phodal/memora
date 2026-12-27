use anyhow::Result;
use memora_code::CodeIndex;
use rusqlite::Connection;
use std::{fs, process::Command};

fn project(files: &[(&str, &str)]) -> Result<(tempfile::TempDir, Connection)> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    for (name, src) in files {
        fs::create_dir_all(root.join(name).parent().unwrap())?;
        fs::write(root.join(name), src)?;
    }
    for args in [vec!["init", "-q"], vec!["add", "."]] {
        assert!(
            Command::new("git")
                .current_dir(root)
                .args(args)
                .status()?
                .success()
        );
    }
    Ok((tmp, Connection::open_in_memory()?))
}

fn edges(db: &Connection, name: &str) -> Result<Vec<(String, Option<String>, String)>> {
    let mut stmt = db.prepare(
        "SELECT c.receiver, t.qualified, COALESCE(c.resolution,'')
         FROM code_call c LEFT JOIN code_symbol t ON t.id=c.target
         WHERE c.name=? ORDER BY c.line",
    )?;
    let rows = stmt
        .query_map([name], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

#[test]
fn receiver_method_and_trait_calls_resolve() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "src/lib.rs",
            r#"
pub struct CodeIndex;
impl CodeIndex {
    pub fn new() -> Self { Self }
    pub fn impact(&self) {}
}
pub struct ContextEngine { code: CodeIndex }
impl ContextEngine {
    pub fn code_index(&self) -> CodeIndex { CodeIndex }
    pub fn code_impact(&self) { self.code_index().impact(); }
}
pub trait Store { fn commit(&self); }
impl Store for CodeIndex { fn commit(&self) {} }
pub fn run(index: &CodeIndex) {
    index.impact();
    index.commit();
}
"#,
        ),
        (
            "tests/graph.rs",
            r#"
use fixture::CodeIndex;
#[test]
fn test_impact() {
    let index = CodeIndex::new();
    index.impact();
}
"#,
        ),
        (
            "Cargo.toml",
            "[package]\nname='fixture'\nversion='0.0.1'\nedition='2021'\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let impact = edges(&db, "impact")?;
    let resolved: Vec<_> = impact
        .iter()
        .filter(|(_, target, _)| target.as_deref() == Some("CodeIndex::impact"))
        .collect();
    assert_eq!(
        resolved.len(),
        3,
        "test, param, and chained callers: {impact:?}"
    );
    assert!(
        impact.iter().any(|(receiver, target, _)| {
            receiver == "index" && target.as_deref() == Some("CodeIndex::impact")
        }),
        "{impact:?}"
    );
    let report = index.impact("impact", Some("src/lib.rs"), 2)?;
    assert!(
        report.callers.iter().any(|n| n.symbol.is_test),
        "{report:?}"
    );
    assert!(
        report
            .callers
            .iter()
            .any(|n| n.symbol.qualified.contains("code_impact")),
        "{report:?}"
    );
    let neighbors = index.graph_neighbors("impact", Some("src/lib.rs"), "CALLS", "in", 1)?;
    assert!(!neighbors.neighbors.is_empty(), "{neighbors:?}");
    Ok(())
}

#[test]
fn unknown_common_methods_do_not_fan_out() -> Result<()> {
    let (tmp, db) = project(&[(
        "lib.rs",
        r#"
struct A; struct B;
impl A { fn new() {} fn clone(&self) {} fn len(&self) {} fn get(&self) {} }
impl B { fn new() {} fn clone(&self) {} fn len(&self) {} fn get(&self) {} }
fn mystery(x: Unknown) {
    x.new();
    x.clone();
    x.len();
    x.get();
}
"#,
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    for name in ["new", "clone", "len", "get"] {
        let found = edges(&db, name)?;
        assert!(
            found.iter().all(|(_, target, _)| target.is_none()),
            "{name} fanned out: {found:?}"
        );
    }
    Ok(())
}

#[test]
fn python_and_javascript_receivers_resolve() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "app.py",
            r#"
class CodeIndex:
    def impact(self):
        return 1
def run(index: CodeIndex):
    index.impact()
    local = CodeIndex()
    local.impact()
"#,
        ),
        (
            "app.ts",
            r#"
class Store {
  commit() {}
}
function run(store: Store) {
  store.commit();
  const local = new Store();
  local.commit();
}
"#,
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let impact = edges(&db, "impact")?;
    assert_eq!(
        impact
            .iter()
            .filter(|(_, target, _)| target.as_deref() == Some("CodeIndex::impact"))
            .count(),
        2,
        "{impact:?}"
    );
    let commit = edges(&db, "commit")?;
    assert_eq!(
        commit
            .iter()
            .filter(|(_, target, _)| target.as_deref() == Some("Store::commit"))
            .count(),
        2,
        "{commit:?}"
    );
    Ok(())
}

#[test]
fn unresolved_imports_and_wrappers_do_not_bind_local_methods() -> Result<()> {
    let (tmp, db) = project(&[(
        "lib.rs",
        r#"
use external::Store;
struct Store;
impl Store { fn commit(&self) {} }
struct Foo;
impl Foo { fn is_some(&self) {} }
fn imported(store: &Store) { store.commit(); }
fn wrapped(value: Option<Foo>) { value.is_some(); }
"#,
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let commit = edges(&db, "commit")?;
    assert!(
        commit.iter().all(|(_, target, _)| target.is_none()),
        "unresolved import linked a local namesake: {commit:?}"
    );
    let is_some = edges(&db, "is_some")?;
    assert!(
        is_some
            .iter()
            .all(|(_, target, _)| target.as_deref() != Some("Foo::is_some")),
        "Option receiver bound to Foo::is_some: {is_some:?}"
    );
    Ok(())
}

#[test]
fn snapshot_exports_only_resolved_calls() -> Result<()> {
    let (tmp, db) = project(&[(
        "lib.rs",
        "fn callee() {}\nfn caller() { callee(); Vec::new(); }\n",
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let snapshot = index.snapshot_ndjson()?;
    let mut calls = 0;
    let mut unresolved_edges = 0;
    let mut saw_header = false;
    for line in snapshot.lines() {
        if line.contains("\"record_type\":\"header\"")
            || line.contains("\"record_type\": \"header\"")
        {
            saw_header = line.contains("calls_resolved") && line.contains("resolution_rate");
        }
        if (line.contains("\"record_type\":\"relation\"")
            || line.contains("\"record_type\": \"relation\""))
            && (line.contains("\"type\":\"CALLS\"") || line.contains("\"type\": \"CALLS\""))
        {
            calls += 1;
            if line.contains("unresolved:") {
                unresolved_edges += 1;
            }
        }
    }
    assert_eq!(unresolved_edges, 0, "{snapshot}");
    assert_eq!(calls, 1, "{snapshot}");
    assert!(saw_header, "{snapshot}");
    assert!(
        snapshot.contains("internal_resolution_rate") && snapshot.contains("external_calls_total"),
        "{snapshot}"
    );
    Ok(())
}

#[test]
fn qualified_impl_paths_and_return_types_resolve() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "src/store.rs",
            "pub struct Store;\nimpl Store { pub fn commit(&self) {} }\n",
        ),
        (
            "src/lib.rs",
            r#"
pub mod store;
pub struct Holder { inner: store::Store }
impl crate::store::Store {
    pub fn open() -> Arc<Self> { todo!() }
}
impl Holder {
    pub fn store(&self) -> &store::Store { &self.inner }
    pub fn run(&self) { self.inner.commit(); self.store().commit(); }
}
use std::sync::Arc;
pub fn make() -> Arc<store::Store> { store::Store::open() }
pub fn go() { make().commit(); }
"#,
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let commit = edges(&db, "commit")?;
    assert_eq!(
        commit
            .iter()
            .filter(|(_, target, _)| target.as_deref() == Some("Store::commit"))
            .count(),
        3,
        "{commit:?}"
    );
    Ok(())
}

#[test]
fn inheritance_walks_up_not_down() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "app.py",
            r#"
class Parent:
    def ping(self):
        return 1
class Child(Parent):
    def only_child(self):
        return 2
    def run(self):
        self.ping()
def via_parent(item: Parent):
    item.only_child()
def via_child(item: Child):
    item.ping()
"#,
        ),
        (
            "app.ts",
            r#"
class Parent {
  ping() {}
}
class Child extends Parent {
  onlyChild() {}
  run() { this.ping(); }
}
function viaParent(item: Parent) { item.onlyChild(); }
function viaChild(item: Child) { item.ping(); }
"#,
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let ping = edges(&db, "ping")?;
    assert!(
        ping.iter()
            .filter(|(_, target, _)| target.as_deref() == Some("Parent::ping"))
            .count()
            >= 4,
        "subclass receivers should resolve parent methods: {ping:?}"
    );
    let child_only = edges(&db, "only_child")?;
    assert!(
        child_only
            .iter()
            .all(|(_, target, _)| target.as_deref() != Some("Child::only_child")),
        "parent-typed receiver linked to subclass method: {child_only:?}"
    );
    let only_child_ts = edges(&db, "onlyChild")?;
    assert!(
        only_child_ts
            .iter()
            .all(|(_, target, _)| target.as_deref() != Some("Child::onlyChild")),
        "parent-typed receiver linked to subclass method: {only_child_ts:?}"
    );
    Ok(())
}

#[test]
fn same_line_same_type_calls_stay_distinct() -> Result<()> {
    let (tmp, db) = project(&[(
        "lib.rs",
        r#"
struct Index;
impl Index { fn impact(&self) {} }
fn run(left: &Index, right: &Index) { left.impact(); right.impact(); }
"#,
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let impact = edges(&db, "impact")?;
    assert_eq!(impact.len(), 2, "{impact:?}");
    assert!(
        impact
            .iter()
            .all(|(_, target, _)| target.as_deref() == Some("Index::impact")),
        "{impact:?}"
    );
    let receivers: Vec<_> = impact
        .iter()
        .map(|(receiver, _, _)| receiver.as_str())
        .collect();
    assert!(
        receivers.contains(&"left") && receivers.contains(&"right"),
        "{impact:?}"
    );
    Ok(())
}

#[test]
fn named_javascript_callbacks_own_import_calls_without_duplicate_bindings() -> Result<()> {
    let (tmp, db) = project(&[
        ("path.js", "export default function makePath() {}"),
        (
            "xhr.js",
            r#"import makePath from './path.js';
export default ready && function () {
  return new Promise(function dispatchXhr() {
    makePath();
  });
}"#,
        ),
        (
            "http.ts",
            r#"import makePath from './path.js';
export default ready && function adapter() {
  return run(async function dispatchHttp() {
    makePath();
  });
}"#,
        ),
        ("bound.js", "const bound = function internal() {};"),
    ])?;
    let root = tmp.path().canonicalize()?;
    CodeIndex::new(&db, root.to_str().unwrap()).refresh()?;
    let mut stmt = db.prepare(
        "SELECT s.qualified,c.line FROM code_call c
         JOIN code_symbol s ON s.id=c.caller
         JOIN code_symbol t ON t.id=c.target
         WHERE t.name='makePath' AND c.resolution='explicit_import'
         ORDER BY s.qualified",
    )?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(
        rows,
        vec![
            ("adapter::dispatchHttp".into(), 4),
            ("dispatchXhr".into(), 4)
        ]
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM code_symbol WHERE name='internal'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    Ok(())
}

#[test]
fn script_test_runner_bindings_own_nested_calls_without_guessing_receivers() -> Result<()> {
    let node_suite = r#"import {test as exercise, type TestContext} from 'node:test';
import {normalizeDose} from './doses.js';
exercise('normalization', async (outer: TestContext) => {
  await outer.test('negative measurements', {timeout: 100}, async (inner: TestContext) => {
    normalizeDose(-1);
    inner.test('empty measurements', () => {
      normalizeDose(0);
    });
  });
  unknown.test('unrelated registration', () => {});
  function helper(outer) {
    outer.test('shadowed receiver', () => {});
  }
});
"#;
    let (tmp, db) = project(&[
        (
            "doses.js",
            "export function normalizeDose(x) { return Math.max(0, x); }",
        ),
        ("checks.ts", node_suite),
        (
            "checks.cjs",
            r#"const clinic = require('tap');
clinic.test('conversion', caseRunner => {
  caseRunner.test('rounding', () => {});
});
clinic.test('reassigned callback', other => {
  other = replacement;
  other.test('unverified binding', () => {});
});
"#,
        ),
        (
            "unknown.mjs",
            r#"import counter from './library.js';
counter.test('ordinary application method', () => {});
const require = factory;
const pretend = require('tap');
pretend.test('shadowed module loader', () => {});
"#,
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let test_names = || -> Result<Vec<String>> {
        let mut find =
            db.prepare("SELECT qualified FROM code_symbol WHERE is_test=1 ORDER BY qualified")?;
        Ok(find
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    };
    assert_eq!(
        test_names()?,
        [
            "conversion",
            "conversion::rounding",
            "normalization",
            "normalization::negative measurements",
            "normalization::negative measurements::empty measurements",
            "reassigned callback",
        ]
    );
    let impact = index.impact("normalizeDose", Some("doses.js"), 1)?;
    let callers: std::collections::BTreeSet<_> = impact
        .tests
        .iter()
        .map(|symbol| symbol.name.as_str())
        .collect();
    assert_eq!(
        callers,
        ["empty measurements", "negative measurements"].into()
    );

    // The recognized import is the evidence. Replacing it removes the test
    // identities and their impact classification after an incremental refresh.
    fs::write(
        root.join("checks.ts"),
        node_suite.replace("node:test", "./shim.js"),
    )?;
    index.refresh()?;
    assert_eq!(
        test_names()?,
        ["conversion", "conversion::rounding", "reassigned callback"]
    );
    assert!(
        index
            .impact("normalizeDose", Some("doses.js"), 1)?
            .tests
            .is_empty()
    );
    Ok(())
}

#[test]
fn rust_assertions_resolve_receivers_and_refresh_without_stale_edges() -> Result<()> {
    let source = "struct Allowed; impl Allowed { fn check(&self) -> bool { true } }
struct Other; impl Other { fn check(&self) -> bool { false } }
#[test] fn probe() {
    let value = Allowed {};
    assert!(value.check());
}";
    let (tmp, db) = project(&[("src/lib.rs", source)])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let sites = edges(&db, "check")?;
    assert_eq!(sites.len(), 1);
    assert_eq!(sites[0].1.as_deref(), Some("Allowed::check"), "{sites:?}");
    fs::write(
        root.join("src/lib.rs"),
        source.replace("value = Allowed", "value = Other"),
    )?;
    index.refresh()?;
    let after = edges(&db, "check")?;
    assert_eq!(after[0].1.as_deref(), Some("Other::check"));
    let clean = Connection::open_in_memory()?;
    CodeIndex::new(&clean, root.to_str().unwrap()).refresh()?;
    assert_eq!(after, edges(&clean, "check")?);
    fs::write(
        root.join("src/lib.rs"),
        source.replace("value.check()", "true"),
    )?;
    index.refresh()?;
    assert!(edges(&db, "check")?.is_empty());
    Ok(())
}

#[test]
fn rust_assertion_delimiters_and_awaited_operands_keep_relations() -> Result<()> {
    let (tmp, db) = project(&[(
        "src/lib.rs",
        r#"
struct Client;
impl Client {
    fn check(&self) -> bool { true }
    async fn ping(&self) -> bool { true }
}
#[test]
fn brackets() {
    let client = Client {};
    assert![client.check()];
    assert!{client.check()};
}
async fn probe(client: &Client) {
    assert!(client.ping().await);
}
"#,
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let check = edges(&db, "check")?;
    assert_eq!(
        check
            .iter()
            .filter(|(_, target, _)| target.as_deref() == Some("Client::check"))
            .count(),
        2,
        "{check:?}"
    );
    let ping_calls = edges(&db, "ping")?;
    assert!(
        ping_calls.is_empty(),
        "awaited assertion operand stored as CALLS: {ping_calls:?}"
    );
    let async_ping: i64 = db.query_row(
        "SELECT count(*) FROM code_rel r
         JOIN code_symbol s ON s.id=r.src
         JOIN code_symbol t ON t.id=r.target
         WHERE r.kind='ASYNC_CALLS' AND r.name='ping' AND t.qualified='Client::ping'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(async_ping, 1);
    Ok(())
}
