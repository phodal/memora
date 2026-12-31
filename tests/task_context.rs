#![cfg(feature = "code")]
use anyhow::Result;
use memora::{
    Kind, MemoraService, Proposal, Review,
    code::NavigationSession,
    runtime::{TaskContext, TaskRequest},
};
use std::{fs, path::Path, process::Command};

fn git(root: &Path, args: &[&str]) {
    git_at(root, args, None);
}

fn git_at(root: &Path, args: &[&str], stamp: Option<&str>) {
    let mut command = Command::new("git");
    command.current_dir(root).args([
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "commit.gpgSign=false",
    ]);
    if let Some(stamp) = stamp {
        command
            .env("GIT_AUTHOR_DATE", stamp)
            .env("GIT_COMMITTER_DATE", stamp)
            .args(["-c", "core.autocrlf=false"]);
    }
    let output = command.args(args).output().unwrap();
    assert!(output.status.success(), "{:?}", output);
}

fn fixture(root: &Path) -> Result<()> {
    git(root, &["init", "-q"]);
    fs::create_dir(root.join("tests"))?;
    fs::write(root.join("pay.rs"), "pub fn retry_payment() -> u8 { 1 }")?;
    fs::write(
        root.join("charge.rs"),
        "pub fn charge() -> u8 { retry_payment() }",
    )?;
    fs::write(
        root.join("tests/pay.rs"),
        "fn test_retry_payment() {assert_eq!(retry_payment(),2);}",
    )?;
    fs::write(
        root.join("README.md"),
        "# Payment guide\nAlways call retry_payment.",
    )?;
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "Add payment"]);
    fs::write(root.join("pay.rs"), "pub fn retry_payment() -> u8 { 2 }")?;
    git(
        root,
        &[
            "commit",
            "-qam",
            "Change payment retry",
            "-m",
            "避免重复支付 during timeout",
        ],
    );
    Ok(())
}

fn task(
    db: &MemoraService,
    nav: &mut NavigationSession,
    q: &str,
    budget: usize,
    sessions: bool,
) -> Result<TaskContext> {
    let pack = db.task_context(
        TaskRequest {
            query: q,
            intent: "auto",
            budget,
            sessions,
            semantic: false,
            workspace: "default",
        },
        nav,
        50,
    )?;
    assert_eq!(serde_json::to_vec(&pack)?.len(), pack.used_bytes);
    assert!(pack.used_bytes <= budget);
    Ok(pack)
}

fn proposal(text: &str) -> Proposal {
    Proposal {
        kind: Kind::Decision,
        content: text.into(),
        valid_until: None,
        topic: None,
        replaces: None,
    }
}

#[test]
fn task_links_live_sources_to_history_and_only_approved_rules() -> Result<()> {
    let root = tempfile::tempdir()?;
    fixture(root.path())?;
    let mut db = MemoraService::open(":memory:", root.path())?;
    let active = db.propose("review", proposal("retry_payment must use jitter"), 1)?;
    db.review(active, Review::Approve, "owner", 2)?;
    let pending = db.propose("review", proposal("retry_payment private_pending"), 3)?;
    db.connection().execute(
        "INSERT INTO evidence VALUES(?,'codex','a.jsonl','1','user',NULL,'test',1)",
        [pending],
    )?;
    let mut nav = NavigationSession::default();
    let pack = task(&db, &mut nav, "why retry_payment", 4096, false)?;
    assert_eq!(pack.intent, "why");
    let delta = &pack.evidence[0]["history"]["files"][0];
    assert_eq!(delta["added"], 1);
    assert_eq!(delta["removed"], 1);
    assert_eq!(pack.evidence[0]["source"], "commit");
    assert_eq!(
        pack.evidence[0]["history"]["commit"],
        pack.head.as_ref().unwrap().as_str()
    );
    let text = serde_json::to_string(&pack)?;
    for key in [
        "避免重复支付",
        "body_changed",
        "pay.rs",
        "charge.rs",
        "tests/pay.rs",
        "README.md",
        "approved_memory",
        "jitter",
    ] {
        assert!(text.contains(key), "{key} missing: {text}");
    }
    assert!(!text.contains("private_pending"));
    let limited = task(&db, &mut nav, "should retry_payment", 1024, false)?;
    assert_eq!(limited.evidence[0]["source"], "approved_memory");
    assert!(limited.omitted > 0);
    let local = task(&db, &mut nav, "retry_payment", 8192, true)?;
    assert!(local.evidence.iter().any(|v| v["source"] == "local_session"
        && v["excerpt"].as_str().unwrap().contains("private_pending")));
    db.review(active, Review::Revoke, "owner", 4)?;
    let next = task(&db, &mut nav, "为什么避免重复支付", 4096, false)?;
    assert_eq!(next.intent, "why");
    assert!(next.evidence.iter().any(|e| e["path"] == "pay.rs"));
    assert!(next.evidence.iter().any(|e| e["source"] == "commit"));
    assert!(!serde_json::to_string(&next)?.contains("jitter"));
    let same = task(&db, &mut nav, "retry_payment", 4096, false)?;
    assert!(!serde_json::to_string(&same)?.contains("jitter"));
    assert!(task(&db, &mut nav, "retry_payment", 1023, false).is_err());
    Ok(())
}

#[test]
fn task_keeps_approved_passage_under_shared_wire_budget() -> Result<()> {
    let root = tempfile::tempdir()?;
    fixture(root.path())?;
    let mut db = MemoraService::open(":memory:", root.path())?;
    let key = "retry_payment: violet gateway jitter prevents duplicate charges.";
    let content = format!(
        "支付重试规则\n{}\n{key}\n{}",
        "Routine archival message. ".repeat(180),
        "Routine details. ".repeat(60),
    );
    let content = content.trim();
    let id = db.propose("review", proposal(content), 1)?;
    db.review(id, Review::Approve, "owner", 2)?;
    let pending = db.propose(
        "review",
        proposal("retry_payment violet gateway pending rule"),
        3,
    )?;
    let mut nav = NavigationSession::default();
    let mut fetch = |db: &MemoraService| {
        db.task_context_with_tokens(
            TaskRequest {
                query: "retry_payment violet gateway jitter",
                intent: "should",
                budget: 4096,
                sessions: false,
                semantic: false,
                workspace: "default",
            },
            &mut nav,
            50,
            Some(4096),
        )
    };
    let pack = fetch(&db)?;
    let wire = serde_json::to_string(&pack)?;
    assert_eq!(pack.used_bytes, wire.len());
    assert!(wire.len() <= 4096 && memora::code::token_count(&wire) <= 4096);
    assert!(!pack.evidence.iter().any(|row| row["id"] == pending));
    let item = pack
        .evidence
        .iter()
        .find(|row| row["id"] == id)
        .expect("the approved passage should fit without the full memory");
    assert_eq!(item["source"], "approved_memory");
    assert_eq!(
        item["content_digest"],
        format!("blake3:{}", blake3::hash(content.as_bytes()).to_hex())
    );
    let ranges: Vec<memora::Passage> = serde_json::from_value(item["passages"].clone())?;
    assert!(
        ranges.iter().any(
            |range| range.start > 1600 && range.text(content).is_some_and(|s| s.contains(key))
        )
    );
    assert!(item["content"].as_str().unwrap().contains(key));
    assert!(item["content"].as_str().unwrap().len() < content.len());
    assert_eq!(db.explain(id, 50)?.memory.content, content);
    db.review(id, Review::Revoke, "owner", 4)?;
    assert!(!fetch(&db)?.evidence.iter().any(|row| row["id"] == id));
    Ok(())
}

