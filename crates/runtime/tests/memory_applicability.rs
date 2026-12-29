#![cfg(feature = "code")]
use anyhow::Result;
use memora_context::ContextRequest;
use memora_memory::{Applicability, CodeLocus, Kind, Proposal, Review};
use memora_runtime::MemoraService;
use std::fs;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_repo(dir: &Path, source: &str) {
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.email", "memora@example.com"]);
    git(dir, &["config", "user.name", "Memora"]);
    fs::write(dir.join("retry.rs"), source).unwrap();
    git(dir, &["add", "retry.rs"]);
    git(dir, &["commit", "-qm", "init"]);
}

fn proposal(content: &str) -> Proposal {
    Proposal {
        kind: Kind::Decision,
        content: content.into(),
        topic: None,
        valid_until: None,
        replaces: None,
    }
}

fn approve(service: &mut MemoraService, content: &str, now: i64) -> Result<i64> {
    let id = service.propose("local", proposal(content), now)?;
    service.review(id, Review::Approve, "local", now + 1)?;
    Ok(id)
}

#[test]
fn recall_cannot_learn_decisions_observed_or_approved_after_the_cutoff() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let current = approve(&mut service, "Keep imports factored during migration", 10)?;
    let future_approval = service.propose(
        "local",
        proposal("Preserve import order during migration"),
        12,
    )?;
    service.review(future_approval, Review::Approve, "local", 35)?;
    let future_observation = approve(
        &mut service,
        "Preserve import comments during migration",
        40,
    )?;

    let task = "imports import migration";
    let earlier = service.recall(&ContextRequest::new(task, 4096), 20)?;
    assert_eq!(earlier.selected, vec![current]);
    let pack = service.context_pack(&memora_context::PackRequest::new(task), 20)?;
    assert_eq!(
        pack.memory_context
            .iter()
            .map(|item| item.id)
            .collect::<Vec<_>>(),
        vec![current]
    );
    let later = service.recall(&ContextRequest::new(task, 4096), 50)?;
    assert!(later.selected.contains(&future_approval));
    assert!(later.selected.contains(&future_observation));
    Ok(())
}

fn bind_retry(service: &MemoraService, id: i64) -> Result<()> {
    service.engine().code_index().refresh()?;
    service.bind_locus(
        id,
        &CodeLocus {
            path: "retry.rs".into(),
            symbol_name: "retry".into(),
            ..Default::default()
        },
    )
}

#[test]
fn ambiguous_named_loci_use_file_evidence_until_the_symbol_is_disambiguated() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path(), "fn other() {}\n");
    let path = "client.py";
    let original = "class Primary:\n    def send(self):\n        return 1\n\nclass Secondary:\n    def send(self):\n        return 2\n";
    fs::write(dir.path().join(path), original)?;
    git(dir.path(), &["add", path]);
    git(dir.path(), &["commit", "-qm", "two same-named methods"]);
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let definitions = service.code_def("send", Some(path))?.definitions;
    assert_eq!(definitions.len(), 2);
    let primary = definitions
        .iter()
        .find(|d| d.qualified.contains("Primary"))
        .unwrap();

    let ambiguous = approve(
        &mut service,
        "Send results must retain the existing format.",
        10,
    )?;
    service.bind_locus(
        ambiguous,
        &CodeLocus {
            path: path.into(),
            symbol_name: "send".into(),
            ..Default::default()
        },
    )?;
    let unresolved = service.loci(ambiguous)?.remove(0);
    assert!(unresolved.stable_id.is_empty() && unresolved.body_hash.is_empty());
    assert!(!unresolved.file_digest.is_empty());

    let exact = approve(
        &mut service,
        "Send format in the primary client remains stable.",
        20,
    )?;
    service.bind_locus(
        exact,
        &CodeLocus {
            path: path.into(),
            stable_id: primary.id.clone(),
            ..Default::default()
        },
    )?;
    let mut first_match = service.loci(exact)?.remove(0);
    assert!(!first_match.body_hash.is_empty());

    // Older binding code stored the first declaration's metadata along
    // with the ambiguous name. That metadata alone is not proof.
    let legacy = approve(&mut service, "Send format is shared by clients.", 30)?;
    first_match.symbol_name = "send".into();
    service.store().bind_locus(legacy, &first_match)?;

    let read = || service.current_anchored(Some(path), None, Some("send"), 100);
    assert_eq!(
        read()?.iter().map(|r| r.memory_id).collect::<Vec<_>>(),
        [ambiguous, legacy]
    );
    fs::write(
        dir.path().join(path),
        original.replace("return 2", "return 3"),
    )?;
    assert!(read()?.is_empty());
    let request = ContextRequest::new("Send format", 4096);
    let recalled = service.recall(&request, 100)?;
    assert!(recalled.selected.contains(&exact));
    for withheld in [ambiguous, legacy] {
        assert!(!recalled.selected.contains(&withheld));
    }
    assert_eq!(
        service.current_anchored(Some(path), Some(&primary.id), None, 100)?[0].memory_id,
        exact
    );
    Ok(())
}

