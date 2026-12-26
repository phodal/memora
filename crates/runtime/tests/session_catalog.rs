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

#[test]
fn cross_project_review_requires_independent_live_user_evidence() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let db = home.join("test.db");
    let host = WorkbenchHandle::open(db.clone(), home.clone(), None)?;
    let a = home.join("alpha");
    let b = home.join("beta");
    let c = home.join("gamma");
    let linked = home.join("linked");
    let admin = a.join(".git/worktrees/linked");
    fs::create_dir_all(&admin)?;
    fs::create_dir_all(&linked)?;
    fs::write(
        linked.join(".git"),
        format!("gitdir: {}\n", admin.display()),
    )?;
    fs::write(admin.join("commondir"), "../..\n")?;
    fs::write(admin.join("gitdir"), format!("{}/.git\n", linked.display()))?;
    for (idx, path) in [&a, &linked, &b, &c].iter().enumerate() {
        fs::create_dir_all(path)?;
        let agent = if idx % 2 == 0 { "claude" } else { "qoder" };
        // Same basename, no native ID. Separate paths must stay independent.
        let msg = |role: &str, s: &str| json!({"type":role,"cwd":path,"message":{"role":role,"content":s}});
        write(
            &home.join(format!(".{agent}/projects/{idx}/x.jsonl")),
            &[
                msg("user", "我偏好通过事件驱动来解耦"),
                msg("user", "请补充回归测试"),
                msg("user", "请创建一个独立 worktree"),
                msg("user", "不要复用这个组件"),
                msg("assistant", "请用真实数据进行测试"),
                msg("user", "优先使用 token 进行鉴权"),
                msg(
                    "user",
                    if idx == 2 {
                        "暂缓更新"
                    } else {
                        "统一采用领域模型管理实体"
                    },
                ),
            ],
        )?;
    }
    // A continuation copied to another checkout is still one session.
    for (file, dir) in [("copy1", &a), ("copy2", &b)] {
        write(
            &home.join(format!(".claude/projects/{file}/same.jsonl")),
            &[
                json!({"type":"user","cwd":dir,"sessionId":"shared","message":{"role":"user","content":"我偏好使用本地工具"}}),
            ],
        )?;
    }
    import(&host, &[&a, &linked, &b, &c])?;
    let paths = json!([a, linked, b]);
    let find =
        |dirs: &Value| host.dispatch_json(&json!({"op":"session_patterns","paths":dirs}), None);
    assert!(find(&json!([a, linked])).is_err());
    assert!(find(&json!([a, b, home])).is_err());
    let report = find(&paths)?;
    let items = report["items"].as_array().unwrap();
    assert_eq!(items.len(), 3, "{report}");
    assert_eq!(find(&json!([b, a, linked, a]))?, report);
    for item in items {
        assert_eq!(item["state"], "lead");
        assert_eq!(item["evidence"].as_array().unwrap().len(), 2);
        assert!(!item.to_string().contains(c.to_str().unwrap()));
    }
    assert!(
        host.dispatch_json(
            &json!({"op":"review_pattern","paths":paths,"key":items[0]["key"],"approve":true}),
            None
        )
        .is_err()
    );
    for n in 0..3 {
        for _ in 0..2 {
            let report = find(&paths)?;
            let item = &report["items"][n];
            let e = item["evidence"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["memory"].is_null())
                .unwrap();
            host.dispatch_json(&json!({"op":"confirm_pattern_source","paths":paths,"key":item["key"],"occurrence":e["occurrence"]}),None)?;
        }
    }
    let report = find(&paths)?;
    let items = report["items"].as_array().unwrap();
    assert!(items.iter().all(|i| i["state"] == "pending"));
    let review = |n: usize, approve: bool| {
        host.dispatch_json(
            &json!({"op":"review_pattern","paths":paths,"key":items[n]["key"],"approve":approve}),
            None,
        )
    };
    let saved = || host.dispatch_json(&json!({"op":"saved_patterns"}), None);
    assert_eq!(saved()?["items"], json!([]));
    review(0, true)?;
    assert!(review(0, true).is_err());
    review(1, false)?;
    assert_eq!(find(&paths)?["items"].as_array().unwrap().len(), 2);
    assert_eq!(saved()?["items"][0]["key"], items[0]["key"]);
    host.dispatch_json(&json!({"op":"revoke_pattern","key":items[0]["key"]}), None)?;
    assert_eq!(saved()?["items"], json!([]));
    assert!(review(1, true).is_err());
    host.dispatch_json(&json!({"op":"review_pattern","paths":paths,"key":items[2]["key"],"approve":true,"grouped":true}),None)?;
    assert_eq!(saved()?["items"].as_array().unwrap().len(), 1);
    let group = || -> Result<Value> { Ok(saved()?["items"][0]["group"].clone()) };
    let change = |project: &Path, member: bool, revision: i64| {
        host.dispatch_json(
        &json!({"op":"pattern_member","key":items[2]["key"],"project":project,"member":member,"revision":revision}),None)
    };
    let rev = group()?["revision"].as_i64().unwrap();
    assert_eq!(group()?["members"], json!([a, b]));
    assert!(change(&home, true, rev).is_err());
    change(&a, false, rev)?;
    assert!(change(&a, true, rev).is_err());
    assert_eq!(group()?["members"], json!([b]));
    change(&a, true, group()?["revision"].as_i64().unwrap())?;
    assert!(group()?["revision"].as_i64().unwrap() > rev);
    assert_eq!(group()?["members"], json!([a, b]));
    use memora_context::ContextRequest;
    use memora_runtime::{Channel, MemoraService, TaskRequest};
    for args in [
        vec!["init", "-q"],
        vec![
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.org",
            "commit",
            "-qm",
            "init",
            "--allow-empty",
            "--no-gpg-sign",
        ],
    ] {
        assert!(
            std::process::Command::new("git")
                .current_dir(&c)
                .args(args)
                .status()?
                .success()
        );
    }
    let service = MemoraService::open(&db, &c)?;
    let now = memora_storage::unix_now() + 60;
    let grant = |channel: &str, summary: &str| {
        host.dispatch_json(&json!({"op":"grant_shared","grant":{"key":items[2]["key"],"channel":channel,"condition":"交付验收","target":c,"summary":summary}}),None)
    };
    let rule = "请在独立环境重复核验";
    let recall = |channel, task: &str, budget| {
        service.recall_for(&ContextRequest::new(task, budget), channel, now)
    };
    let trigger = "交付验收";
    assert!(grant("cli", rule).is_err());
    change(&c, true, group()?["revision"].as_i64().unwrap())?;
    assert!(grant("cli", "/tmp/private").is_err());
    assert!(grant("cli", items[2]["evidence"][0]["quote"].as_str().unwrap()).is_err());
    grant("cli", rule)?;
    assert!(
        recall(Channel::Mcp, trigger, 4096)?
            .get("shared_context")
            .is_none()
    );
    assert!(
        recall(Channel::Cli, "unrelated", 4096)?
            .get("shared_context")
            .is_none()
    );
    assert!(
        recall(Channel::Cli, trigger, 16)?
            .get("shared_context")
            .is_none()
    );
    let hit = recall(Channel::Cli, trigger, 4096)?;
    assert_eq!(hit["shared_context"].as_array().unwrap().len(), 1);
    let text = hit["text"].as_str().unwrap();
    assert_eq!(text.matches(rule).count(), 1);
    assert_eq!(hit["bytes"], text.len());
    assert!(!hit.to_string().contains(home.to_str().unwrap()));
    assert_eq!(saved()?["grants"][0]["deliveries"], 1);
    let hook = r#"{"symbol":"交付验收"}"#;
    assert!(service.hook_pre_edit(hook, now).text.is_empty());
    let prompt = |text: &str| service.hook_prompt_submit(text, now).text;
    let event = |cwd: &Path, text: &str| {
        json!({"hook_event_name":"UserPromptSubmit","cwd":cwd,"prompt":text}).to_string()
    };
    let question = event(&c, "交付验收需要什么？");
    assert!(prompt(&question).is_empty());
    grant("hook", rule)?;
    assert!(service.hook_pre_edit(hook, now).text.contains(rule));
    for invalid in [
        hook.to_owned(),
        "not JSON".to_owned(),
        question.replace("UserPromptSubmit", "PreToolUse"),
        event(&linked, trigger),
        event(Path::new("."), trigger),
        event(&c, ""),
        event(&c, "unrelated"),
        event(&c, "交付验收 Authorization: Bearer example"),
        event(&c, &trigger.repeat(350)),
    ] {
        assert!(prompt(&invalid).is_empty());
    }
    let response: Value = serde_json::from_str(&prompt(&question))?;
    let output = &response["hookSpecificOutput"];
    assert_eq!(output["hookEventName"], "UserPromptSubmit");
    let text = output["additionalContext"].as_str().unwrap();
    assert_eq!(text.matches(rule).count(), 1);
    assert!(!text.contains("需要什么"));
    assert!(!text.contains(home.to_str().unwrap()));
    assert_eq!(saved()?["grants"][1]["deliveries"], 2);
    grant("mcp", rule)?;
    assert!(
        recall(Channel::Mcp, trigger, 4096)?["text"]
            .as_str()
            .unwrap()
            .contains(rule)
    );
    let task = TaskRequest {
        query: trigger,
        intent: "auto",
        budget: 4096,
        sessions: false,
        semantic: false,
        workspace: "default",
    };
    let page = service.task_for(Channel::Mcp, task, &mut Default::default(), now, None)?;
    assert_eq!(page.shared_context.len(), 1);
    assert_eq!(page.used_bytes, serde_json::to_vec(&page)?.len());
    // A local rule too large to deliver still rules out shared fallback.
    let mut writer = MemoraService::open(&db, &c)?;
    let id = writer.propose(
        "local",
        memora_memory::Proposal {
            kind: memora_memory::Kind::Decision,
            content: "交付验收必须遵循本项目约定".repeat(65),
            topic: None,
            valid_until: None,
            replaces: None,
        },
        now,
    )?;
    writer.review(id, Review::Approve, "local", now)?;
    let small = TaskRequest {
        budget: 1024,
        ..task
    };
    assert_eq!(
        service
            .context(&ContextRequest::new(trigger, small.budget), now)?
            .over_budget,
        [id]
    );
    let blocked = service.task_for(Channel::Mcp, small, &mut Default::default(), now, None)?;
    assert!(blocked.shared_context.is_empty());
    assert!(prompt(&event(&c, trigger)).is_empty());
    writer.review(id, Review::Revoke, "local", now)?;
    let wrong = MemoraService::open(&db, &linked)?;
    assert!(
        wrong
            .recall_for(&ContextRequest::new(trigger, 4096), Channel::Mcp, now)?
            .get("shared_context")
            .is_none()
    );
    let grants = saved()?["grants"].clone();
    assert_eq!(grants[2]["deliveries"], 2);
    host.dispatch_json(
        &json!({"op":"ungrant_shared","reference":grants[0]["reference"]}),
        None,
    )?;
    assert!(
        recall(Channel::Cli, trigger, 4096)?
            .get("shared_context")
            .is_none()
    );
    change(&c, false, group()?["revision"].as_i64().unwrap())?;
    change(&c, true, group()?["revision"].as_i64().unwrap())?;
    assert_eq!(saved()?["grants"], json!([]));
    assert!(prompt(&question).is_empty());
    assert!(
        recall(Channel::Mcp, trigger, 4096)?
            .get("shared_context")
            .is_none()
    );
    grant("mcp", rule)?;
    let audit = Connection::open(&db)?;
    let expire = |end: Option<i64>| {
        audit.execute("UPDATE memory SET valid_until=? WHERE id=(SELECT memory_id FROM shared_support LIMIT 1)",[end])
    };
    expire(Some(now))?;
    assert!(
        recall(Channel::Mcp, trigger, 4096)?
            .get("shared_context")
            .is_none()
    );
    expire(None)?;
    assert!(
        recall(Channel::Mcp, trigger, 4096)?
            .get("shared_context")
            .is_some()
    );
    host.dispatch_json(&json!({"op":"detach_sessions","path":b}), None)?;
    assert!(
        recall(Channel::Mcp, trigger, 4096)?
            .get("shared_context")
            .is_none()
    );
    assert_eq!(saved()?["items"], json!([]));
    assert!(review(2, true).is_err());
    let db = Connection::open(db)?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM memory", [], |r| r.get::<_, i64>(0))?,
        7
    );
    Ok(())
}

