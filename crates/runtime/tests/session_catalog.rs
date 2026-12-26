#![cfg(feature = "workbench")]
use anyhow::Result;
use memora_memory::{MemoryStore, Review};
use memora_runtime::WorkbenchHandle;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

fn write(file: &Path, rows: &[Value]) -> Result<()> {
    fs::create_dir_all(file.parent().unwrap())?;
    fs::write(
        file,
        rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
    )?;
    Ok(())
}
fn import(host: &WorkbenchHandle, paths: &[&Path]) -> Result<Value> {
    let mut v = host.dispatch_json(&json!({"op":"import_sessions","paths":paths}), None)?;
    let start = Instant::now();
    while v["running"] == true {
        assert!(start.elapsed() < Duration::from_secs(15));
        std::thread::sleep(Duration::from_millis(10));
        v = host.dispatch_json(&json!({"op":"session_progress"}), None)?;
    }
    for r in v["results"].as_array().unwrap() {
        assert!(r["error"].is_null(), "{r}")
    }
    Ok(v["results"].clone())
}
fn catalog(host: &WorkbenchHandle) -> Result<Value> {
    host.dispatch_json(&json!({"op":"session_catalog"}), None)
}

#[test]
fn bounded_discovery_groups_worktrees_and_does_not_import() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let main = home.join("main");
    let other = home.join("other");
    let admin = main.join(".git/worktrees/other");
    fs::create_dir_all(&admin)?;
    fs::create_dir_all(&other)?;
    fs::write(other.join(".git"), format!("gitdir: {}\n", admin.display()))?;
    fs::write(admin.join("commondir"), "../..\n")?;
    fs::write(admin.join("gitdir"), format!("{}/.git\n", other.display()))?;
    let meta = json!({"type":"session_meta","payload":{"cwd":main,"id":"same"}});
    let first = home.join(".codex/sessions/2026/12/01");
    for i in 0..130 {
        write(
            &first.join(format!("{i}.jsonl")),
            &[meta.clone(), json!({"content":"NEVER_PERSIST_BODY"})],
        )?;
    }
    write(
        &home.join(".claude/projects/slug/actual.jsonl"),
        &[
            json!({"type":"queue-operation","content":"NEVER_PERSIST_BODY"}),
            json!({"type":"user","cwd":other,"sessionId":"s","message":{"content":"NEVER_PERSIST_BODY"}}),
        ],
    )?;
    let beyond = home.join(".claude/projects/slug/beyond.jsonl");
    let mut rows = vec![json!({}); 32];
    rows.push(json!({"cwd":main}));
    write(&beyond, &rows)?;
    write(
        &first.join("missing.jsonl"),
        &[json!({"payload":{"cwd":home.join("gone")}})],
    )?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(first.join("0.jsonl"), first.join("linked.jsonl"))?;
    let db = home.join("test.db");
    let host = WorkbenchHandle::open(db.clone(), home.clone(), None)?;
    let v = catalog(&host)?;
    assert_eq!(v["agents"], json!({"codex":1,"claude":1}));
    assert_eq!(v["skipped"], 2);
    assert!(!v.to_string().contains("NEVER_PERSIST_BODY"));
    assert!(
        v["folders"]
            .as_array()
            .unwrap()
            .iter()
            .all(|f| f["repository"] == json!(main))
    );
    assert_eq!(catalog(&host)?["cached"], 132);
    let db = Connection::open(db)?;
    for table in ["workspace", "source_record", "source_document", "memory"] {
        assert_eq!(
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, i64>(0))?,
            0
        );
    }
    assert!(
        host.dispatch_json(&json!({"op":"import_sessions","paths":[main,home]}), None)
            .is_err()
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM workspace", [], |r| r.get::<_, i64>(0))?,
        0
    );
    Ok(())
}