#[test]
fn stale_code_advice_is_withheld_from_default_recall() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(
        dir.path(),
        "fn retry() {\n    1;\n}\nfn other() {\n    2;\n}\n",
    );
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let id = approve(
        &mut service,
        "Keep retry bounded after the payment timeout",
        10,
    )?;
    bind_retry(&service, id)?;
    let before = service.recall(
        &ContextRequest::new("retry bounded payment timeout", 4096),
        12,
    )?;
    assert!(before.selected.contains(&id), "{before:?}");
    assert!(
        before
            .applicability
            .iter()
            .any(|item| item.id == id && item.applicability == Applicability::Current),
        "{before:?}"
    );

    fs::write(
        dir.path().join("retry.rs"),
        "fn retry() {\n    99;\n}\nfn other() {\n    2;\n}\n",
    )?;
    let after = service.recall(
        &ContextRequest::new("retry bounded payment timeout", 4096),
        13,
    )?;
    assert!(!after.selected.contains(&id), "{after:?}");
    assert!(after.withheld.contains(&id), "{after:?}");
    assert!(
        after
            .applicability
            .iter()
            .any(|item| item.id == id && item.applicability == Applicability::Stale),
        "{after:?}"
    );
    let explained = service.explain(id, 13)?;
    assert_eq!(
        explained.applicability.unwrap().applicability,
        Applicability::Stale
    );
    let verified = service.verify("local", 13)?;
    assert!(
        verified.memories.iter().any(|item| item.id == id
            && item
                .applicability
                .as_ref()
                .is_some_and(|row| row.applicability == Applicability::Stale)),
        "{verified:?}"
    );
    let hook = service.hook_pre_edit(
        r#"{"tool_input":{"file_path":"retry.rs"},"symbol":"retry"}"#,
        14,
    );
    assert!(
        !hook.text.contains("retry bounded"),
        "stale hook injection: {}",
        hook.text
    );
    Ok(())
}

#[test]
fn uncommitted_symbol_edit_is_treated_as_stale() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path(), "fn retry() {\n    1;\n}\n");
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let id = approve(&mut service, "Keep retry bounded in dirty trees", 10)?;
    bind_retry(&service, id)?;
    fs::write(dir.path().join("retry.rs"), "fn retry() {\n    7;\n}\n")?;
    let recalled = service.recall(&ContextRequest::new("retry bounded dirty", 4096), 12)?;
    assert!(!recalled.selected.contains(&id), "{recalled:?}");
    assert!(recalled.withheld.contains(&id), "{recalled:?}");
    Ok(())
}

#[test]
fn comment_whitespace_and_unrelated_edits_keep_symbol_current() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(
        dir.path(),
        "fn retry() {\n    1;\n}\nfn other() {\n    2;\n}\n",
    );
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let id = approve(&mut service, "Keep retry bounded across formatting", 10)?;
    bind_retry(&service, id)?;

    fs::write(
        dir.path().join("retry.rs"),
        "fn retry() {\n    1; // comment only\n}\nfn other() {\n    2;\n}\n",
    )?;
    let comments = service.recall(&ContextRequest::new("retry bounded formatting", 4096), 12)?;
    assert!(comments.selected.contains(&id), "{comments:?}");
    assert!(!comments.withheld.contains(&id), "{comments:?}");

    fs::write(
        dir.path().join("retry.rs"),
        "fn retry() {\n        1;\n}\nfn other() {\n    2;\n}\n",
    )?;
    let whitespace = service.recall(&ContextRequest::new("retry bounded formatting", 4096), 13)?;
    assert!(whitespace.selected.contains(&id), "{whitespace:?}");

    fs::write(
        dir.path().join("retry.rs"),
        "fn retry() {\n    1;\n}\nfn other() {\n    42;\n}\n",
    )?;
    let unrelated = service.recall(&ContextRequest::new("retry bounded formatting", 4096), 14)?;
    assert!(unrelated.selected.contains(&id), "{unrelated:?}");
    assert!(
        unrelated
            .applicability
            .iter()
            .any(|item| item.id == id && item.applicability == Applicability::Current),
        "{unrelated:?}"
    );
    Ok(())
}