#[test]
fn versioned_task_combines_only_requested_sources_under_shared_budget() -> Result<()> {
    let root = tempfile::tempdir()?;
    fixture(root.path())?;
    let adr = root.path().join("docs/adr");
    fs::create_dir_all(&adr)?;
    fs::write(
        adr.join("retry.md"),
        "# retry_payment Decision\n\n- Rule: retry_payment must respect the payment timeout.\n",
    )?;
    git(root.path(), &["add", "docs"]);
    git(
        root.path(),
        &["commit", "-qm", "Document retry_payment decision"],
    );
    let mut db = MemoraService::open(":memory:", root.path())?;
    let approved = db.propose("review", proposal("retry_payment must use jitter"), 1)?;
    db.review(approved, Review::Approve, "owner", 2)?;
    db.propose("review", proposal("retry_payment private_unapproved"), 3)?;
    let head = memora::code::GitRepo::open(db.project())?.head()?.unwrap();
    let mut session = NavigationSession::default();
    let mut read = |sources: &[memora::runtime::EvidenceSource], expected_head: &str| {
        db.task_evidence(
            TaskRequest {
                query: "retry_payment",
                intent: "should",
                budget: 8192,
                sessions: false,
                semantic: false,
                workspace: "default",
            },
            memora::runtime::TaskEvidenceOptions {
                sources,
                expected_head: Some(expected_head),
                review_base: None,
            },
            &mut session,
            50,
            Some(2048),
        )
    };
    use memora::runtime::EvidenceSource::{ApprovedMemory, Code, History, Knowledge};
    let request = [Code, History, Knowledge, ApprovedMemory];
    assert!(read(&request, "old").is_err());
    assert!(read(&[Code, Code], &head).is_err());
    let cold = serde_json::to_value(read(&request, &head)?)?;
    assert!(
        cold["providers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["source"] == "knowledge" && p["state"] == "unavailable")
    );
    assert!(
        cold["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["file"].is_u64())
    );

    db.knowledge_build(50)?;
    let code_only = serde_json::to_value(read(&[Code], &head)?)?;
    assert_eq!(code_only["providers"].as_array().unwrap().len(), 1);
    assert!(!code_only["evidence"].as_array().unwrap().is_empty());
    assert!(
        code_only["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["file"].is_u64())
    );
    let pack = read(&request, &head)?;
    let wire = serde_json::to_string(&pack)?;
    let result: serde_json::Value = serde_json::from_str(&wire)?;
    assert_eq!(result["used_bytes"], wire.len());
    assert!(wire.len() <= 8192 && memora::code::token_count(&wire) <= 2048);
    assert!(!wire.contains("private_unapproved"));
    let evidence = result["evidence"].as_array().unwrap();
    for source in ["code", "history", "knowledge", "approved_memory"] {
        assert!(
            evidence.iter().any(|e| e["ref"]["provider"] == source || (source == "code" && e["file"].is_u64())),
            "{source}: {wire}"
        );
    }
    fs::write(adr.join("retry.md"), "# unrelated changed file\n")?;
    let stale = serde_json::to_value(read(&[Knowledge], &head)?)?;
    assert!(!stale.to_string().contains("must respect"), "{stale}");
    let coverage = &stale["providers"][0];
    assert!(
        coverage["filtered_unverifiable"].as_u64().unwrap_or(0) > 0,
        "{stale}"
    );
    assert_ne!(coverage["state"], "no_match");
    assert_eq!(
        coverage["candidates"].as_u64().unwrap(),
        [
            "selected",
            "deduplicated",
            "filtered_unverifiable",
            "budget_omitted"
        ]
        .iter()
        .map(|key| coverage[key].as_u64().unwrap())
        .sum::<u64>()
    );

    let handle = evidence.iter().find_map(|e| e["handle"].as_str()).unwrap();
    assert!(
        !session
            .read(&db.engine().code_index(), handle, 0, 1024)?
            .text
            .is_empty()
    );
    Ok(())
}

#[test]
fn branch_changes_and_dirty_files_invalidate_handles_and_prune_lineage() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    fixture(path)?;
    let db = MemoraService::open(":memory:", path)?;
    let mut nav = NavigationSession::default();
    let before = task(&db, &mut nav, "retry_payment", 4096, false)?;
    let handle = |pack: &TaskContext| {
        pack.evidence
            .iter()
            .find(|v| v["path"] == "pay.rs")
            .unwrap()["handle"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let old = handle(&before);
    let read = |s: &NavigationSession, h: &str| s.read(&db.engine().code_index(), h, 0, 1024);
    assert!(read(&nav, &old)?.text.contains("{ 2 }"));
    git(
        path,
        &["commit", "--allow-empty", "-qm", "Only a revision changed"],
    );
    assert!(read(&nav, &old).is_err());
    git(path, &["checkout", "-q", "--detach", "HEAD~2"]);
    let after = task(&db, &mut nav, "retry_payment", 4096, false)?;
    assert_ne!(before.head, after.head);
    assert!(!serde_json::to_string(&after)?.contains("避免重复支付"));
    let fresh = handle(&after);
    assert!(read(&nav, &fresh)?.text.contains("{ 1 }"));
    fs::write(path.join("pay.rs"), "pub fn retry_payment() -> u8 { 3 }")?;
    assert!(read(&nav, &fresh).is_err());
    let dirty = task(&db, &mut nav, "retry_payment", 4096, false)?;
    assert!(read(&nav, &handle(&dirty))?.text.contains("{ 3 }"));
    fs::write(path.join(".gitignore"), "/pay.rs\n")?;
    assert!(read(&nav, &handle(&dirty)).is_err());
    let hidden = task(&db, &mut nav, "retry_payment", 4096, false)?;
    assert!(!hidden.evidence.iter().any(|v| v["path"] == "pay.rs"));
    Ok(())
}

#[test]
fn strength_counts_live_independent_sessions_and_preserves_review() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut db = MemoraService::open(":memory:", root.path())?;
    let question = db.propose("model", proposal("Should payment use retries?"), 1)?;
    db.connection().execute(
        "INSERT INTO evidence VALUES(?,'codex','q','1','user',NULL,'test',1)",
        [question],
    )?;
    let weak = db.explain(question, 2)?.strength;
    assert_eq!(weak.explicit, 0);
    assert!(weak.indirect > 0);
    assert_eq!(weak.bonus(), 0);
    let id = db.propose("model", proposal("payment must use retries"), 1)?;
    let add = |path: &str, pos: &str, role: &str| {
        db.connection().execute(
            "INSERT INTO evidence VALUES(?,'codex',?,?,?,NULL,'test',1)",
            rusqlite::params![id, path, pos, role],
        )
    };
    add("a", "1", "assistant")?;
    add("a", "2", "assistant")?;
    let weak = db.explain(id, 2)?.strength;
    assert_eq!(weak.observations, 1);
    assert_eq!(weak.bonus(), 0);
    add("b", "1", "assistant")?;
    let repeat = db.explain(id, 2)?.strength;
    assert!(repeat.bonus() > 0);
    add("a", "3", "user")?;
    let direct = db.explain(id, 2)?.strength;
    assert!(direct.bonus() > repeat.bonus());
    assert_eq!(direct.observations, 1);
    db.connection()
        .execute("UPDATE evidence SET live=0 WHERE path='a'", [])?;
    assert_eq!(db.explain(id, 2)?.strength.bonus(), 0);
    assert!(
        db.recall(&memora::ContextRequest::new("payment", 4096), 3)?
            .selected
            .is_empty()
    );
    Ok(())
}

#[test]
fn unborn_head_and_empty_commits_expire_navigation_and_compact_pages() -> Result<()> {
    use memora::code::{Budget, NavigationOptions};
    let root = tempfile::tempdir()?;
    let path = root.path();
    git(path, &["init", "-q"]);
    fs::write(path.join("pay.rs"), "pub fn retry_payment() -> u8 { 1 }")?;
    git(path, &["add", "."]);
    let db = MemoraService::open(":memory:", path)?;
    let mut nav = NavigationSession::default();
    let engine = db.engine();
    let opts = || NavigationOptions {
        semantic: false,
        ..Default::default()
    };
    let budget = || Budget::new(None, Some(4096));
    for message in ["first", "second"] {
        engine.code_index().refresh()?;
        let normal = nav.navigate(engine.code_index(), "retry_payment", opts())?;
        let compact = nav.compact(engine.code_index(), "retry_payment", opts(), budget()?)?;
        let handles = [
            &normal.entries[0].handle,
            &compact.entries[0].ranges[0].handle,
        ];
        for h in handles {
            nav.read(&engine.code_index(), h, 0, 1024)?;
        }
        git(path, &["commit", "--allow-empty", "-qm", message]);
        for h in handles {
            assert!(nav.read(&engine.code_index(), h, 0, 1024).is_err());
        }
        assert!(
            nav.additional(&engine.code_index(), &compact.context_id, budget()?)
                .is_err()
        );
    }
    Ok(())
}

#[test]
fn task_keeps_distant_fields_and_reads_under_both_limits() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    git(path, &["init", "-q"]);
    let body = format!(
        "struct Config {{ retry_timeout: u64 }}\nimpl Config {{\nfn set(&mut self, ms: u64) {{ self.retry_timeout = ms; }}\n{}fn check(&self) -> bool {{ self.retry_timeout > 0 }}\n}}",
        "// unrelated logging detail\n".repeat(500)
    );
    fs::write(path.join("config.rs"), body)?;
    fs::write(
        path.join("config_test.rs"),
        "fn test_retry_timeout() { assert!(Config::new().check()); }",
    )?;
    git(path, &["add", "."]);
    let db = MemoraService::open(":memory:", path)?;
    let mut nav = NavigationSession::default();
    for cap in [512, 1024, 4096] {
        let pack = db.task_context_with_tokens(
            TaskRequest {
                query: "重试超时配置的写入、读取和测试",
                intent: "what",
                budget: 4096,
                sessions: false,
                semantic: false,
                workspace: "default",
            },
            &mut nav,
            5,
            Some(cap),
        )?;
        let text = serde_json::to_string(&pack)?;
        assert!(pack.used_bytes <= 4096 && pack.used_bytes == text.len());
        assert!(memora::code::token_count(&text) <= cap);
        assert!(
            text.contains("self.retry_timeout = ms") && text.contains("self.retry_timeout > 0"),
            "{text}"
        );
        assert!(text.contains("assert!"));
        let mut lines = std::collections::HashSet::new();
        for e in &pack.evidence {
            let s = nav.read(
                &db.engine().code_index(),
                e["handle"].as_str().unwrap(),
                0,
                4096,
            )?;
            assert_eq!(s.text, e["excerpt"]);
            for n in s.start..=s.end {
                assert!(lines.insert((s.path.clone(), n)));
            }
        }
    }
    Ok(())
}

#[cfg(feature = "local-model")]
#[test]
fn lineage_embedding_cache_reuses_only_identical_visible_summaries() -> Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let root = tempfile::tempdir()?;
    fixture(root.path())?;
    let db = MemoraService::open(":memory:", root.path())?;
    let engine = db.engine();
    let calls = AtomicUsize::new(0);
    let encoder = |_: u16, t: &str| {
        calls.fetch_add(1, Ordering::Relaxed);
        let mut v = vec![0.; memora_model::DIM];
        v[usize::from(t.contains("避免重复支付") || t.contains("idempotency"))] = 1.;
        memora_model::Unit::new(v)
    };
    let index = engine.code_index().with_query_encoder(&encoder);
    index.refresh()?;
    let head = memora::code::GitRepo::open(db.project())?.resolve("HEAD")?;
    let mut changes = index.lineage(&head)?;
    assert!(index.rank_lineage(&mut changes, "idempotency"));
    assert_eq!(changes[0].similarity, Some(1.));
    assert_eq!(changes[1].similarity, Some(0.));
    assert_eq!(calls.load(Ordering::Relaxed), 3);
    assert!(index.rank_lineage(&mut changes, "idempotency"));
    assert_eq!(calls.load(Ordering::Relaxed), 4);
    changes[0].rationale.clear();
    assert!(index.rank_lineage(&mut changes, "idempotency"));
    assert_eq!(calls.load(Ordering::Relaxed), 6);
    assert_eq!(changes[0].similarity, Some(0.));
    let offline = engine
        .code_index()
        .with_query_encoder(&|_, _| anyhow::bail!("offline"));
    assert!(!offline.rank_lineage(&mut changes, "idempotency"));
    assert!(changes.iter().all(|c| c.similarity.is_none()));
    Ok(())
}

#[test]
fn task_connects_nested_assertions_to_code_after_a_guard() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    git(path, &["init", "-q"]);
    fs::write(
        path.join("quota.rs"),
        format!(
            r#"fn can_send(n: usize) -> bool {{
    if n == 0 {{
        return false;
    }}
    n < 17
}}
{}
#[test]
fn quota_boundary() {{
    for n in 1..10 {{
        assert!(can_send(n));
    }}
    assert!(!can_send(17));
}}
"#,
            "// filler\n".repeat(300)
        ),
    )?;
    git(path, &["add", "."]);
    let db = MemoraService::open(":memory:", path)?;
    let mut nav = NavigationSession::default();
    let pack = task(&db, &mut nav, "quota boundary test assertion", 1600, false)?;
    let text = serde_json::to_string(&pack)?;
    assert!(
        text.contains("n < 17") && text.contains("assert!(!can_send(17))"),
        "{text}"
    );
    Ok(())
}