#[test]
fn batch_append_rewrite_detach_and_reimport_are_scoped() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let a = home.join("a");
    let b = home.join("b");
    let c = home.join("c");
    for dir in [&a, &b, &c] {
        fs::create_dir_all(dir)?;
    }
    let db = home.join("test.db");
    let host = WorkbenchHandle::open(db.clone(), home.clone(), None)?;
    let codex = home.join(".codex/sessions/1.jsonl");
    let meta = json!({"type":"session_meta","payload":{"cwd":a,"id":"1"}});
    let msg = |s: &str| json!({"type":"response_item","payload":{"type":"message","role":"user","content":s}});
    write(&codex, &[meta.clone(), msg("durable first")])?;
    let claude = home.join(".claude/projects/b/2.jsonl");
    let turn = |p: &Path, s: &str| json!({"type":"user","cwd":p,"sessionId":"2","message":{"role":"user","content":s}});
    write(
        &claude,
        &[
            json!({"type":"queue-operation"}),
            turn(&b, "durable second"),
            turn(&c, "not selected"),
        ],
    )?;
    write(
        &home.join(".claude/projects/c/3.jsonl"),
        &[turn(&c, "not selected")],
    )?;
    fs::write(a.join("AGENTS.md"), "Forbidden to import on batch")?;
    let rows = import(&host, &[&a, &b, &a])?;
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert!(rows.as_array().unwrap().iter().all(|r| r["messages"] == 1));
    let db_read = Connection::open(&db)?;
    let count = |table: &str| {
        db_read.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| {
            r.get::<_, i64>(0)
        })
    };
    assert_eq!(count("workspace")?, 2);
    assert_eq!(count("source_record")?, 2);
    assert_eq!(count("memory")?, 0);
    let rows = import(&host, &[&a, &b])?;
    assert!(
        rows.as_array()
            .unwrap()
            .iter()
            .all(|r| r["unchanged"] == 1 && r["messages"] == 0)
    );
    write(
        &codex,
        &[
            meta.clone(),
            msg("durable first"),
            msg("appended"),
            json!({"type":"turn_context","payload":{"cwd":c}}),
            msg("not selected"),
        ],
    )?;
    let rows = import(&host, &[&a])?;
    assert_eq!(rows[0]["appended"], 1);
    assert_eq!(rows[0]["messages"], 1);
    assert_eq!(count("source_messages")?, 3);
    write(&codex, &[meta, msg("replacement")])?;
    assert_eq!(import(&host, &[&a])?[0]["snapshots"], 1);
    assert_eq!(count("source_messages")?, 2);
    let mut store = MemoryStore::open(&db, &a)?;
    store.scan(&home, false, 12)?;
    let id = db_read.query_row(
        "SELECT id FROM source_messages WHERE content='replacement'",
        [],
        |r| r.get::<_, i64>(0),
    )?;
    store.propose_source(id, "owner", 13)?;
    store.review(id, Review::Approve, "owner", 14)?;
    assert_eq!(import(&host, &[&a])?[0]["withdrawn"], 0);
    let det = host.dispatch_json(&json!({"op":"detach_sessions","path":a}), None)?;
    assert_eq!(det["withdrawn"], 1);
    assert_eq!(count("source_messages")?, 1);
    assert_eq!(
        db_read.query_row(
            "SELECT sources FROM supported_memory_v2 WHERE id=?",
            [id],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    assert_eq!(count("source_record WHERE role='document' AND live")?, 1);
    assert_eq!(import(&host, &[&a])?[0]["messages"], 1);
    write(&claude, &[turn(&c, "moved to a different project")])?;
    assert_eq!(import(&host, &[&b])?[0]["withdrawn"], 1);
    assert_eq!(count("source_messages")?, 1);
    fs::remove_file(codex)?;
    assert_eq!(import(&host, &[&a])?[0]["withdrawn"], 1);
    assert_eq!(count("source_messages")?, 0);
    Ok(())
}

#[test]
fn normal_scan_keeps_bound_other_slug_and_batch_invalidates_auto_brief() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let dir = home.join("repo/subdir");
    fs::create_dir_all(&dir)?;
    let db = home.join("test.db");
    let host = WorkbenchHandle::open(db.clone(), home.clone(), None)?;
    let file = home.join(".claude/projects/parent/session.jsonl");
    let turn = |s: &str| json!({"type":"user","cwd":dir,"sessionId":"s","message":{"role":"user","content":s}});
    write(&file, &[turn("one")])?;
    import(&host, &[&dir])?;
    let mut store = MemoryStore::open(&db, &dir)?;
    write(&file, &[turn("one"), turn("two")])?;
    let report = store.scan(&home, false, 20)?;
    assert_eq!((report.appended, report.withdrawn), (1, 0));
    let conn = store.connection();
    conn.execute_batch("INSERT INTO project_sync(workspace_id,minutes,next_at) SELECT id,5,2147483647 FROM workspace;
        INSERT INTO auto_brief(workspace_id,dirty) SELECT id,0 FROM workspace;")?;
    let dirty = || conn.query_row("SELECT dirty FROM auto_brief", [], |r| r.get::<_, bool>(0));
    import(&host, &[&dir])?;
    assert!(!dirty()?);
    write(&file, &[turn("one"), turn("two"), turn("three")])?;
    import(&host, &[&dir])?;
    assert!(dirty()?);
    assert!(
        host.dispatch_json(&json!({"op":"detach_sessions","path":dir}), None)
            .is_err()
    );
    fs::remove_file(file)?;
    assert_eq!(store.scan(&home, false, 25)?.withdrawn, 1);
    Ok(())
}