#[test]
fn unanchored_memories_report_unchecked_applicability() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let id = approve(
        &mut service,
        "Keep retries bounded without a code anchor",
        10,
    )?;
    let recalled = service.recall(&ContextRequest::new("retries bounded anchor", 4096), 12)?;
    assert!(recalled.selected.contains(&id), "{recalled:?}");
    let row = recalled
        .applicability
        .iter()
        .find(|item| item.id == id)
        .expect("applicability row");
    assert_eq!(row.applicability, Applicability::Unchecked, "{row:?}");
    assert_eq!(row.review_state, "active");
    assert!(row.reason.contains("no code locus"), "{row:?}");
    let explained = service.explain(id, 12)?;
    assert_eq!(
        explained.applicability.unwrap().applicability,
        Applicability::Unchecked
    );
    let lifecycle = service.lifecycle_status(Some(id), 12)?;
    assert_eq!(lifecycle.memories[0].drift, "unchecked", "{lifecycle:?}");
    Ok(())
}

#[test]
fn irrelevant_queries_abstain_from_memory_selection() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let id = approve(&mut service, "Keep retry bounded during checkout", 10)?;
    let recalled = service.recall(
        &ContextRequest::new("xylophone zebra quantum teapot", 4096),
        12,
    )?;
    assert!(
        recalled.selected.is_empty(),
        "irrelevant query selected {id}: {recalled:?}"
    );
    Ok(())
}

#[test]
fn revoke_then_rescan_does_not_restore_active_recall() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(
        dir.path().join("AGENTS.md"),
        "Keep retry bounded after revoke.\n",
    )?;
    let mut service = MemoraService::open(":memory:", dir.path())?;
    service.scan(dir.path(), false, 1)?;
    let id = service.search(Some("retry"), None, 1, 1)?[0].id;
    service.review(id, Review::Approve, "local", 2)?;
    assert_eq!(
        service
            .recall(&ContextRequest::new("retry bounded revoke", 4096), 3)?
            .selected,
        [id]
    );
    service.review(id, Review::Revoke, "local", 4)?;
    service.scan(dir.path(), false, 5)?;
    let recalled = service.recall(&ContextRequest::new("retry bounded revoke", 4096), 6)?;
    assert!(
        recalled.selected.is_empty(),
        "revoked memory returned after rescan: {recalled:?}"
    );
    let state: String =
        service
            .connection()
            .query_row("SELECT state FROM memory WHERE id=?", [id], |row| {
                row.get(0)
            })?;
    assert_eq!(state, "revoked");
    Ok(())
}

#[test]
fn equal_scores_break_ties_by_memory_id() -> Result<()> {
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let (ids_a, selected_a) = recall_tied(first.path(), false)?;
    let (ids_b, selected_b) = recall_tied(second.path(), true)?;
    assert_eq!(
        selected_a[0],
        *ids_a.iter().max().unwrap(),
        "{selected_a:?}"
    );
    assert_eq!(
        selected_b[0],
        *ids_b.iter().max().unwrap(),
        "{selected_b:?}"
    );
    Ok(())
}

fn recall_tied(root: &Path, reverse: bool) -> Result<(Vec<i64>, Vec<i64>)> {
    let mut service = MemoraService::open(":memory:", root)?;
    let texts = [
        "Keep retry bounded for deterministic ranking.",
        "Keep retry bounded for deterministic ranking!",
    ];
    let mut ids = Vec::new();
    if reverse {
        ids.push(approve(&mut service, texts[1], 10)?);
        ids.push(approve(&mut service, texts[0], 12)?);
    } else {
        ids.push(approve(&mut service, texts[0], 10)?);
        ids.push(approve(&mut service, texts[1], 12)?);
    }
    let recalled = service.recall(
        &ContextRequest::new("retry bounded deterministic ranking", 4096),
        14,
    )?;
    Ok((ids, recalled.selected))
}