#[test]
fn a_small_trial_cannot_veto_a_fitting_task() -> Result<()> {
    let root = tempfile::tempdir()?;
    fixture(root.path())?;
    let db = MemoraService::open(":memory:", root.path())?;
    let mut nav = NavigationSession::default();
    let label = "w".repeat(1025);
    let pack = db.task_context(
        TaskRequest {
            query: "retry_payment",
            intent: "what",
            budget: 2048,
            sessions: false,
            semantic: false,
            workspace: &label,
        },
        &mut nav,
        50,
    )?;
    assert!(pack.used_bytes <= 2048);
    assert!(pack.evidence.iter().any(|r| r["path"] == "pay.rs"));
    Ok(())
}

#[test]
fn task_skips_oversize_line_and_preserves_the_selected_handle() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    git(path, &["init", "-q"]);
    fs::write(
        path.join("quota.rs"),
        format!(
            "pub fn check_quota() {{ /* {} */ }}\npub fn check_quota_again() {{ check_quota(); }}\n",
            "padding ".repeat(160)
        ),
    )?;
    git(path, &["add", "."]);
    let db = MemoraService::open(":memory:", path)?;
    let mut nav = NavigationSession::default();
    let pack = task(&db, &mut nav, "quota.rs check_quota", 1024, false)?;
    let row = pack
        .evidence
        .iter()
        .find(|r| r["path"] == "quota.rs")
        .unwrap();
    assert_eq!(row["start"], 2);
    assert!(pack.omitted_lines > 0);
    let read = nav.read(
        &db.engine().code_index(),
        row["handle"].as_str().unwrap(),
        0,
        1024,
    )?;
    assert_eq!(read.text, row["excerpt"]);
    Ok(())
}

#[test]
fn task_session_rechecks_same_size_edits_ignored_files_and_database_rows() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    fixture(path)?;
    let db = MemoraService::open(":memory:", path)?;
    let mut nav = NavigationSession::default();
    let lookup = |nav: &mut NavigationSession| -> Result<String> {
        let result = task(&db, nav, "retry_payment", 4096, false)?;
        Ok(result
            .evidence
            .iter()
            .filter(|v| v["path"] == "pay.rs")
            .filter_map(|v| v["excerpt"].as_str())
            .collect::<Vec<_>>()
            .join("\n"))
    };
    assert!(lookup(&mut nav)?.contains("{ 2 }"));
    fs::write(path.join("pay.rs"), "pub fn retry_payment() -> u8 { 4 }")?;
    assert!(lookup(&mut nav)?.contains("{ 4 }"));
    db.connection()
        .execute("DELETE FROM code_file WHERE path='pay.rs'", [])?;
    assert!(lookup(&mut nav)?.contains("{ 4 }"));
    fs::write(path.join(".gitignore"), "pay.rs\n")?;
    assert!(lookup(&mut nav)?.is_empty());
    fs::write(path.join(".gitignore"), "")?;
    assert!(lookup(&mut nav)?.contains("{ 4 }"));
    Ok(())
}

