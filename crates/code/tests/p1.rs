use anyhow::Result;
use memora_code::CodeIndex;
use rusqlite::Connection;
use std::{fs, path::Path, process::Command};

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

#[test]
fn receiver_scopes_factories_and_fields() -> Result<()> {
    let (tmp, db) = project(&[(
        "lib.rs",
        r#"
struct One;
struct Two;
struct Factory;
impl Factory { fn build() -> Result<Two> {todo!()} }
impl One { fn open() -> Result<Self>{todo!()} fn commit(&self){} }
impl Two { fn commit(&self){} }
struct Owner { inner: Two }
impl Owner {
 fn via_field(&self) {self.inner.commit();}
}
fn exercise(arg:&Two) {
  let data = One::open()?;
  data.commit();
  {let data:Two=todo!(); data.commit();}
  {let data=unknown(); data.commit();}
  list.map(|data| data.commit());
  data.commit();
  let result=Factory::build()?;
  result.commit();
  arg.commit();
}
"#,
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let edges=db.prepare("SELECT c.line,t.qualified,c.resolution FROM code_call c LEFT JOIN code_symbol t ON t.id=c.target WHERE c.name='commit' ORDER BY c.line")?
        .query_map([],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,Option<String>>(1)?,r.get::<_,Option<String>>(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let names = edges
        .iter()
        .map(|r| r.1.as_deref().unwrap_or("?"))
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            "Two::commit",
            "One::commit",
            "Two::commit",
            "?",
            "?",
            "One::commit",
            "Two::commit",
            "Two::commit"
        ],
        "{edges:?}"
    );
    assert_eq!(edges[0].2.as_deref(), Some("field_type"));
    assert_eq!(edges[2].2.as_deref(), Some("local_type"));
    assert_eq!(edges[7].2.as_deref(), Some("parameter_type"));
    Ok(())
}

const BRIDGE: &str = "async function post(op,data){ return fetch('/rpc',{method:'POST',body:JSON.stringify({op,...data})}); }";
const RUST: &str = r#"
#[derive(Deserialize)]
#[serde(tag="op",rename_all="snake_case")]
enum Action { ReadNote, #[serde(rename="do_save")] Save, #[serde(skip)] Hidden }
struct Host;
impl Host {
 fn route(&self, request: Request){
  match (request.method(),request.url()) {
    (&Method::Post,"/rpc")=>{
      let Ok(msg)=serde_json::from_reader(request) else{return;};
      self.execute(msg);
    },
    _=>{}
  }
 }
 fn execute(&self, cmd:Action) {
    match cmd {
      Action::ReadNote=> read(), Action::Save=>save(), Action::Hidden=>hide(),
    }
 }
}
fn read(){}
fn save(){}
fn hide(){}
"#;

fn bridge() -> Result<(tempfile::TempDir, Connection)> {
    project(&[
        ("bridge.js", BRIDGE),
        (
            "view.js",
            "function preview(){post('read_note');} function persist(){post('do_save');} function secret(){post('hidden');} function dynamic(op){post(op);}",
        ),
        ("lib.rs", RUST),
    ])
}

#[test]
fn awaited_requests_retain_the_resolved_wrapper_and_literal_operation() -> Result<()> {
    let (tmp, db) = project(&[
        ("bridge.js", BRIDGE),
        (
            "view.js",
            r#"
async function fetchNote(){ return await post('read_note'); }
async function choose(op){ return await post(op); }
async function unrelated(client){ return await client.post('read_note'); }
"#,
        ),
        ("lib.rs", RUST),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let lookup = |q| index.search(q, 8, false, &[]);
    let hits = lookup("fetchNote")?;
    assert_eq!(hits.dispatches.len(), 1);
    let route = &hits.dispatches[0];
    assert_eq!(route.entry.name, "fetchNote");
    assert_eq!(route.wrapper.call_line, Some(2));
    assert_eq!(route.implementation.name, "read");
    assert_eq!(hits.hits[0].location.name, "fetchNote");
    for query in ["choose", "unrelated"] {
        assert!(lookup(query)?.dispatches.is_empty());
    }
    Ok(())
}

#[test]
fn route_requires_matching_transport_tag_operation_and_branch() -> Result<()> {
    let (tmp, db) = bridge()?;
    let root = tmp.path().canonicalize()?;
    assert!(
        Command::new("git")
            .current_dir(&root)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-qm",
                "bridge"
            ])
            .status()?
            .success()
    );
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let lookup = |q| index.search(q, 8, false, &[]);
    let hits = lookup("preview")?;
    assert_eq!(hits.hits[0].location.name, "preview");
    assert!(hits.hits[0].implementation_basis.is_none());
    let snapshot = index.snapshot_ndjson()?;
    assert!(snapshot.contains("HANDLES_ROUTE"), "{snapshot}");
    assert!(snapshot.contains("external:route:/rpc"), "{snapshot}");
    for snapshot in [
        index.snapshot_ndjson_profile(memora_code::IndexProfile::Fast)?,
        index.snapshot_revision_ndjson_profile("HEAD", memora_code::IndexProfile::Fast)?,
    ] {
        assert!(
            snapshot.contains("\"type\":\"HANDLES_ROUTE\""),
            "{snapshot}"
        );
        assert!(snapshot.contains("external:route:/rpc"), "{snapshot}");
    }
    let target = lookup("Which backend implements preview?")?;
    assert_eq!(target.hits[0].location.name, "read");
    assert_eq!(target.hits[0].implementation_basis, Some("dispatch"));
    for q in [
        "Who calls preview?",
        "Which test covers preview?",
        "Impact of changing preview?",
    ] {
        assert!(
            lookup(q)?
                .hits
                .iter()
                .all(|h| h.implementation_basis.is_none())
        );
    }
    let path = &hits.dispatches[0];
    assert_eq!(path.implementation.name, "read");
    assert_eq!(path.operation, "read_note");
    assert_eq!(path.wrapper.path, "bridge.js");
    assert_eq!(path.dispatcher.name, "Host::execute");
    assert!(hits.hits.iter().all(|h| h.location.name != "save"));
    assert_eq!(lookup("do_save")?.dispatches[0].implementation.name, "save");
    for q in ["dynamic", "secret", "hidden"] {
        assert!(lookup(q)?.dispatches.is_empty());
    }
    for source in [
        BRIDGE.replace("POST", "GET"),
        BRIDGE.replace("/rpc", "/different"),
        BRIDGE.replace("{op,", "{action:op,"),
    ] {
        fs::write(root.join("bridge.js"), source)?;
        let stale = lookup("preview")?;
        assert!(stale.dispatches.is_empty());
        assert!(stale.stale.contains(&"bridge.js".to_owned()));
        assert_eq!(index.refresh()?.reused, 2);
        assert!(lookup("preview")?.dispatches.is_empty());
        fs::write(root.join("bridge.js"), BRIDGE)?;
        index.refresh()?;
        assert_eq!(lookup("preview")?.dispatches.len(), 1);
    }
    assert!(
        index
            .with_expansion(false)
            .search("preview", 8, false, &[])?
            .dispatches
            .is_empty()
    );
    Ok(())
}

#[test]
fn conflicting_servers_are_not_guessed() -> Result<()> {
    let (tmp, db) = bridge()?;
    let root = tmp.path().canonicalize()?;
    fs::write(
        root.join(Path::new("other.rs")),
        RUST.replace("Host", "Other")
            .replace("read()", "alternate()"),
    )?;
    assert!(
        Command::new("git")
            .current_dir(&root)
            .args(["add", "other.rs"])
            .status()?
            .success()
    );
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert!(
        index
            .search("preview", 8, false, &[])?
            .dispatches
            .is_empty()
    );
    fs::remove_file(root.join("other.rs"))?;
    index.refresh()?;
    assert_eq!(index.search("preview", 8, false, &[])?.dispatches.len(), 1);
    Ok(())
}

#[test]
fn dispatch_follows_only_tracked_local_path_dependencies() -> Result<()> {
    let manifest = "[dependencies]\nnotes-core = { path = 'crates/core' }";
    let lib = "use notes_core::storage as db; mod api;";
    let api = RUST.replace("=> read()", "=> crate::db::read()");
    let (tmp, db) = project(&[
        ("bridge.js", BRIDGE),
        ("view.js", "function preview(){post('read_note');}"),
        ("Cargo.toml", manifest),
        ("src/lib.rs", lib),
        ("src/api.rs", &api),
        ("crates/core/src/lib.rs", "pub mod storage;"),
        ("crates/core/src/storage.rs", "pub fn read(){}"),
        ("crates/other/src/storage.rs", "pub fn read(){}"),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let lookup = || index.search("preview", 8, false, &[]);
    let hits = lookup()?;
    let route = &hits.dispatches[0];
    assert_eq!(route.implementation.path, "crates/core/src/storage.rs");
    assert_eq!(
        route.implementation.resolution.as_deref(),
        Some("path_dependency")
    );
    for (path, changed, original) in [
        ("Cargo.toml", "[dependencies]\nnotes-core='1'", manifest),
        (
            "Cargo.toml",
            "[dependencies]\nnotes-core={path='../outside'}",
            manifest,
        ),
        ("src/lib.rs", "mod api;", lib),
    ] {
        fs::write(root.join(path), changed)?;
        let stale = lookup()?;
        assert!(stale.dispatches.is_empty());
        assert!(stale.stale.contains(&path.to_owned()));
        assert_eq!(index.refresh()?.updated, 1);
        assert!(lookup()?.dispatches.is_empty());
        fs::write(root.join(path), original)?;
        index.refresh()?;
        assert_eq!(lookup()?.dispatches.len(), 1);
    }
    Ok(())
}

#[test]
fn source_beats_distribution_unless_explicitly_requested() -> Result<()> {
    let body = "export function normalizeHeaders() { return 'normalize headers'; }";
    let (tmp, db) = project(&[("dist/app.js", body), ("src/http.js", body)])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    for (q, path) in [
        ("normalizeHeaders", "src/http.js"),
        ("normalize headers", "src/http.js"),
        ("normalize headers dist/app.js", "dist/app.js"),
        ("normalize headers `dist/app.js`", "dist/app.js"),
        ("normalize headers without dist/app.js", "src/http.js"),
        ("normalize headers 不看 `dist/app.js`", "src/http.js"),
        ("normalize headers [link](dist/app.js)", "src/http.js"),
        ("normalize headers\n\n> dist/app.js", "src/http.js"),
    ] {
        let r = index.search(q, 6, false, &[])?;
        assert_eq!(r.hits[0].location.path, path, "{q}");
        assert_eq!(r.hits.len(), 2);
    }
    Ok(())
}

#[test]
fn forward_expansion_follows_verified_aliases_but_not_unused_imports() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "types.py",
            "class PayloadRecord:\n    pass\n\nclass UnusedRecord:\n    pass\n",
        ),
        (
            "handler.py",
            "from types import PayloadRecord as Entry, UnusedRecord\n\ndef handle(item: Entry):\n    # handle record update submission\n    return item\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let lookup = || index.search("handle record update submission", 12, false, &[]);
    let result = lookup()?;
    let deps = result
        .hits
        .iter()
        .filter_map(|hit| {
            hit.imported_from
                .as_ref()
                .filter(|edge| edge.target == hit.location.path)
        })
        .collect::<Vec<_>>();
    assert_eq!(deps.len(), 1, "{result:?}");
    assert_eq!(deps[0].local, "Entry");
    assert_eq!(deps[0].original, "PayloadRecord");
    // Neither unresolved alias collisions nor stale targets are usable evidence.
    db.execute(
        "INSERT INTO code_import(file,local,module,original,line)
        SELECT file,local,'unresolved',original,2 FROM code_import WHERE local='Entry'",
        [],
    )?;
    assert!(lookup()?.hits.iter().all(|h| h.imported_from.is_none()));
    db.execute("DELETE FROM code_import WHERE module='unresolved'", [])?;
    let target = root.join("types.py");
    let original = fs::read(&target)?;
    fs::write(&target, "class Replacement: pass\n")?;
    assert!(lookup()?.hits.iter().all(|h| h.imported_from.is_none()));
    fs::write(target, original)?;
    fs::write(root.join("handler.py"), "def handle(): pass\n")?;
    assert!(lookup()?.hits.iter().all(|h| h.imported_from.is_none()));
    Ok(())
}

#[test]
fn dependency_expansion_counts_distinct_definitions_against_the_link_limit() -> Result<()> {
    let aliases = (0..8)
        .map(|i| format!("from types import SharedRecord as Alias{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mentions = (0..8)
        .map(|i| format!("    seen{i} = Alias{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let handler = format!(
        "{aliases}\nfrom types import LaterRecord as Later\n\ndef handle():\n    item = Later\n{mentions}\n    return item\n"
    );
    let (tmp, db) = project(&[
        (
            "types.py",
            "class SharedRecord:\n    pass\n\nclass LaterRecord:\n    pass\n",
        ),
        ("handler.py", &handler),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let result = index.search("handle later record submission", 12, false, &[])?;
    let originals = result
        .hits
        .iter()
        .filter_map(|hit| {
            hit.imported_from
                .as_ref()
                .map(|edge| edge.original.as_str())
        })
        .collect::<Vec<_>>();
    assert!(
        originals.contains(&"LaterRecord"),
        "later distinct dependency lost to alias slots: {result:?}"
    );
    Ok(())
}

#[test]
fn implementation_query_follows_test_out_to_production() -> Result<()> {
    let (tmp, db) = project(&[(
        "src/lib.rs",
        "fn flush() {}\n#[test]\nfn test_delayed_delivery() { flush(); }\n",
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let exact = index.search("test_delayed_delivery", 8, false, &[])?;
    assert_eq!(exact.hits[0].location.name, "test_delayed_delivery");
    assert!(exact.hits[0].expanded_from.is_none());
    assert!(exact.hits.iter().any(|h| h.location.name == "flush"));
    let query = "how is delayed delivery implemented";
    let results = index.search(query, 8, false, &[])?;
    assert!(
        results.hits.iter().any(|hit| hit.location.name == "flush"
            && hit.expanded_from.as_ref().is_some_and(
                |link| link.name == "test_delayed_delivery" && link.direction == "callee"
            )),
        "{results:?}"
    );
    Ok(())
}

#[test]
fn mixed_requests_keep_implementation_and_requested_test_evidence() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "src/ledger.py",
            "def persist(value):\n    return value\n\ndef save_invoice(value):\n    return persist(value)\n\ndef submit(value):\n    return save_invoice(value)\n",
        ),
        (
            "tests/unit.py",
            "from src.ledger import save_invoice\n\ndef test_invoice_unit():\n    assert save_invoice(42) == 42\n",
        ),
        (
            "tests/integration.py",
            "from src.ledger import save_invoice\n\ndef test_invoice_integration():\n    assert save_invoice(42) == 42\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let names = |q: &str| -> Result<Vec<String>> {
        Ok(index
            .search_bilingual(q, 6, false)?
            .hits
            .into_iter()
            .map(|h| h.location.name)
            .collect())
    };
    assert_eq!(names("save_invoice")?[0], "save_invoice");
    for q in [
        "Show save_invoice implementation and tests",
        "save_invoice 实现和测试",
    ] {
        let hits = names(q)?;
        assert!(hits.iter().any(|n| n == "save_invoice"), "{q} {hits:?}");
        assert!(
            hits.iter().any(|n| n.starts_with("test_invoice")),
            "{q} {hits:?}"
        );
    }
    for q in [
        "save_invoice 看单元测试，不看集成测试",
        "Show save_invoice unit tests but not integration tests",
    ] {
        let hits = names(q)?;
        let first_test = hits.iter().find(|n| n.starts_with("test_invoice"));
        assert_eq!(
            first_test.map(String::as_str),
            Some("test_invoice_unit"),
            "{q} {hits:?}"
        );
    }
    Ok(())
}

#[test]
fn chinese_issue_recall_keeps_restart_batch_and_pending_together() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "src/service.rs",
            "pub fn restart_service() { println!(\"restart\"); }\n",
        ),
        (
            "src/batch.rs",
            "pub fn restart_pending_batch(batch: &mut Batch) {\n    if batch.state == Pending {\n        batch.state = Ready;\n        dispatch(batch);\n    }\n}\n",
        ),
        (
            "src/queue.rs",
            "pub fn waiting_queue() { println!(\"queue\"); }\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let query = "请检查系统在多种异常情况下服务重启后有批次停在等待执行";
    let result = index.search_bilingual(query, 8, false)?;
    assert!(
        result.hits.iter().take(3).any(|hit| {
            hit.location.path == "src/batch.rs"
                && hit.location.name == "restart_pending_batch"
                && hit.snippet.contains("batch.state == Pending")
                && hit.snippet.contains("dispatch(batch)")
        }),
        "{result:?}"
    );
    Ok(())
}