#[test]
fn context_pack_withholds_stale_code_bound_memory() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path(), "fn retry() {\n    1;\n}\n");
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let id = approve(&mut service, "Keep retry bounded in context packs", 10)?;
    bind_retry(&service, id)?;
    fs::write(dir.path().join("retry.rs"), "fn retry() {\n    8;\n}\n")?;
    let pack = service.context_pack(
        &memora_context::PackRequest::new("retry bounded context packs"),
        12,
    )?;
    assert!(
        pack.memory_context.iter().all(|memory| memory.id != id),
        "{pack:?}"
    );
    Ok(())
}

#[test]
fn legacy_locus_hash_survives_refresh_until_the_body_changes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path(), "fn retry() {\n    1;\n}\n");
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let id = approve(
        &mut service,
        "Keep retry bounded across parser upgrades",
        10,
    )?;
    bind_retry(&service, id)?;
    let symbol = "fn retry() {\n    1;\n}";
    let legacy = blake3::hash(symbol.replacen("retry", "\u{1e}", 1).as_bytes())
        .to_hex()
        .to_string();
    service.connection().execute(
        "UPDATE memory_locus SET body_hash=? WHERE memory_id=?",
        rusqlite::params![legacy, id],
    )?;
    service.engine().code_index().refresh()?;
    let current = service.recall(
        &ContextRequest::new("retry bounded parser upgrades", 4096),
        12,
    )?;
    assert!(current.selected.contains(&id), "{current:?}");
    fs::write(dir.path().join("retry.rs"), "fn retry() {\n    4;\n}\n")?;
    service.engine().code_index().refresh()?;
    let stale = service.recall(
        &ContextRequest::new("retry bounded parser upgrades", 4096),
        13,
    )?;
    assert!(!stale.selected.contains(&id), "{stale:?}");
    assert!(stale.withheld.contains(&id), "{stale:?}");
    Ok(())
}

#[test]
fn unsupported_text_anchor_is_not_withheld_as_stale() -> Result<()> {
    let dir = tempfile::tempdir()?;
    git(dir.path(), &["init", "-q", "-b", "main"]);
    git(dir.path(), &["config", "user.email", "memora@example.com"]);
    git(dir.path(), &["config", "user.name", "Memora"]);
    fs::write(dir.path().join("notes.txt"), "retry later\n")?;
    git(dir.path(), &["add", "notes.txt"]);
    git(dir.path(), &["commit", "-qm", "init"]);
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let id = approve(&mut service, "Keep retry notes bounded", 10)?;
    service.engine().code_index().refresh()?;
    service.bind_locus(
        id,
        &CodeLocus {
            path: "notes.txt".into(),
            symbol_name: "retry".into(),
            ..Default::default()
        },
    )?;
    let recalled = service.recall(&ContextRequest::new("retry notes bounded", 4096), 12)?;
    assert!(recalled.selected.contains(&id), "{recalled:?}");
    assert!(!recalled.withheld.contains(&id), "{recalled:?}");
    let explained = service.explain(id, 12)?;
    let applicability = explained.applicability.expect("applicability");
    assert_ne!(applicability.applicability, Applicability::Stale);
    assert!(
        applicability
            .stale
            .iter()
            .all(|reason| !reason.contains("symbol_deleted")),
        "{applicability:?}"
    );
    Ok(())
}