#[test]
fn task_rejects_changed_visibility_before_issuing_any_handles() -> Result<()> {
    let root = tempfile::tempdir()?;
    fixture(root.path())?;
    fs::write(
        root.path().join("settings.json"),
        r#"{"retry_payment":true}"#,
    )?;
    git(root.path(), &["add", "settings.json"]);
    let db = MemoraService::open(":memory:", root.path())?;
    let engine = db.engine();
    let mut nav = NavigationSession::default();
    let (plan, _) = nav.prepare_task(engine.code_index(), "retry_payment", false, |_| None)?;
    let page = plan.page(0..1)?;
    fs::write(root.path().join(".gitignore"), "settings.json\n")?;
    assert!(plan.issue(&mut nav, 0..1).is_err());
    assert!(
        nav.read(
            &engine.code_index(),
            &page.entries[0].ranges[0].handle,
            0,
            200
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn task_records_vitality_only_for_returned_memories() -> Result<()> {
    let root = tempfile::tempdir()?;
    fixture(root.path())?;
    let mut db = MemoraService::open(":memory:", root.path())?;
    let text = format!(
        "retry_payment must use jitter. {}",
        "Policy detail. ".repeat(42)
    );
    let id = db.propose("review", proposal(&text), 1)?;
    db.review(id, Review::Approve, "owner", 2)?;
    let query = "should retry_payment";
    let candidates = db
        .engine()
        .recall(&memora::ContextRequest::new(query, 1024), 50)?;
    assert!(candidates.selected.contains(&id));
    let mut nav = NavigationSession::default();
    let small = task(&db, &mut nav, query, 1024, false)?;
    assert!(small.evidence.iter().all(|v| v["id"] != id));
    assert!(db.vitality(id)?.is_empty());
    let large = task(&db, &mut nav, query, 4096, false)?;
    assert!(large.evidence.iter().any(|v| v["id"] == id));
    assert_eq!(db.vitality(id)?.len(), 1);
    Ok(())
}

#[test]
fn compact_pairs_named_python_test_with_visible_method() -> Result<()> {
    use memora::code::{Budget, NavigationOptions};
    let root = tempfile::tempdir()?;
    let path = root.path();
    git(path, &["init", "-q"]);
    fs::create_dir(path.join("tests"))?;
    fs::write(
        path.join("tests/test_records.py"),
        "class TestReader:\n    def test_value(self):\n        assert self.reader.decode() == 7\n",
    )?;
    fs::write(
        path.join("records.py"),
        "class Reader:\n    def decode(self):\n        return 7\n",
    )?;
    fs::write(
        path.join("other.py"),
        "class Other:\n    def decode(self):\n        return 9\n",
    )?;
    git(path, &["add", "."]);
    let db = MemoraService::open(":memory:", path)?;
    let engine = db.engine();
    engine.code_index().refresh()?;
    let query = "Which method is under test in tests.test_records.TestReader.test_value and what does it assert?";
    let page = || {
        NavigationSession::default().compact(
            engine.code_index(),
            query,
            NavigationOptions {
                semantic: false,
                ..Default::default()
            },
            Budget::new(Some(1024), None)?,
        )
    };
    let result = page()?;
    let rendered = serde_json::to_string(&result)?;
    assert!(rendered.contains("assert self.reader.decode()"));
    assert!(rendered.contains("records.py") && rendered.contains("return 7"));
    fs::write(
        path.join("records.py"),
        "class Reader:\n    def decode(self):\n        return 8\n",
    )?;
    assert!(!page()?.entries.iter().any(|e| e.path == "records.py"));
    Ok(())
}

#[test]
fn compact_shows_both_owners_for_an_ambiguous_python_call() -> Result<()> {
    use memora::code::{Budget, NavigationOptions};
    let root = tempfile::tempdir()?;
    let path = root.path();
    git(path, &["init", "-q"]);
    fs::create_dir(path.join("tests"))?;
    fs::write(
        path.join("tests/test_views.py"),
        "class TestView:\n    def test_layout(self):\n        assert self.widget.layout(4) == 2\n",
    )?;
    for name in ["Grid", "List"] {
        let gap = "    # unrelated\n".repeat(75);
        fs::write(
            path.join(format!("{name}.py")),
            format!("class {name}:\n{gap}    def layout(self, size):\n        return size // 2\n"),
        )?;
    }
    git(path, &["add", "."]);
    let db = MemoraService::open(":memory:", path)?;
    let engine = db.engine();
    engine.code_index().refresh()?;
    let result = NavigationSession::default().compact(
        engine.code_index(),
        "What method does test tests.test_views.TestView.test_layout assert?",
        NavigationOptions {
            semantic: false,
            ..Default::default()
        },
        Budget::new(Some(1024), None)?,
    )?;
    for name in ["Grid", "List"] {
        let entry = result
            .entries
            .iter()
            .find(|f| f.path == format!("{name}.py"))
            .unwrap();
        assert!(entry.ranges.iter().any(|r| r.start == 1));
        assert!(entry.ranges.iter().any(|r| r.text.contains("def layout")));
    }
    Ok(())
}

#[test]
fn asserted_property_precedes_setup_and_allows_follow_up() -> Result<()> {
    use memora::code::{Budget, NavigationOptions};
    let root = tempfile::tempdir()?;
    let path = root.path();
    git(path, &["init", "-q"]);
    fs::create_dir(path.join("tests"))?;
    fs::write(
        path.join("tests/test_window.py"),
        "class TestWindow:\n    def test_default_width(self):\n        view = Window.open()\n        assert isinstance(view.width, int)\n",
    )?;
    fs::write(
        path.join("window.py"),
        "class Window:\n    @classmethod\n    def open(cls):\n        return cls()\n    @property\n    def width(self):\n        return 42\n",
    )?;
    fs::write(
        path.join("other.py"),
        "class Other:\n    @property\n    def width(self):\n        return 99\n",
    )?;
    git(path, &["add", "."]);
    let db = MemoraService::open(":memory:", path)?;
    let engine = db.engine();
    engine.code_index().refresh()?;
    let mut session = NavigationSession::default();
    let page = session.compact(
        engine.code_index(),
        "Which property is under test in tests.test_window.TestWindow.test_default_width?",
        NavigationOptions {
            semantic: false,
            ..Default::default()
        },
        Budget::new(Some(4096), None)?,
    )?;
    let text = serde_json::to_string(&page)?;
    assert!(
        text.contains("assert isinstance(view.width")
            && text.contains("@property")
            && text.contains("return 42")
    );
    assert!(!text.contains("def open") && !text.contains("return 99"));
    let more = session.additional(
        &engine.code_index(),
        &page.context_id,
        Budget::new(Some(4096), None)?,
    )?;
    let text = serde_json::to_string(&more)?;
    assert!(text.contains("def open") && !text.contains("return 42"));
    fs::write(path.join("window.py"), "class Window: pass\n")?;
    assert!(
        session
            .additional(
                &engine.code_index(),
                &page.context_id,
                Budget::new(Some(4096), None)?
            )
            .is_err()
    );
    Ok(())
}

#[test]
fn task_charges_escaped_source_and_unicode_paths_with_both_limits() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    git(path, &["init", "-q"]);
    let name = format!("{}.py", "计算".repeat(16));
    let source = (0..16)
        .map(|i| {
            format!("def encode_chunk_{i}(x):\n    s = '\\\\n' + str(x)\n    return s + '\"'\n\n")
        })
        .collect::<String>();
    fs::write(path.join(&name), &source)?;
    git(path, &["add", "."]);
    let db = MemoraService::open(":memory:", path)?;
    let mut nav = NavigationSession::default();
    for (budget, cap) in [(1024, 4096), (8192, 512)] {
        let pack = db.task_context_with_tokens(
            TaskRequest {
                query: "encode chunk",
                intent: "what",
                budget,
                sessions: false,
                semantic: false,
                workspace: "default",
            },
            &mut nav,
            50,
            Some(cap),
        )?;
        let wire = serde_json::to_string(&pack)?;
        assert_eq!(wire.len(), pack.used_bytes);
        assert!(wire.len() <= budget && memora::code::token_count(&wire) <= cap);
        assert!(!pack.evidence.is_empty() && pack.omitted_lines > 0);
        for row in &pack.evidence {
            assert_eq!(row["path"], name);
            let read = nav.read(
                &db.engine().code_index(),
                row["handle"].as_str().unwrap(),
                0,
                8192,
            )?;
            assert_eq!(read.text, row["excerpt"]);
            assert!(source.contains(&read.text));
        }
    }
    Ok(())
}

#[test]
fn task_knowledge_cannot_surface_memory_projection() -> Result<()> {
    use memora::runtime::{EvidenceSource::Knowledge, TaskEvidenceOptions};
    let root = tempfile::tempdir()?;
    fixture(root.path())?;
    let mut db = MemoraService::open(":memory:", root.path())?;
    let needle = "only_amethyst_memory";
    let live = db.propose(
        "owner",
        proposal("only_amethyst_memory validated decision"),
        1,
    )?;
    let revoked = db.propose("owner", proposal("only_amethyst_memory old decision"), 1)?;
    let pending = db.propose(
        "owner",
        proposal("only_amethyst_memory private proposal"),
        1,
    )?;
    for id in [live, revoked] {
        db.review(id, Review::Approve, "owner", 2)?;
    }
    db.knowledge_build(3)?;
    let mut domain = memora::PackRequest::new(needle);
    let present = db.engine().domain_matches(&domain, 3)?;
    assert!(
        present.iter().any(|n| n.memory_id == Some(live)),
        "{present:?}"
    );
    assert!(
        present.iter().any(|n| n.memory_id == Some(revoked)),
        "{present:?}"
    );
    assert!(present.iter().all(|n| n.memory_id != Some(pending)));
    db.review(revoked, Review::Revoke, "owner", 4)?;
    domain.include_memory = false;
    domain.include_code = false;
    assert!(db.engine().domain_matches(&domain, 5)?.is_empty());
    let excluded = db.task_evidence(
        TaskRequest {
            query: needle,
            intent: "should",
            budget: 4096,
            sessions: false,
            semantic: false,
            workspace: "default",
        },
        TaskEvidenceOptions {
            sources: &[Knowledge],
            expected_head: None,
            review_base: None,
        },
        &mut NavigationSession::default(),
        5,
        None,
    )?;
    let output = serde_json::to_value(excluded)?;
    assert_eq!(output["providers"][0]["state"], "no_match");
    assert_eq!(output["evidence"], serde_json::json!([]));
    assert!(!output.to_string().contains(needle));
    Ok(())
}

#[test]
fn pinned_ddd_review_cli_links_exact_rule_change_calls_and_tests() -> Result<()> {
    use memora::knowledge::{NodeKind, RelationKind, ReviewAction};
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("checkout");
    let db_path = temp.path().join("review.db");
    fs::create_dir_all(root.join("src"))?;
    fs::create_dir_all(root.join("docs/adr"))?;
    let root = root.canonicalize()?;
    let git = |root: &Path, args: &[&str]| git_at(root, args, Some("2025-01-01T00:00:00+00:00"));
    let binary = temp.path().join(if cfg!(windows) {
        "refund-tests.exe"
    } else {
        "refund-tests"
    });
    let behavior = || -> Result<bool> {
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let built = Command::new(rustc)
            .current_dir(&root)
            .args(["--test", "--edition=2021", "src/lib.rs", "-o"])
            .arg(&binary)
            .output()?;
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        let result = Command::new(&binary)
            .arg("refund_above_cap_is_rejected")
            .output()?;
        assert!(String::from_utf8_lossy(&result.stdout).contains("running 1 test"));
        Ok(result.status.success())
    };
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("Cargo.toml"),
        "[package]
name='checkout'
version='0.1.0'
edition='2021'
",
    )?;
    fs::write(
        root.join("src/lib.rs"),
        "pub mod refund;
pub mod unrelated;
pub fn checkout_api(amount: u32) -> bool { refund::refund_limit(amount) }
",
    )?;
    fs::write(
        root.join("src/unrelated.rs"),
        "pub fn refund_limit(database_timeout: u32) -> u32 { database_timeout + 21 }
",
    )?;
    let original = "pub fn refund_limit(amount: u32) -> bool { amount <= 100 }
#[test]
fn refund_above_cap_is_rejected() { assert!(!refund_limit(101)); }
";
    fs::write(root.join("src/refund.rs"), original)?;
    fs::write(
        root.join("docs/adr/refunds.md"),
        "# ADR: Refund cap

## Rules

- Customer reimbursement ceiling: `refund_limit` must reject refunds above 100 cents.
",
    )?;
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "Freeze refund policy and test"]);
    let repo = memora::code::GitRepo::open(root.to_str().unwrap())?;
    let base = repo.head()?.unwrap();
    assert!(behavior()?, "frozen base should reject 101 cents");
    fs::write(
        root.join("src/refund.rs"),
        original.replace("<= 100", "<= 500"),
    )?;
    git(
        &root,
        &["commit", "-qam", "Change refund cap implementation"],
    );
    let head = repo.head()?.unwrap();
    assert!(!behavior()?, "unchanged test must catch the cap change");

    let mut db = MemoraService::open(&db_path, &root)?;
    db.engine().code_index().refresh()?;
    db.knowledge_build(50)?;
    let store = db.knowledge()?;
    let nodes = store.nodes(false, 50)?;
    let scoped = nodes
        .iter()
        .find(|n| {
            n.kind == NodeKind::CodeSymbol
                && n.path.as_deref() == Some("src/refund.rs")
                && n.name.ends_with("refund_limit")
        })
        .expect("index the committed refund limit");
    let rule = nodes
        .iter()
        .find(|n| n.kind == NodeKind::Rule && n.summary.contains("100 cents"))
        .expect("extract the actual ADR rule");
    let relation = store
        .adjacent(&rule.id, true, true, 50)?
        .into_iter()
        .find(|r| r.kind == RelationKind::EnforcedBy && r.to_id == scoped.id)
        .expect("candidate rule → exact changed symbol");
    db.knowledge_review(&relation.id, ReviewAction::Approve, "owner", 51)?;
    let memory = db.propose(
        "owner",
        proposal("refund_limit prior decision rejects refund amounts above 100 cents"),
        52,
    )?;
    db.review(memory, Review::Approve, "owner", 53)?;
    let run_caps =
        |head: &str, base: &str, bytes: &str, tokens: &str| -> Result<std::process::Output> {
            Ok(Command::new(env!("CARGO_BIN_EXE_memora"))
                .env("MEMORA_TASK_TRACE", "0")
                .env("MEMORA_TASK_EVIDENCE_TRACE", "1")
                .args([
                    "--project",
                    root.to_str().unwrap(),
                    "--db",
                    db_path.to_str().unwrap(),
                    "--home",
                    temp.path().to_str().unwrap(),
                    "task-context",
                    "refund_limit",
                    "--lexical",
                    "--intent",
                    "should",
                    "--sources",
                    "code,history,knowledge,approved_memory",
                    "--expected-head",
                    head,
                    "--review-base",
                    base,
                    "--budget",
                    bytes,
                    "--budget-tokens",
                    tokens,
                ])
                .output()?)
        };
    let run = |head: &str, base: &str| run_caps(head, base, "16384", "4096");
    let receipt = |output: std::process::Output,
                   head: &str|
     -> Result<(serde_json::Value, serde_json::Value, usize)> {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stderr = String::from_utf8(output.stderr)?;
        let trace = stderr
            .lines()
            .find_map(|line| line.strip_prefix("memora.task_evidence "))
            .expect("count-only trace is written to stderr");
        let trace: serde_json::Value = serde_json::from_str(trace)?;
        assert_eq!(trace["verification"], "passed");
        assert!(!trace.to_string().contains("refund"));
        assert!(!trace.to_string().contains(head));
        assert!(trace["code"]["materialized_intervals"].as_u64().is_some());
        let wire = std::str::from_utf8(&output.stdout)?.trim_end_matches(['\n', '\r']);
        let response: serde_json::Value = serde_json::from_str(wire)?;
        assert_eq!(response["used_bytes"], wire.len());
        assert!(wire.len() <= response["limit_bytes"].as_u64().unwrap() as usize);
        let tokens = memora::code::token_count(wire);
        assert!(tokens <= response["limit_tokens"].as_u64().unwrap() as usize);
        Ok((response, trace, tokens))
    };
    let run_json = |head: &str, base: &str| -> Result<serde_json::Value> {
        Ok(receipt(run(head, base)?, head)?.0)
    };
    for (bytes, tokens) in [
        ("65536", "2048"),
        ("65536", "4096"),
        ("65536", "8192"),
        ("4096", "2048"),
    ] {
        let (pack, trace, used) = receipt(run_caps(&head, &base, bytes, tokens)?, &head)?;
        let evidence = pack["evidence"].as_array().unwrap();
        let kinds = evidence
            .iter()
            .map(|e| {
                e["kind"]
                    .as_str()
                    .or_else(|| pack["code_sources"][e["file"].as_u64()? as usize]["kind"].as_str())
                    .unwrap()
            })
            .collect::<Vec<_>>();
        for expected in [
            "change:body_changed",
            "changed_symbol",
            "test_call",
            "rule",
            "relation",
            "approved_memory",
        ] {
            assert!(
                kinds.contains(&expected),
                "{expected} missing at {bytes}/{tokens}: {pack}"
            );
        }
        assert_eq!(trace["protected_pairs"], 2, "{trace}");
        assert!(
            evidence
                .iter()
                .all(|e| e["ref"]["record"] != "src/unrelated.rs")
        );
        eprintln!(
            "ddd-review {base}..{head} limit={bytes}bytes/{tokens}tokens used={}/{used} protected_pairs={} kinds={}",
            pack["used_bytes"],
            trace["protected_pairs"],
            kinds.join(",")
        );
    }
    let (compact, compact_trace, _) = receipt(run_caps(&head, &base, "8192", "2048")?, &head)?;
    assert_eq!(compact["schema"], "memora.task-evidence/v2");
    assert_eq!(compact_trace["protected_pairs"], 2);
    assert_eq!(compact["review"]["base"], base);
    assert!(
        compact["code_sources"]
            .as_array()
            .is_some_and(|a| !a.is_empty()),
        "{compact}"
    );
    assert!(
        compact["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "relation" && e["ref"]["record"] == relation.id)
    );
    let receipt = run_json(&head, &base)?;
    assert_eq!(receipt["head"], head);
    assert_eq!(receipt["review"]["base"], base);
    assert_eq!(receipt["review"]["conclusion"], "not_evaluated");
    let candidates = receipt["evidence"].as_array().unwrap();
    for (kind, expected) in [
        ("change:body_changed", "refund_limit"),
        ("changed_symbol", "<= 500"),
        ("call", "checkout_api"),
        ("test_call", "refund_above_cap_is_rejected"),
        ("rule", "100 cents"),
        ("relation", "enforced_by"),
        ("approved_memory", "prior decision"),
    ] {
        assert!(
            candidates
                .iter()
                .any(|c| c["kind"] == kind && c["excerpt"].to_string().contains(expected)),
            "missing {kind}: {receipt}"
        );
    }
    assert!(
        candidates
            .iter()
            .any(|c| c["ref"]["record"] == relation.id && c["provenance"] == "needs_verification")
    );
    assert!(!receipt.to_string().contains("database_timeout"));
    // Plain-language domain term (not a code identifier) finds the exact
    // approved graph target, not the unrelated function with the same name.
    let forward = || -> Result<serde_json::Value> {
        use memora::runtime::{
            EvidenceSource::{Code, Knowledge},
            TaskEvidenceOptions,
        };
        Ok(serde_json::to_value(db.task_evidence(
            TaskRequest {
                query: "Customer reimbursement ceiling",
                intent: "should",
                budget: 8192,
                sessions: false,
                semantic: false,
                workspace: "default",
            },
            TaskEvidenceOptions {
                sources: &[Code, Knowledge],
                expected_head: Some(&head),
                review_base: None,
            },
            &mut NavigationSession::default(),
            55,
            Some(2048),
        )?)?)
    };
    let linked = forward()?;
    assert!(
        linked["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "domain_linked_code" && e["ref"]["record"] == "src/refund.rs"),
        "{linked}"
    );
    assert!(!linked.to_string().contains("database_timeout"), "{linked}");
    db.knowledge_review(&rule.id, ReviewAction::Revoke, "owner", 56)?;
    let revoked = run_json(&head, &base)?;
    assert!(
        revoked["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["ref"]["record"] != relation.id && e["ref"]["record"] != rule.id),
        "{revoked}"
    );
    assert!(
        forward()?["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["kind"] != "domain_linked_code"),
        "a revoked rule is not a route seed"
    );
    db.knowledge_review(&rule.id, ReviewAction::Reopen, "owner", 57)?;
    db.knowledge_review(&rule.id, ReviewAction::Approve, "owner", 58)?;
    fs::write(root.join("docs/adr/refunds.md"), "# Refund cap replaced\n")?;
    git(
        &root,
        &["commit", "-qam", "Replace ADR without rebuilding the index"],
    );
    let stale = run_json(&repo.head()?.unwrap(), &base)?;
    assert!(
        stale["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["ref"]["record"] != relation.id && e["ref"]["record"] != rule.id),
        "{stale}"
    );
    assert!(
        stale["providers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["source"] == "knowledge" && p["state"] == "unverifiable"),
        "{stale}"
    );
    git(&root, &["checkout", "-q", "--detach", &head]);
    fs::write(root.join("src/refund.rs"), original)?;
    assert!(
        !run(&head, &base)?.status.success(),
        "dirty checkout must not be read"
    );

    // Independent rename-only review, with caller/test references updated.
    fs::write(
        root.join("src/refund.rs"),
        original.replace("refund_limit", "refund_ceiling"),
    )?;
    fs::write(
        root.join("src/lib.rs"),
        "pub mod refund;
pub mod unrelated;
pub fn checkout_api(amount: u32) -> bool { refund::refund_ceiling(amount) }
",
    )?;
    git(
        &root,
        &[
            "commit",
            "-qam",
            "Rename helper and restore original intended limit",
        ],
    );
    let renamed = repo.head()?.unwrap();
    assert!(
        !run(&head, &base)?.status.success(),
        "old HEAD must fail closed"
    );
    db.engine().code_index().refresh()?;
    db.knowledge_build(56)?;
    let receipt = run_json(&renamed, &base)?;
    let candidates = receipt["evidence"].as_array().unwrap();
    assert!(
        candidates.iter().any(|c| c["kind"] == "change:renamed"),
        "{receipt}"
    );
    assert!(!receipt.to_string().contains("database_timeout"));
    assert!(
        candidates.iter().all(|c| c["ref"]["record"] != relation.id),
        "{receipt}"
    );
    assert_eq!(receipt["review"]["conclusion"], "not_evaluated");
    Ok(())
}

#[test]
fn history_and_source_share_the_wire_budget_only_when_requested() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    git(path, &["init", "-q"]);
    for n in 0..12 {
        fs::write(
            path.join(format!("ledger_{n}.py")),
            format!("def settle_{n}():\n    return {n}\n"),
        )?;
    }
    git(path, &["add", "."]);
    git(path, &["commit", "-qm", "Atomic ledger settlement"]);
    let db = MemoraService::open(":memory:", path)?;
    let mut nav = NavigationSession::default();
    for budget in [1024, 8192] {
        let history = task(&db, &mut nav, "why ledger settlement", budget, false)?;
        let change = &history.evidence[0]["history"];
        let count = change["files"].as_array().unwrap().len();
        assert!(count > 0);
        assert_eq!(change["partial"], count < 12);
        assert_eq!(count == 12, budget == 8192);
        assert!(history.evidence.iter().any(|v| v["path"].is_string()));
        let source = task(&db, &mut nav, "ledger settlement", budget, false)?;
        assert!(source.evidence[0]["path"].is_string());
        if budget == 8192 {
            assert!(source.evidence.iter().any(|v| v["source"] == "commit"));
        }
    }
    Ok(())
}
#[test]
fn mixed_intent_preserves_source_rules_and_commit_within_budget() -> Result<()> {
    let root = tempfile::tempdir()?;
    fixture(root.path())?;
    let mut db = MemoraService::open(":memory:", root.path())?;
    let active = db.propose("review", proposal("retry_payment must use jitter"), 1)?;
    db.review(active, Review::Approve, "owner", 2)?;
    let mut nav = NavigationSession::default();
    for query in [
        "Why change retry_payment and what should we do now?",
        "为什么修改 retry_payment？按现在的规范应怎么改？",
    ] {
        for budget in [1024, 2048] {
            let pack = db.task_context_with_tokens(
                TaskRequest {
                    query,
                    intent: "auto",
                    budget,
                    sessions: false,
                    semantic: false,
                    workspace: "default",
                },
                &mut nav,
                50,
                Some(512),
            )?;
            let wire = serde_json::to_string(&pack)?;
            assert_eq!(pack.used_bytes, wire.len());
            assert!(pack.used_bytes <= budget && memora::code::token_count(&wire) <= 512);
            assert_eq!(pack.intent, "what");
            assert_eq!(pack.evidence[0]["source"], "code");
            assert!(
                pack.evidence
                    .iter()
                    .any(|e| e["source"] == "approved_memory" && e["id"] == active)
            );
            assert!(
                pack.evidence.iter().any(|e| e["source"] == "commit"
                    && e["history"]["commit"] == pack.head.as_deref().unwrap()),
                "{wire}"
            );
        }
    }
    Ok(())
}

#[test]
fn mixed_intent_keeps_history_when_available_without_requiring_it() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    git(path, &["init", "-q"]);
    fs::write(
        path.join("cache.py"),
        "def cachePolicy(key):\n    return key\n",
    )?;
    fs::write(
        path.join("cache.rs"),
        "pub fn cachePolicy(key: usize) -> usize { key }\n",
    )?;
    git(path, &["add", "."]);
    let db = MemoraService::open(":memory:", path)?;
    let mut nav = NavigationSession::default();
    let queries = [
        "Why choose cachePolicy and what should we change?",
        "为什么选择 cachePolicy？按现在的规范应怎么改？",
    ];
    for committed in [false, true] {
        if committed {
            git(path, &["commit", "-qm", "choose cachePolicy cache design"]);
        }
        for query in queries {
            for budget in [1024, 2048] {
                let pack = task(&db, &mut nav, query, budget, false)?;
                assert_eq!(pack.intent, "what");
                assert_eq!(pack.evidence[0]["source"], "code");
                assert_eq!(
                    pack.evidence.iter().any(|e| e["source"] == "commit"),
                    committed,
                    "{query} {budget}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn compact_task_round_trips_independent_source_coordinates() -> Result<()> {
    use memora::runtime::{EvidenceSource::Code, TaskEvidenceOptions};
    let temp = tempfile::tempdir()?;
    fixture(temp.path())?;
    let db = MemoraService::open(":memory:", temp.path())?;
    let mut nav = NavigationSession::default();
    let pack = db.task_evidence(
        TaskRequest {
            query: "retry_payment charge and the test",
            intent: "what",
            budget: 4096,
            sessions: false,
            semantic: false,
            workspace: "default",
        },
        TaskEvidenceOptions {
            sources: &[Code],
            expected_head: None,
            review_base: None,
        },
        &mut nav,
        50,
        Some(1024),
    )?;
    let wire = serde_json::to_string(&pack)?;
    assert!(wire.len() <= 4096 && memora::code::token_count(&wire) <= 1024);
    let compact: serde_json::Value = serde_json::from_str(&wire)?;
    assert_eq!(compact["schema"], "memora.task-evidence/v2");
    let evidence = compact["evidence"].as_array().unwrap();
    assert!(!evidence.is_empty());
    for row in evidence {
        let file = &compact["code_sources"][row["file"].as_u64().unwrap() as usize];
        let raw = fs::read_to_string(temp.path().join(file["path"].as_str().unwrap()))?;
        let a = row["lines"][0].as_u64().unwrap() as usize;
        let b = row["lines"][1].as_u64().unwrap() as usize;
        let handle = row["handle"].as_str().unwrap();
        let text = row["excerpt"].as_str().unwrap();
        assert_eq!(
            nav.read(&db.engine().code_index(), handle, 0, 4096)?.text,
            text
        );
        assert_eq!(
            text,
            raw.lines()
                .skip(a - 1)
                .take(b - a + 1)
                .collect::<Vec<_>>()
                .join("\n")
        );
        assert_eq!(
            row["digest"],
            format!("blake3:{}", blake3::hash(text.as_bytes()).to_hex())
        );
    }
    Ok(())
}

#[test]
fn demoted_approved_passage_is_not_reintroduced_by_task_providers() -> Result<()> {
    use memora::runtime::{EvidenceSource, TaskEvidenceOptions};
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    git(root, &["init", "-q"]);
    let locus = root.join("manifest.rs");
    fs::write(&locus, "pub fn docket_limit() -> usize { 4 }\n")?;
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "manifest lifecycle fixture"]);
    let mut db = MemoraService::open(":memory:", root)?;
    let query = "marina tariff beacon overnight hold sequence";
    let tail = "marina tariff beacon overnight hold sequence: amber cargo waits for docket review.";
    let text = format!(
        "Old dispatch manual\n{}\n{tail}\n{}",
        "Neutral archived listing. ".repeat(182),
        "Historical appendix. ".repeat(24)
    );
    let old = db.propose("owner", proposal(text.trim()), 1)?;
    db.review(old, Review::Approve, "owner", 2)?;
    db.bind_locus(
        old,
        &memora::CodeLocus {
            path: "manifest.rs".into(),
            symbol_name: "docket_limit".into(),
            ..Default::default()
        },
    )?;
    // Other reviewed evidence is already present before any drift. It can
    // fill the same recall budget when the long first-ranked record is demoted.
    let mut others = Vec::new();
    for n in 0..12 {
        let mut entry = format!("Marina tariff beacon overnight vessel log, entry {n:02}. ");
        entry.push_str(&"Independent current observations. ".repeat(14));
        entry.truncate(399);
        let id = db.propose("owner", proposal(entry.trim()), 1)?;
        db.review(id, Review::Approve, "owner", 2)?;
        others.push(id);
    }
    db.knowledge_build(3)?;
    let linked: Vec<_> = db
        .knowledge()?
        .nodes(false, 3)?
        .into_iter()
        .filter(|node| node.memory_id == Some(old))
        .map(|node| node.id)
        .collect();
    assert!(
        !linked.is_empty(),
        "build the approved memory's Domain IR projection"
    );
    let fetch = |now| -> Result<serde_json::Value> {
        Ok(serde_json::to_value(db.task_evidence(
            TaskRequest {
                query,
                intent: "should",
                budget: 4096,
                sessions: false,
                semantic: false,
                workspace: "default",
            },
            TaskEvidenceOptions {
                sources: &[EvidenceSource::ApprovedMemory, EvidenceSource::Knowledge],
                expected_head: None,
                review_base: None,
            },
            &mut NavigationSession::default(),
            now,
            Some(4096),
        )?)?)
    };
    let before = fetch(4)?;
    let old_ref = old.to_string();
    assert!(
        before["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["ref"]["record"] == old_ref
                && row["ref"]["anchor"]["type"] == "bytes"
                && row["excerpt"]["content"]
                    .as_str()
                    .is_some_and(|text| text.contains(tail))),
        "{before}"
    );

    fs::remove_file(locus)?;
    let roomy = db.recall(&memora::ContextRequest::new(query, 16384), 5)?;
    assert!(
        roomy.demotions.iter().any(|item| item.id == old
            && item.demotion > 0
            && item.reasons.iter().any(|reason| reason.contains("missing"))),
        "{roomy:?}"
    );
    // Stale code-bound memories stay approved and inspectable, but default
    // recall withholds them instead of injecting outdated advice.
    assert!(!roomy.selected.contains(&old), "{roomy:?}");
    assert!(roomy.withheld.contains(&old), "{roomy:?}");
    assert!(
        roomy.applicability.iter().any(|item| item.id == old
            && item.applicability == memora::Applicability::Stale
            && item.review_state == "active"),
        "{roomy:?}"
    );
    let explained = db.explain(old, 5)?;
    assert_eq!(explained.memory.state, memora::State::Active);
    assert_eq!(
        explained
            .applicability
            .as_ref()
            .map(|item| item.applicability),
        Some(memora::Applicability::Stale),
        "{explained:?}"
    );
    let tight = db.recall(&memora::ContextRequest::new(query, 4096), 6)?;
    assert!(
        !tight.selected.contains(&old) && tight.withheld.contains(&old),
        "{tight:?}"
    );
    let after = fetch(7)?;
    let evidence = after["evidence"].as_array().unwrap();
    assert!(
        evidence
            .iter()
            .any(|row| row["ref"]["provider"] == "approved_memory"
                && row["ref"]["record"]
                    .as_str()
                    .and_then(|record| record.parse::<i64>().ok())
                    .is_some_and(|id| others.contains(&id))),
        "{after}"
    );
    assert!(
        evidence.iter().all(|row| row["ref"]["record"] != old_ref
            && !linked.iter().any(|node| row["ref"]["record"] == *node)),
        "{after}"
    );
    assert!(!after.to_string().contains(tail), "{after}");
    Ok(())
}

#[cfg(feature = "cli")]
#[test]
fn task_pairs_a_verified_call_position_with_its_complete_dependency() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("source");
    fs::create_dir(&root)?;
    git(&root, &["init", "-q"]);
    let lead = "import transforms\n\ndef dispatch_event(value):\n";
    let body = "    value = value + 1  # normalize the input for the request\n".repeat(90);
    let site = "    return transforms.fold_payload(\n        value,\n        strict=True,\n    )\n";
    let ambiguous = "\ndef dispatch_twice(value):\n    return transforms.fold_payload(value) + transforms.fold_payload(value)\n";
    fs::write(
        root.join("dispatch.py"),
        format!("{lead}{body}{site}{ambiguous}"),
    )?;
    let definition = "def fold_payload(value, strict=False):\n    if strict:\n        return value * 3\n    return value\n";
    fs::write(root.join("transforms.py"), definition)?;
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "Fixture"]);
    let db_path = temp.path().join("index.sqlite");
    let run = |query: &str, enabled: bool| -> Result<Vec<serde_json::Value>> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_memora"));
        command.env_remove("MEMORA_CALLSITE_PAIRING");
        if !enabled {
            command.env("MEMORA_CALLSITE_PAIRING", "0");
        }
        let output = command
            .args([
                "--project",
                root.to_str().unwrap(),
                "--db",
                db_path.to_str().unwrap(),
            ])
            .args(["--home", temp.path().to_str().unwrap(), "task-context"])
            .args([
                query,
                "--intent",
                "what",
                "--lexical",
                "--budget",
                "2048",
                "--budget-tokens",
                "512",
            ])
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout)?;
        let wire = stdout.trim_end();
        let raw: serde_json::Value = serde_json::from_str(wire)?;
        assert_eq!(raw["used_bytes"], wire.len());
        assert!(wire.len() <= 2048 && memora::code::token_count(wire) <= 512);
        Ok(raw["evidence"].as_array().unwrap().clone())
    };
    for query in [
        "In `dispatch.py`, show the call at `dispatch.py:94` and its implementation inside dispatch_event.",
        "查看 `dispatch.py` 中 dispatch_event 在 `dispatch.py:94` 的调用和被调用函数的实现。",
    ] {
        let enabled = run(query, true)?;
        let disabled = run(query, false)?;
        assert_ne!(enabled, disabled);
        assert_eq!(enabled[0]["path"], "dispatch.py");
        assert!(enabled.iter().any(|e| {
            e["path"] == "dispatch.py"
                && e["excerpt"]
                    .as_str()
                    .is_some_and(|text| text.contains(site.trim_end()))
        }));
        assert!(
            enabled
                .iter()
                .any(|e| { e["path"] == "transforms.py" && e["excerpt"] == definition.trim_end() })
        );
    }
    for query in [
        "Show dispatch_event. Do not use `dispatch.py:94`.",
        "Show `dispatch.py:94` without `transforms.py`.",
        "Show the call in dispatch_twice at `dispatch.py:100`.",
        "Show `dispatch.py:94` and `dispatch.py:100`.",
    ] {
        assert_eq!(run(query, true)?, run(query, false)?, "{query}");
    }
    fs::write(root.join(".gitignore"), "transforms.py\n")?;
    git(&root, &["rm", "--cached", "transforms.py"]);
    let ignored = run("Show the call in dispatch_event at `dispatch.py:94`.", true)?;
    assert!(ignored.iter().all(|e| e["path"] != "transforms.py"));
    Ok(())
}