#[test]
fn import_large_tool_blocks_and_same_size_rewrite() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let db = home.join("test.db");
    let host = WorkbenchHandle::open(db.clone(), home.clone(), None)?;
    let project = home.join("project");
    fs::create_dir_all(&project)?;
    let file = home.join(".codex/sessions/2026/01/01/large.jsonl");
    let save = |label: &str| {
        write(
            &file,
            &[
                json!({"type":"session_meta","payload":{"cwd":project,"id":"session","extra":"x".repeat(2048)}}),
                json!({"type":"response_item","payload":{"type":"function_call_output","output":"y".repeat(131072)}}),
                json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"image","data":"z".repeat(4096)},{"type":"input_text","text":label}]}}),
                json!({"type":"turn_context","payload":{"cwd":home,"extra":"x".repeat(2048)}}),
                json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"outside"}]}}),
            ],
        )
    };
    save("original")?;
    let time = file.metadata()?.modified()?;
    assert_eq!(import(&host, &[&project])?[0]["messages"], 1);
    assert_eq!(import(&host, &[&project])?[0]["unchanged"], 1);
    let progress = host.dispatch_json(&json!({"op":"session_progress"}), None)?;
    assert_eq!(progress["processed"], 1);
    assert_eq!(progress["files"], 1);
    std::thread::sleep(Duration::from_millis(20));
    save("modified")?;
    fs::File::options()
        .write(true)
        .open(&file)?
        .set_modified(time)?;
    let changed = import(&host, &[&project])?;
    assert_eq!(changed[0]["snapshots"], 1);
    assert_eq!(
        Connection::open(db)?.query_row(
            "SELECT group_concat(content) FROM source_messages",
            [],
            |r| r.get::<_, String>(0)
        )?,
        "modified"
    );
    Ok(())
}