#[test]
fn workbench_knowledge_pack_withholds_stale_code_bound_memory() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path(), "fn retry() {\n    1;\n}\n");
    let db = dir.path().join("memora.db");
    let mut service = MemoraService::open(&db, dir.path())?;
    let id = approve(&mut service, "Keep retry bounded in workbench packs", 10)?;
    bind_retry(&service, id)?;
    drop(service);
    let mut workbench = memora_runtime::Workbench::open(
        db,
        dir.path().to_path_buf(),
        Some(dir.path().to_path_buf()),
    )?;
    let pack_cmd = || memora_runtime::Command::KnowledgePack {
        query: "retry bounded workbench packs".into(),
        mode: None,
        budget: None,
        include_candidates: false,
    };
    let current = workbench.dispatch(pack_cmd(), None, 12)?;
    let mut current_memories = current["memory_context"].as_array().into_iter().flatten();
    let current_ids: Vec<_> = current_memories
        .clone()
        .filter_map(|memory| memory["id"].as_i64())
        .collect();
    assert!(current_ids.contains(&id), "{current:?}");
    let memory = current_memories
        .find(|memory| memory["id"] == id)
        .expect("selected memory anchor");
    assert_eq!(memory["review_state"], "active", "{memory}");
    assert_eq!(memory["confirmation_state"], "unverified", "{memory}");
    assert_eq!(
        memory["applicability"]["applicability"], "current",
        "{memory}"
    );
    fs::write(dir.path().join("retry.rs"), "fn retry() {\n    8;\n}\n")?;
    let stale = workbench.dispatch(pack_cmd(), None, 13)?;
    let stale_ids: Vec<_> = stale["memory_context"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|memory| memory["id"].as_i64())
        .collect();
    assert!(!stale_ids.contains(&id), "{stale:?}");
    Ok(())
}

#[test]
fn deleting_the_only_symbol_withholds_the_anchored_memory() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path(), "fn retry() {\n    1;\n}\n");
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let id = approve(&mut service, "Keep retry bounded after the last symbol", 10)?;
    bind_retry(&service, id)?;
    fs::write(dir.path().join("retry.rs"), "// removed\n")?;
    let recalled = service.recall(&ContextRequest::new("retry bounded last symbol", 4096), 12)?;
    assert!(!recalled.selected.contains(&id), "{recalled:?}");
    assert!(recalled.withheld.contains(&id), "{recalled:?}");
    Ok(())
}

#[test]
fn task_context_and_task_evidence_withhold_stale_code_bound_memory() -> Result<()> {
    use memora_code::NavigationSession;
    use memora_runtime::{EvidenceSource, TaskEvidenceOptions, TaskRequest};

    let dir = tempfile::tempdir()?;
    init_repo(dir.path(), "fn retry() {\n    1;\n}\n");
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let id = approve(
        &mut service,
        "Always keep retry bounded in task delivery",
        10,
    )?;
    bind_retry(&service, id)?;

    let mut nav = NavigationSession::default();
    let req = TaskRequest {
        query: "Should retry stay bounded in task delivery?",
        intent: "should",
        budget: 8192,
        sessions: false,
        semantic: false,
        workspace: "default",
    };
    let current_task = service.task_context(req, &mut nav, 12)?;
    assert!(
        current_task
            .evidence
            .iter()
            .any(|item| item["source"] == "approved_memory" && item["id"] == id),
        "{current_task:?}"
    );

    let req = TaskRequest {
        query: "Should retry stay bounded in task delivery?",
        intent: "should",
        budget: 8192,
        sessions: false,
        semantic: false,
        workspace: "default",
    };
    let opts = TaskEvidenceOptions {
        sources: &[EvidenceSource::ApprovedMemory],
        expected_head: None,
        review_base: None,
    };
    let id_str = id.to_string();
    let current_ev = service.task_evidence(req, opts, &mut nav, 12, None)?;
    let current_ev_json = serde_json::to_value(&current_ev)?;
    assert!(
        current_ev_json["evidence"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|item| item["ref"]["record"] == id_str.as_str()),
        "{current_ev_json:?}"
    );
    assert_eq!(current_ev_json["providers"][0]["source"], "approved_memory");
    assert_eq!(current_ev_json["providers"][0]["lifecycle"], "current");
    assert_eq!(current_ev_json["providers"][0]["grounding"], "approved");
    assert_eq!(
        current_ev_json["providers"][0]["verification_required"],
        false
    );

    fs::write(dir.path().join("retry.rs"), "fn retry() {\n    9;\n}\n")?;
    service.engine().code_index().refresh()?;

    let req = TaskRequest {
        query: "Should retry stay bounded in task delivery?",
        intent: "should",
        budget: 8192,
        sessions: false,
        semantic: false,
        workspace: "default",
    };
    let stale_task = service.task_context(req, &mut nav, 13)?;
    assert!(
        !stale_task
            .evidence
            .iter()
            .any(|item| item["source"] == "approved_memory" && item["id"] == id),
        "{stale_task:?}"
    );

    let req = TaskRequest {
        query: "Should retry stay bounded in task delivery?",
        intent: "should",
        budget: 8192,
        sessions: false,
        semantic: false,
        workspace: "default",
    };
    let opts = TaskEvidenceOptions {
        sources: &[EvidenceSource::ApprovedMemory],
        expected_head: None,
        review_base: None,
    };
    let stale_ev = service.task_evidence(req, opts, &mut nav, 13, None)?;
    let stale_ev_json = serde_json::to_value(&stale_ev)?;
    assert!(
        !stale_ev_json["evidence"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|item| item["ref"]["record"] == id_str.as_str()),
        "{stale_ev_json:?}"
    );
    Ok(())
}

