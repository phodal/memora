use super::*;
use crate::WorkbenchHandle;
use std::fs;

fn approved(home: &std::path::Path) -> Result<(WorkbenchHandle, Vec<Value>)> {
    let db = home.join("local.db");
    let host = WorkbenchHandle::open(db.clone(), home.to_owned(), None)?;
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

    let target = home.join("consumer");
    fs::create_dir(&target)?;
    // Register the target without starting an unrelated code-index worker.
    Connection::open(&db)?.execute(
        "INSERT INTO workspace(path) VALUES(?)",
        [target.to_str().unwrap()],
    )?;
    Ok((host, keys))
}

#[test]
fn semantic_grant_warms_only_approved_inputs_without_a_delivery() -> Result<()> {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::time::{Duration, Instant};
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let (host, keys) = approved(&home)?;
    let db = Connection::open(home.join("local.db"))?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    memora_model::Settings {
        embedding: listener.local_addr()?.port(),
        ..Default::default()
    }
    .save(&db)?;
    for (key, semantic, summary) in [
        (&keys[0], false, "仅关键词规则"),
        (&keys[1], true, "需要独立检查"),
    ] {
        host.dispatch_json(
            &json!({"op":"grant_shared","grant":{
                "target":home.join("consumer"),"channel":"mcp","key":key,
                "semantic":semantic,"condition":summary,"summary":summary
            }}),
            None,
        )?;
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut stream = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5))
            }
            Err(e) => return Err(e.into()),
        }
    };
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut reader = BufReader::new(&stream);
    let mut length = 0;
    for header in reader.by_ref().lines() {
        let line = header?;
        if line.is_empty() {
            break;
        }
        if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = n.trim().parse()?;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let data: Value = serde_json::from_slice(&body)?;
    assert_eq!(
        data["input"],
        json!([
            "Memora",
            "需要独立检查",
            "需要独立检查 — 需要独立检查",
            "需要独立检查"
        ])
    );
    // No open write transaction while the loopback server is waiting.
    db.execute_batch("BEGIN IMMEDIATE; ROLLBACK;")?;
    let rows: Vec<_> = (0..4)
        .map(|i| json!({"index":i,"embedding":vec![1.;memora_model::DIM]}))
        .collect();
    let reply = json!({"model":memora_model::MODEL,"data":rows}).to_string();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
        reply.len()
    )?;
    loop {
        if let Ok(mut q) = db.prepare("SELECT count(*) FROM shared_vectors")
            && q.query_row([], |r| r.get::<_, i64>(0))? == 1
        {
            break;
        }
        assert!(Instant::now() < deadline, "missing prewarmed grant");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        db.query_row("SELECT count(*) FROM shared_receipt", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    Ok(())
}

#[test]
fn stale_selection_cannot_cross_revoke_regrant_or_expiry() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let (host, keys) = approved(&home)?;
    let key = &keys[0];
    let dispatch = |body: Value| host.dispatch_json(&body, None);
    let service = MemoraService::open(home.join("local.db"), home.join("consumer"))?;
    let target = home.join("consumer");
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
    let request = memora_context::ContextRequest::new("release", 4096);
    let (empty, confirmed) = service.recall_with_status(&request, Channel::Mcp, false, now)?;
    assert_eq!(empty["text"], "");
    assert!(!confirmed);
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

#[test]
fn cached_scores_still_obey_delivery_budget_receipts_and_revocation() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let (host, keys) = approved(&home)?;
    let target = home.join("consumer");
    let service = MemoraService::open(home.join("local.db"), &target)?;
    let db = service.connection();
    host.dispatch_json(
        &json!({"op":"grant_shared","grant":{
            "target":target,"channel":"mcp","key":keys[0],
            "condition":"release","summary":"Check the build"
        }}),
        None,
    )?;
    // Seed a completed semantic score without starting a model or a prewarm worker.
    db.execute("UPDATE shared_policy SET semantic=1", [])?;
    let now = memora_storage::unix_now();
    let mut req = memora_context::ContextRequest::new("How do we validate the build?", 4096);
    // Keep the port open without answering until the model deadline.
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    memora_model::Settings {
        embedding: listener.local_addr()?.port(),
        ..Default::default()
    }
    .save(db)?;
    let (empty, confirmed) = service.recall_with_status(&req, Channel::Mcp, false, now)?;
    assert_eq!(empty["text"], "");
    assert!(!confirmed);
    drop(listener);
    let candidates = eligible(db, service.project(), Channel::Mcp, now)?;
    assert_eq!(candidates.len(), 1);
    let key = cache::key(
        service.project(),
        Channel::Mcp,
        &candidates,
        &req.task,
        &memora_model::Settings::read(db)?,
    );
    service.shared_scores.insert(key, &[0.9], false, Some(0));
    let recall = |req: &memora_context::ContextRequest| service.recall_for(req, Channel::Mcp, now);
    let reference = &candidates[0].reference;
    assert_eq!(recall(&req)?["shared_context"], json!([reference]));
    // Reuse the score, but recompute delivery even when only formatting changed.
    req.task.push_str(" Please reply in English.");
    req.budget = 1;
    assert!(!recall(&req)?["text"].as_str().unwrap().contains(reference));
    req.budget = 4096;
    assert_eq!(recall(&req)?["shared_context"], json!([reference]));
    host.dispatch_json(&json!({"op":"ungrant_shared","reference":reference}), None)?;
    assert!(!recall(&req)?["text"].as_str().unwrap().contains(reference));
    assert_eq!(
        db.query_row("SELECT count(*) FROM shared_receipt", [], |r| r
            .get::<_, i64>(0))?,
        2
    );
    Ok(())
}