#[cfg(feature = "cli")]
#[test]
fn task_pairs_a_go_package_call_but_does_not_expand_a_shadowed_call() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("source");
    fs::create_dir(&root)?;
    git(&root, &["init", "-q"]);
    let mut caller = String::from("package handler\n\nfunc dispatch(value int) int {\n");
    caller.push_str(&"    value += 1 // Normalize the request before dispatch.\n".repeat(80));
    caller.push_str("    return foldPayload(value)\n}\n");
    caller.push_str("\nfunc dispatchCallback(value int, foldPayload func(int) int) int {\n");
    caller.push_str(
        &"    value += 1 // Normalize the input before invoking the callback.\n".repeat(80),
    );
    caller.push_str("    return foldPayload(value)\n}\n");
    fs::write(root.join("dispatch.go"), &caller)?;
    // A tiny callee can already fit the unpaired page depending on the
    // token cost of the generated revision and handles. Leave enough work
    // in the callee to exercise pairing even at that budget boundary.
    let definition = "func foldPayload(value int) int {
    if value < 0 {
        value = -value
    }
    folded := 0
    for value > 0 {
        folded = folded * 3 + value % 10
        value /= 10
    }
    return folded
}";
    fs::write(
        root.join("payload.go"),
        format!("package handler\n\n{definition}\n"),
    )?;
    fs::write(root.join("go.mod"), "module example.com/handler\n")?;
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "Fixture"]);
    let db = temp.path().join("index.sqlite");
    let lines: Vec<_> = caller
        .lines()
        .enumerate()
        .filter_map(|(i, line)| line.contains("return foldPayload(value)").then_some(i + 1))
        .collect();
    let run = |owner: &str, site: usize, enabled: bool| -> Result<serde_json::Value> {
        let query = format!(
            "Show the call in {owner} in `dispatch.go` at `dispatch.go:{site}` and its implementation."
        );
        let mut command = Command::new(env!("CARGO_BIN_EXE_memora"));
        command.env_remove("MEMORA_CALLSITE_PAIRING");
        if !enabled {
            command.env("MEMORA_CALLSITE_PAIRING", "0");
        }
        let output = command
            .arg("--project")
            .arg(&root)
            .arg("--db")
            .arg(&db)
            .arg("--home")
            .arg(temp.path())
            .args([
                "task-context",
                &query,
                "--intent",
                "what",
                "--lexical",
                "--budget",
                "2048",
                "--budget-tokens",
                "512",
            ])
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout)?;
        let wire = stdout.trim_end();
        let page: serde_json::Value = serde_json::from_str(wire)?;
        assert_eq!(page["used_bytes"], wire.len());
        assert!(wire.len() <= 2048 && memora::code::token_count(wire) <= 512);
        Ok(page["evidence"].clone())
    };
    let evidence = run("dispatch", lines[0], true)?;
    assert_ne!(evidence, run("dispatch", lines[0], false)?);
    let rows = evidence.as_array().unwrap();
    assert!(rows.iter().any(|row| {
        row["path"] == "dispatch.go"
            && row["excerpt"]
                .as_str()
                .is_some_and(|text| text.contains("return foldPayload(value)"))
    }));
    assert!(
        rows.iter()
            .any(|row| row["path"] == "payload.go" && row["excerpt"] == definition)
    );
    assert_eq!(
        run("dispatchCallback", lines[1], true)?,
        run("dispatchCallback", lines[1], false)?
    );
    Ok(())
}