#[test]
fn workbench_trial_never_reintroduces_withheld_active_memory() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path(), "fn retry() {\n    1;\n}\n");
    let db = dir.path().join("memora.db");
    let mut service = MemoraService::open(&db, dir.path())?;
    let stale = approve(
        &mut service,
        "Keep retry bounded while charging payment",
        10,
    )?;
    bind_retry(&service, stale)?;
    let pending = service.propose(
        "local",
        proposal("Keep retry bounded while charging invoices"),
        12,
    )?;
    drop(service);
    let mut workbench = memora_runtime::Workbench::open(
        db,
        dir.path().to_path_buf(),
        Some(dir.path().to_path_buf()),
    )?;
    fs::write(dir.path().join("retry.rs"), "fn retry() {\n    8;\n}\n")?;
    let actual = workbench.dispatch(
        memora_runtime::Command::Lab {
            task: "retry bounded charging".into(),
            budget: 4096,
            trial: vec![pending],
        },
        None,
        13,
    )?;
    let has_id = |field: &str, id| {
        actual[field]["selected"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_i64() == Some(id))
    };
    assert!(!has_id("actual", stale), "{actual}");
    assert!(has_id("preview", pending), "{actual}");
    assert!(!has_id("preview", stale), "{actual}");
    assert!(
        actual["preview"]["withheld"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_i64() == Some(stale)),
        "{actual}"
    );
    assert!(
        actual["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["id"].as_i64() == Some(stale)),
        "{actual}"
    );
    Ok(())
}

#[test]
fn context_pack_propagates_applicability_filter_failure() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let id = approve(&mut service, "Keep retry bounded for filter failures", 10)?;
    let mut request = memora_context::PackRequest::new("retry bounded filter failures");
    request.include_code = false;
    request.include_domain = false;
    let current = service.engine().context_pack(&request, 12)?;
    assert!(current.memory_context.iter().any(|m| m.id == id));
    let result = service
        .engine()
        .context_pack_with_filter(&request, 12, |ids| {
            assert!(ids.contains(&id));
            anyhow::bail!("sentinel applicability failure")
        });
    assert_eq!(
        result.unwrap_err().to_string(),
        "sentinel applicability failure"
    );
    Ok(())
}

#[test]
fn withheld_top_ranked_memory_frees_budget_for_current_alternative() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path(), "fn retry() {\n    1;\n}\n");
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let fallback = approve(&mut service, "Keep retry bounded during payment!", 10)?;
    let stale = approve(&mut service, "Keep retry bounded during payment.", 12)?;
    bind_retry(&service, stale)?;
    let req = ContextRequest::new("retry bounded payment", 45);
    let before = service.recall(&req, 14)?;
    assert_eq!(before.selected, [stale], "{before:?}");
    fs::write(dir.path().join("retry.rs"), "fn retry() {\n    8;\n}\n")?;
    let after = service.recall(&req, 15)?;
    assert_eq!(after.selected, [fallback], "{after:?}");
    assert!(after.withheld.contains(&stale), "{after:?}");
    assert!(after.bytes <= req.budget, "{after:?}");
    Ok(())
}

fn dependency_fixture() -> Result<(tempfile::TempDir, MemoraService, i64)> {
    let dir = tempfile::tempdir()?;
    init_repo(
        dir.path(),
        "mod policy;\nuse policy::days;\nfn retry() -> i32 { window() }\nfn window()->i32 { days() }\n",
    );
    fs::write(dir.path().join("policy.rs"), "pub fn days()->i32 { 7 }\n")?;
    git(dir.path(), &["add", "policy.rs"]);
    let mut service = MemoraService::open(dir.path().join("lab.db"), dir.path())?;
    let id = approve(&mut service, "The payment retry window is seven days.", 10)?;
    bind_retry(&service, id)?;
    Ok((dir, service, id))
}

