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
        let mut other = msg.clone();
        other["message"]["content"] = json!("请创建一个独立 worktree");
        fs::write(source.join("turn.jsonl"), format!("{msg}\n{other}\n"))?;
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
    let mut keys = vec![];
    for index in 0..2 {
        for _ in 0..2 {
            let item = &report["items"][index];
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

        let key = &report["items"][index]["key"];
        keys.push(key.clone());
        dispatch(json!({"op":"review_pattern","paths":dirs,"key":key,"approve":true}))?;
    }
    let key = &keys[0];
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
    let select = || {
        service
            .shared_selection(Channel::Mcp, "release", now, true)
            .unwrap()
    };
    let confirm = |plan: &Selection| {
        service.confirm_shared(
            plan,
            std::slice::from_ref(&plan.chosen[0].reference),
            "memory.recall",
            now,
        )
    };
    grant()?;
    assert!(
        service
            .shared_selection(Channel::Mcp, "prerelease", now, true)
            .is_none()
    );
    let first = select();
    dispatch(json!({"op":"ungrant_shared","reference":first.chosen[0].reference}))?;
    grant()?;
    let second = select();
    assert_ne!(first.chosen[0].reference, second.chosen[0].reference);
    assert!(!confirm(&first));
    // A new conflict also invalidates a plan, even for a narrower query.
    let extra = |topic: &str| {
        dispatch(json!({"op":"grant_shared","grant":{
        "target":target,"key":keys[1],"channel":"mcp","condition":"review",
        "topic":topic,"summary":"Use an isolated workspace"}}))
    };
    let conflict = extra("RELEASE")?;
    assert!(
        conflict["grants"]
            .as_array()
            .unwrap()
            .iter()
            .all(|g| g["conflict"] == true)
    );
    assert!(!confirm(&second));
    assert!(
        service
            .shared_selection(Channel::Mcp, "release", now, false)
            .is_none()
    );
    dispatch(json!({"op":"ungrant_shared","reference":conflict["grants"][1]["reference"]}))?;
    extra("isolation")?;
    let conn = service.connection();
    let receipts = || {
        conn.query_row("SELECT count(*) FROM shared_receipt", [], |r| {
            r.get::<_, i64>(0)
        })
    };
    let mut req = memora_context::ContextRequest::new("release review", 4096);
    req.limit = Some(1);
    let one = service.recall_for(&req, Channel::Mcp, now)?;
    assert_eq!(one["shared_context"], json!([second.chosen[0].reference]));
    assert_eq!(receipts()?, 1);
    req.limit = None;
    req.budget = one["bytes"].as_u64().unwrap() as usize;
    assert_eq!(
        service.recall_for(&req, Channel::Mcp, now)?["shared_context"],
        one["shared_context"]
    );
    assert_eq!(receipts()?, 2);
    req.budget = 4096;
    let both = service.recall_for(&req, Channel::Mcp, now)?;
    assert_eq!(both["shared_context"].as_array().unwrap().len(), 2);
    assert_eq!(receipts()?, 4);
    let current = select();
    conn.execute(
        "UPDATE memory SET valid_until=?1 WHERE id IN (SELECT memory_id FROM shared_support)",
        [now],
    )?;
    assert!(!confirm(&current));
    assert_eq!(receipts()?, 4);
    Ok(())
}