#[test]
fn oversized_workspace_envelope_returns_budget_error() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    fixture(&root)?;
    let db = MemoraService::open(root.join("index.sqlite"), &root)?;
    let mut nav = NavigationSession::default();
    let err = db
        .task_context(
            TaskRequest {
                query: "retry_payment",
                intent: "what",
                budget: 1024,
                sessions: false,
                semantic: false,
                workspace: &"w".repeat(2048),
            },
            &mut nav,
            50,
        )
        .expect_err("oversized envelope must fail the byte budget");
    assert!(
        err.to_string().contains("task context exceeds budget"),
        "{err}"
    );
    let pack = task(&db, &mut nav, "retry_payment", 1024, false)?;
    assert!(pack.used_bytes <= 1024);
    Ok(())
}

#[test]
fn task_numbering_is_opt_in_and_charged_on_the_wire() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("source");
    fs::create_dir(&root)?;
    git(&root, &["init", "-q"]);
    let source = format!(
        "# preview\n\ndef compute_total(amount):\n    # 中文 | marker\n\n{}    return amount\n",
        "    amount += 1\n".repeat(90)
    );
    fs::write(root.join("order.py"), &source)?;
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "Fixture"]);
    let lines: Vec<_> = source.lines().collect();
    for numbered in [false, true] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_memora"));
        command.env_remove("MEMORA_TASK_LINE_NUMBERS");
        if numbered {
            command.env("MEMORA_TASK_LINE_NUMBERS", "1");
        }
        let result = command
            .arg("--project")
            .arg(&root)
            .arg("--db")
            .arg(temp.path().join("index.sqlite"))
            .arg("--home")
            .arg(temp.path())
            .args([
                "task-context",
                "compute_total",
                "--lexical",
                "--budget",
                "2048",
                "--budget-tokens",
                "512",
            ])
            .output()?;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let stdout = String::from_utf8(result.stdout)?;
        let wire = stdout.trim_end();
        let raw: serde_json::Value = serde_json::from_str(wire)?;
        assert_eq!(raw["used_bytes"], wire.len());
        assert!(wire.len() <= 2048 && memora::code::token_count(wire) <= 512);
        let mut seen = 0;
        for row in raw["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["path"] == "order.py")
        {
            assert_eq!(row.get("numbered_excerpt").is_some(), numbered);
            assert_eq!(row.get("excerpt").is_some(), !numbered);
            let key = if numbered {
                "numbered_excerpt"
            } else {
                "excerpt"
            };
            let start = row["start"].as_u64().unwrap() as usize;
            let end = row["end"].as_u64().unwrap() as usize;
            let expected = (start..=end)
                .map(|n| {
                    if numbered {
                        format!("{n}|{}", lines[n - 1])
                    } else {
                        lines[n - 1].to_owned()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            assert_eq!(row[key], expected);
            seen += end - start + 1;
        }
        assert!(seen > 0 && seen < lines.len());
    }
    Ok(())
}