#[test]
fn dependency_confirmation_is_atomic_owned_and_revision_checked() -> Result<()> {
    use memora_runtime::dependencies::review;
    let (dir, mut service, id) = dependency_fixture()?;
    let initial = review(&service, id, 20, None, &[], &[])?;
    assert_eq!(initial.suggestions.len(), 2, "{initial:?}");
    assert_eq!(service.loci(id)?.len(), 1);
    let ids = initial
        .suggestions
        .iter()
        .map(|s| s.locus.stable_id.clone())
        .collect::<Vec<_>>();
    let token = Some(initial.revision.as_str());
    let other = tempfile::tempdir()?;
    let wrong = MemoraService::open(dir.path().join("lab.db"), other.path())?;
    assert!(review(&wrong, id, 20, None, &[], &[]).is_err());
    assert!(
        review(
            &service,
            id,
            20,
            token,
            &[ids[0].clone(), "unknown".into()],
            &[]
        )
        .is_err()
    );
    assert_eq!(service.loci(id)?.len(), 1);
    fs::write(dir.path().join("policy.rs"), "pub fn days()->i32 { 8 }\n")?;
    assert!(review(&service, id, 20, token, &ids, &[]).is_err());
    fs::write(dir.path().join("policy.rs"), "pub fn days()->i32 { 7 }\n")?;
    let saved = review(&service, id, 20, token, &ids, &[])?;
    assert_eq!(saved.confirmed.len(), 2);
    assert_eq!(service.loci(id)?.len(), 3);
    assert!(review(&service, id, 20, token, &ids, &[]).is_err());
    let removed = review(&service, id, 20, Some(&saved.revision), &[], &ids[..1])?;
    assert_eq!(removed.confirmed.len(), 1);
    assert_eq!(service.loci(id)?.len(), 2);
    service.bind_locus(id, &initial.suggestions[1].locus)?;
    let rebound = review(&service, id, 20, None, &[], &[])?;
    assert!(rebound.confirmed.is_empty());
    assert!(review(&service, id, 20, Some(&rebound.revision), &[], &ids[1..]).is_err());
    assert_eq!(service.loci(id)?.len(), 2);
    service.review(id, Review::Revoke, "local", 22)?;
    assert!(review(&service, id, 23, Some(&rebound.revision), &ids[..1], &[]).is_err());
    Ok(())
}