#[test]
fn first_memory_checks_preview_live_occurrence_and_project() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let a = home.join("alpha");
    let b = home.join("beta");
    let host = WorkbenchHandle::open(home.join("test.db"), home.clone(), None)?;
    let session = |id: &str, cwd: &Path| -> Result<()> {
        fs::create_dir_all(cwd)?;
        write(
            &home.join(format!(".codex/sessions/{id}.jsonl")),
            &[
                json!({"type":"session_meta","payload":{"cwd":cwd,"id":id}}),
                json!({"type":"response_item","payload":{"type":"message","role":"user","content":format!("use pnpm for {id}")}}),
            ],
        )
    };
    session("first", &a)?;
    let first = catalog(&host)?["folders"][0].clone();
    session("extra", &a)?;
    session("other", &b)?;
    let snapshot = json!({(a.to_str().unwrap()):first["snapshot"]});
    let err = host
        .dispatch_json(
            &json!({"op":"import_sessions","paths":[a],"snapshot":snapshot}),
            None,
        )
        .unwrap_err();
    assert!(err.to_string().contains("重新扫描"));
    import(&host, &[&a, &b])?;
    let records = |dir: &Path| {
        host.dispatch_json(
            &json!({"op":"session_records","paths":[dir],"search":"pnpm","offset":0}),
            None,
        )
    };
    let rows = records(&a)?;
    assert_eq!(rows["items"].as_array().unwrap().len(), 2);
    let row = &rows["items"][0];
    let pa = row["workspace"].as_i64();
    let pb = records(&b)?["items"][0]["workspace"].as_i64();
    let mut save = json!({"op":"save_project_memory","source":[row["document"],row["occurrence"]],"content":"Use pnpm for dependencies","kind":"decision"});
    assert!(host.dispatch_json(&save, pb).is_err());
    let id = host.dispatch_json(&save, pa)?["id"].clone();
    assert_eq!(
        host.dispatch_json(&json!({"op":"detail","id":id}), pa)?["memory"]["state"],
        "active"
    );
    host.dispatch_json(&json!({"op":"detach_sessions","path":a}), None)?;
    assert_eq!(records(&a)?["items"], json!([]));
    save["content"] = json!("Another decision");
    assert!(host.dispatch_json(&save, pa).is_err());
    save["source"] = Value::Null;
    assert!(host.dispatch_json(&save, pb)?["id"].is_number());
    let projects = host.dispatch_json(&json!({"op":"projects"}), None)?;
    let project = projects["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == json!(b))
        .unwrap();
    assert_eq!(project["active"], 1);
    assert_eq!(project["records"], 1);
    Ok(())
}