#[test]
fn miss_requires_equivalent_semantic_grants_and_matching_index_data() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let (host, keys) = approved(&home)?;
    let target = home.join("consumer");
    let service = MemoraService::open(home.join("local.db"), &target)?;
    let db = service.connection();
    for channel in ["hook", "mcp"] {
        host.dispatch_json(
            &json!({"op":"grant_shared","grant":{
                "target":target,"channel":channel,"key":keys[0],
                "condition":"release","summary":"Check the build"
            }}),
            None,
        )?;
    }
    db.execute("UPDATE shared_policy SET semantic=1", [])?;
    let now = memora_storage::unix_now();
    let candidates = eligible(db, service.project(), Channel::Hook, now)?;
    assert!(!service.reusable_miss(&candidates, now)?);
    db.execute(
        "INSERT INTO shared_facets SELECT id,x'01',x'02',x'03' FROM shared_grant",
        [],
    )?;
    assert!(service.reusable_miss(&candidates, now)?);
    db.execute(
        "UPDATE shared_facets SET data=x'04' WHERE grant_id=?",
        [candidates[0].id],
    )?;
    assert!(!service.reusable_miss(&candidates, now)?);
    db.execute("UPDATE shared_facets SET data=x'03'", [])?;
    db.execute(
        "UPDATE shared_grant SET summary='different' WHERE channel='mcp'",
        [],
    )?;
    assert!(!service.reusable_miss(&candidates, now)?);
    db.execute(
        "UPDATE shared_grant SET summary='Check the build' WHERE channel='mcp'",
        [],
    )?;
    assert!(service.reusable_miss(&candidates, now)?);
    host.dispatch_json(&json!({"op":"grant_shared","grant":{
        "target":target,"channel":"mcp","key":keys[1],"condition":"other","summary":"Additional rule"
    }}),None)?;
    assert!(!service.reusable_miss(&candidates, now)?);
    assert_eq!(
        db.query_row("SELECT count(*) FROM shared_receipt", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    Ok(())
}

#[test]
fn split_confirmation_rechecks_mcp_scope_without_delivering_mcp_records() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let (host, keys) = approved(&home)?;
    let target = home.join("consumer");
    let service = MemoraService::open(home.join("local.db"), &target)?;
    let db = service.connection();
    for channel in ["hook", "mcp"] {
        host.dispatch_json(
            &json!({"op":"grant_shared","grant":{
                "target":target,"channel":channel,"key":keys[0],
                "condition":"release","summary":"Check the build"
            }}),
            None,
        )?;
    }
    db.execute("UPDATE shared_policy SET semantic=1", [])?;
    let now = memora_storage::unix_now();
    let candidates = eligible(db, service.project(), Channel::Hook, now)?;
    // Exact terms in a background action should follow the same scope as semantic evidence.
    let literal = |task| matching::choose(&service, Channel::Hook, &candidates, task, false).chosen;
    assert!(literal("We completed the release. Separately, what about the budget?").is_empty());
    assert_eq!(literal("We completed the release. What is next?").len(), 1);
    let plan = Selection {
        channel: Channel::Hook,
        chosen: vec![candidates[0].clone()],
        candidates,
        checked_pair: true,
    };
    let reference = &plan.chosen[0].reference;
    let confirm = || service.confirm_delivery(&plan, std::slice::from_ref(reference), "hook", now);
    assert_eq!(confirm(), Some(true));
    host.dispatch_json(
        &json!({"op":"grant_shared","grant":{
            "target":target,"channel":"mcp","key":keys[1],
            "condition":"review","summary":"Use an isolated workspace"
        }}),
        None,
    )?;
    assert_eq!(confirm(), Some(false));
    host.dispatch_json(&json!({"op":"ungrant_shared","reference":reference}), None)?;
    assert_eq!(confirm(), None);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM shared_receipt WHERE surface='mcp'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    Ok(())
}