#[test]
fn confirmed_dependency_follows_live_edits_recovery_visibility_and_revocation() -> Result<()> {
    use memora_runtime::dependencies::review;
    let (dir, mut service, id) = dependency_fixture()?;
    let policy = dir.path().join("policy.rs");
    let rule = approve(
        &mut service,
        "Payment retry requires a second reviewer.",
        14,
    )?;
    let plan = review(&service, id, 20, None, &[], &[])?;
    let selected = plan
        .suggestions
        .iter()
        .find(|s| s.locus.path == "policy.rs")
        .expect("two-hop import");
    let ids = std::slice::from_ref(&selected.locus.stable_id);
    review(&service, id, 20, Some(&plan.revision), ids, &[])?;
    let check = |expected: bool| -> Result<()> {
        let recall = service.recall(&ContextRequest::new("payment retry", 4096), 21)?;
        assert_eq!(recall.selected.contains(&id), expected, "{recall:?}");
        assert!(recall.selected.contains(&rule));
        let pack = service.context_pack(&memora_context::PackRequest::new("payment retry"), 21)?;
        assert_eq!(
            pack.memory_context.iter().any(|m| m.id == id),
            expected,
            "{pack:?}"
        );
        let hook = service.hook_pre_edit(r#"{"tool_input":{"file_path":"retry.rs"}}"#, 21);
        assert_eq!(hook.text.contains("seven days"), expected, "{}", hook.text);
        Ok(())
    };
    check(true)?;
    fs::write(&policy, "pub fn days()->i32 { 9 }\n")?;
    check(false)?;
    fs::write(&policy, "pub fn days()->i32 { 7 }\nfn other(){}\n")?;
    check(true)?;
    fs::write(dir.path().join(".gitignore"), "policy.rs\n")?;
    check(false)?;
    fs::remove_file(dir.path().join(".gitignore"))?;
    check(true)?;
    service.review(id, Review::Revoke, "local", 22)?;
    assert!(
        !service
            .recall(&ContextRequest::new("payment retry", 4096), 23)?
            .selected
            .contains(&id)
    );
    Ok(())
}

#[test]
fn dependency_preserves_tracked_manual_file_anchors_outside_index_formats() -> Result<()> {
    use memora_runtime::dependencies::review;
    let (dir, service, id) = dependency_fixture()?;
    let config = dir.path().join("config.json");
    let contents = r#"{"days":7}"#;
    fs::write(&config, contents)?;
    git(dir.path(), &["add", "config.json"]);
    service.bind_locus(
        id,
        &CodeLocus {
            path: "config.json".into(),
            ..Default::default()
        },
    )?;
    let plan = review(&service, id, 20, None, &[], &[])?;
    let key = &plan.suggestions[0].locus.stable_id;
    review(
        &service,
        id,
        20,
        Some(&plan.revision),
        std::slice::from_ref(key),
        &[],
    )?;
    let check = |state: Applicability| -> Result<()> {
        let result = service.recall(&ContextRequest::new("payment retry", 4096), 21)?;
        assert_eq!(
            service
                .explain(id, 21)?
                .applicability
                .unwrap()
                .applicability,
            state
        );
        assert_eq!(
            result.selected.contains(&id),
            state == Applicability::Current
        );
        Ok(())
    };
    check(Applicability::Current)?;
    fs::write(&config, r#"{"days":9}"#)?;
    check(Applicability::Stale)?;
    fs::write(&config, contents)?;
    fs::write(dir.path().join(".gitignore"), "config.json\n")?;
    check(Applicability::Uncertain)?;
    fs::remove_file(dir.path().join(".gitignore"))?;
    check(Applicability::Current)?;
    git(dir.path(), &["rm", "--cached", "config.json"]);
    check(Applicability::Uncertain)
}

#[test]
fn revision_inherits_confirmed_dependencies_and_can_remove_them_independently() -> Result<()> {
    use memora_runtime::dependencies::review;
    let (dir, mut service, id) = dependency_fixture()?;
    let peer = approve(
        &mut service,
        "Review the payment window with operations.",
        14,
    )?;
    let plan = review(&service, id, 20, None, &[], &[])?;
    let selected = plan
        .suggestions
        .iter()
        .find(|s| s.locus.path == "policy.rs")
        .unwrap();
    let keys = std::slice::from_ref(&selected.locus.stable_id);
    let saved = review(&service, id, 20, Some(&plan.revision), keys, &[])?;
    let db = service.connection();
    let pair = db.query_row(
        "INSERT INTO memory_comparison(project,lhs,rhs,revision,relation,state,updated_at)
         VALUES(?,?,?,'old','related','pending',21) RETURNING id",
        rusqlite::params![service.project(), id, peer],
        |r| r.get::<_, i64>(0),
    )?;
    let advice = serde_json::json!({
        "action": "review_revision",
        "revision": "Payment retries are allowed for seven days."
    });
    let suggestion = db.query_row(
        "INSERT INTO comparison_suggestion(project,pair,target,digest,advice,created_at)
         VALUES(?,?,?,'digest',?,22) RETURNING id",
        rusqlite::params![service.project(), pair, id, advice.to_string()],
        |r| r.get::<_, i64>(0),
    )?;
    let version = db.query_row("PRAGMA data_version", [], |r| r.get(0))?;
    let revised = service
        .store()
        .confirm_suggestion(suggestion, "digest", version, 23)?
        .unwrap();
    let inherited = review(&service, revised, 24, None, &[], &[])?;
    assert_eq!(
        serde_json::to_value(&inherited.confirmed)?,
        serde_json::to_value(&saved.confirmed)?
    );
    assert_eq!(inherited.entries.len(), 1);
    fs::write(dir.path().join(".gitignore"), "policy.rs\n")?;
    assert_eq!(
        service
            .explain(revised, 25)?
            .applicability
            .unwrap()
            .applicability,
        Applicability::Uncertain
    );
    fs::remove_file(dir.path().join(".gitignore"))?;
    let refreshed = review(&service, revised, 26, None, &[], &[])?;
    let removed = review(&service, revised, 26, Some(&refreshed.revision), &[], keys)?;
    assert!(removed.confirmed.is_empty());
    assert_eq!(service.loci(revised)?.len(), 1);
    assert_eq!(service.loci(id)?.len(), 2);
    Ok(())
}