#[test]
fn failed_only_directory_is_retryable_without_a_phantom_project() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let a = home.join("healthy");
    let b = home.join("broken");
    let host = WorkbenchHandle::open(home.join("test.db"), home.clone(), None)?;
    for path in [&a, &b] {
        fs::create_dir_all(path)?;
        let name = path.file_name().unwrap().to_str().unwrap();
        let file = home.join(format!(".codex/sessions/{name}.jsonl"));
        write(
            &file,
            &[
                json!({"type":"session_meta","payload":{"cwd":path,"id":name}}),
                json!({"type":"response_item","payload":{"type":"message","role":"user","content":"run tests first"}}),
            ],
        )?;
        if path == &b {
            use std::io::Write;
            writeln!(fs::OpenOptions::new().append(true).open(file)?, "{{broken")?;
        }
    }
    let rows = import(&host, &[&a, &b])?;
    let bad = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == json!(b))
        .unwrap();
    assert_eq!(bad["errors"], 1);
    assert_eq!(bad["bound"], false);
    let status = host.dispatch_json(&json!({"op":"session_progress"}), None)?;
    assert_eq!(status["messages"], 1);
    let projects = host.dispatch_json(&json!({"op":"projects"}), None)?;
    assert_eq!(projects["projects"].as_array().unwrap().len(), 1);
    assert_eq!(projects["projects"][0]["path"], json!(a));
    let good = import(&host, &[&a])?;
    assert_eq!(good[0]["unchanged"], 1);
    assert_eq!(good[0]["messages"], 0);
    Ok(())
}