#[test]
fn local_approved_record_keeps_an_independent_lookup_available() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut service = MemoraService::open(tmp.path().join("local.db"), tmp.path())?;
    let now = memora_storage::unix_now();
    assert!(!service.has_other_recall_sources(now)?);
    let id = service.propose(
        "human",
        memora_memory::Proposal {
            kind: memora_memory::Kind::Constraint,
            topic: None,
            content: "Update the operations handbook".into(),
            valid_until: None,
            replaces: None,
        },
        now,
    )?;
    service.review(id, memora_memory::Review::Approve, "human", now)?;
    assert!(service.has_other_recall_sources(now)?);
    Ok(())
}

#[test]
fn failed_legacy_replay_blocks_delivery_but_keeps_revocation() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let (host, keys) = approved(&home)?;
    let target = home.join("consumer");
    let service = MemoraService::open(home.join("local.db"), &target)?;
    let db = service.connection();
    let now = memora_storage::unix_now();
    let grant = |key: &str, channel: &str| {
        host.dispatch_json(&json!({"op":"grant_shared","grant":{
       "target":target,"key":key,"channel":channel,"condition":"test trigger","summary":"Approved summary"
    }}),None)
    };
    let key = keys[0].as_str().unwrap();
    grant(key, "mcp")?;
    let digest = key.strip_prefix("exact:").unwrap();
    db.execute(
        "UPDATE pattern_review SET fingerprint=? WHERE fingerprint=?",
        params![digest, key],
    )?;
    let plan = service
        .shared_selection(Channel::Mcp, "test trigger", now, false)
        .expect("recoverable v1 approval");
    let reference = plan.chosen[0].reference.clone();
    let lost = "0".repeat(64);
    db.execute(
        "UPDATE pattern_review SET fingerprint=? WHERE fingerprint=?",
        params![lost, digest],
    )?;
    assert!(
        service
            .shared_selection(Channel::Mcp, "test trigger", now, false)
            .is_none()
    );
    assert!(!service.confirm_shared(
        &plan,
        std::slice::from_ref(&reference),
        "memory.recall",
        now
    ));
    let saved = host.dispatch_json(&json!({"op":"saved_patterns"}), None)?;
    assert!(
        saved["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["key"] == lost && i["state"] == "suspended")
    );
    assert_eq!(saved["grants"][0]["reference"], reference);
    assert!(grant(&lost, "hook").is_err());
    let after = host.dispatch_json(&json!({"op":"revoke_pattern","key":lost}), None)?;
    assert_eq!(after["grants"], json!([]));
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM shared_grant WHERE revoked IS NULL",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    Ok(())
}
