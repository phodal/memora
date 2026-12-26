use super::*;
use crate::WorkbenchHandle;
use std::fs;

#[test]
fn stale_selection_cannot_cross_revoke_regrant_or_expiry() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let db = home.join("local.db");
    let host = WorkbenchHandle::open(db.clone(), home.clone(), None)?;
    let dispatch = |body: Value| host.dispatch_json(&body, None);
    let dirs = [home.join("first"), home.join("second")];
    for (i, dir) in dirs.iter().enumerate() {
        fs::create_dir(dir)?;
        let source = home.join(format!(".claude/projects/{i}"));
        fs::create_dir_all(&source)?;
        let msg = json!({"type":"user","sessionId":format!("id{i}"),"cwd":dir,
            "message":{"role":"user","content":"请补充回归测试"}});
        fs::write(source.join("turn.jsonl"), format!("{msg}\n"))?;
    }
    let mut batch = dispatch(json!({"op":"import_sessions","paths":dirs}))?;
    for _ in 0..500 {
        if batch["running"] == false {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        batch = dispatch(json!({"op":"session_progress"}))?;
    }
    assert_eq!(batch["running"], false);
    let mut report = dispatch(json!({"op":"session_patterns","paths":dirs}))?;
    for _ in 0..2 {
        let item = &report["items"][0];
        let source = item["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["memory"].is_null())
            .unwrap();
        report = dispatch(
            json!({"op":"confirm_pattern_source","paths":dirs,"key":item["key"],"occurrence":source["occurrence"]}),
        )?;
    }
    let key = &report["items"][0]["key"];
    dispatch(json!({"op":"review_pattern","paths":dirs,"key":key,"approve":true}))?;
    let target = home.join("consumer");
    fs::create_dir(&target)?;
    // Register the target without starting an unrelated code-index worker.
    Connection::open(&db)?.execute(
        "INSERT INTO workspace(path) VALUES(?)",
        [target.to_str().unwrap()],
    )?;
    let service = MemoraService::open(&db, &target)?;
    let grant = || {
        dispatch(
            json!({"op":"grant_shared","grant":{"target":target,"key":key,"channel":"mcp","condition":"release","summary":"Include regression coverage"}}),
        )
    };
    let now = memora_storage::unix_now();
    let select = || -> Result<Rule> {
        find(
            service.connection(),
            service.project(),
            Channel::Mcp,
            "release",
            now,
        )?
        .ok_or_else(|| anyhow::anyhow!("expected an active grant"))
    };
    let confirm =
        |rule: &Rule| service.confirm_shared(rule, Channel::Mcp, "memory.recall", "release", now);
    grant()?;
    assert!(
        service
            .shared_candidate(Channel::Mcp, "prerelease", now)
            .is_none()
    );
    let first = select()?;
    dispatch(json!({"op":"ungrant_shared","reference":first.reference}))?;
    grant()?;
    let second = select()?;
    assert_ne!(first.reference, second.reference);
    assert!(!confirm(&first));
    let conn = service.connection();
    conn.execute(
        "UPDATE memory SET valid_until=?1 WHERE id IN (SELECT memory_id FROM shared_support)",
        [now],
    )?;
    assert!(!confirm(&second));
    assert_eq!(
        conn.query_row("SELECT count(*) FROM shared_receipt", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    Ok(())
}
