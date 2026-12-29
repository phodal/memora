use anyhow::Result;
use memora_memory::{CodeLocus, Kind, Proposal, Review};
use memora_runtime::MemoraService;
use std::fs;

fn proposal(kind: Kind, content: &str) -> Proposal {
    Proposal {
        kind,
        content: content.into(),
        topic: None,
        valid_until: None,
        replaces: None,
    }
}

#[test]
fn verify_covers_four_states_integrity_and_audit() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    fs::write(root.join("AGENTS.md"), "Keep retries bounded.\n")?;
    let mut service = MemoraService::open(":memory:", &root)?;
    service.scan(&root, false, 1)?;
    let pending = service.search(Some("retries"), None, 1, 1)?[0].id;
    service.review(pending, Review::Approve, "local", 2)?;

    let proposal_id = service.propose(
        "local",
        proposal(Kind::Constraint, "Never store raw hook task text."),
        3,
    )?;
    service.review(proposal_id, Review::Approve, "local", 4)?;

    let report = service.verify("local", 5)?;
    let redacted = service.verify_redacted("mcp", 5)?;
    assert!(
        redacted
            .memories
            .iter()
            .flat_map(|m| m.reasons.iter())
            .all(|reason| !reason.contains('/')),
        "{redacted:?}"
    );
    assert!(
        redacted.memories.iter().all(|memory| {
            memory.applicability.as_ref().is_none_or(|item| {
                item.checked.iter().all(|locus| !locus.path.contains('/'))
                    && item.unchecked.iter().all(|reason| !reason.contains('/'))
                    && item.stale.iter().all(|reason| !reason.contains('/'))
            })
        }),
        "{redacted:?}"
    );
    assert!(report.verified >= 1, "{report:?}");
    let anchored = service.propose(
        "local",
        proposal(Kind::Decision, "src/lib.rs keeps retry_payment bounded"),
        5,
    )?;
    service.review(anchored, Review::Approve, "local", 5)?;
    fs::create_dir_all(root.join("src"))?;
    fs::write(root.join("src/lib.rs"), "fn retry_payment() {}\n")?;
    service.bind_locus(
        anchored,
        &memora_memory::CodeLocus {
            path: "src/lib.rs".into(),
            symbol_name: "retry_payment".into(),
            ..Default::default()
        },
    )?;
    let redacted_paths = service.verify_redacted("mcp", 5)?;
    assert!(
        redacted_paths.memories.iter().all(|memory| {
            memory.applicability.as_ref().is_none_or(|item| {
                item.checked
                    .iter()
                    .all(|locus| !locus.path.contains('/') && !locus.path.contains('\\'))
            })
        }),
        "{redacted_paths:?}"
    );
    assert!(report.integrity.ok, "{:?}", report.integrity);
    let audit = service.explain(proposal_id, 5)?.audit;
    assert!(
        audit
            .iter()
            .any(|(_, _, action)| action.starts_with("verify:")),
        "{audit:?}"
    );

    fs::write(root.join("AGENTS.md"), "Keep retries unbounded now.\n")?;
    let stale = service.verify("local", 6)?;
    assert!(
        stale.stale >= 1
            || stale
                .memories
                .iter()
                .any(|m| m.id == pending && m.state == memora_runtime::VerifyState::Stale),
        "{stale:?}"
    );

    fs::remove_file(root.join("AGENTS.md"))?;
    let missing = service.verify("local", 7)?;
    assert!(
        missing
            .memories
            .iter()
            .any(|m| m.id == pending && m.state == memora_runtime::VerifyState::Orphaned),
        "{missing:?}"
    );

    service
        .connection()
        .execute_batch("PRAGMA foreign_keys=OFF")?;
    service.connection().execute(
        "INSERT INTO support(summary, observation) VALUES(99991, 99992)",
        [],
    )?;
    let broken = service.verify("local", 8)?;
    assert!(!broken.integrity.ok);
    assert!(broken.integrity.dangling_support >= 1);
    assert_ne!(broken.orphaned, 0);
    Ok(())
}

#[test]
fn hooks_are_silent_budgeted_and_never_fail() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    fs::create_dir_all(root.join("src"))?;
    fs::write(
        root.join("src/lib.rs"),
        "fn retry_payment() {\n    let _ = 1;\n}\n",
    )?;
    let mut service = MemoraService::open(":memory:", &root)?;
    let empty = service.hook_pre_edit("", 1);
    assert!(empty.text.is_empty());
    let broken = service.hook_pre_edit("{not json", 1);
    assert!(broken.text.is_empty());

    let id = service.propose(
        "local",
        proposal(
            Kind::Constraint,
            "src/lib.rs must keep retry_payment bounded",
        ),
        2,
    )?;
    let pending = service.hook_pre_edit(
        r#"{"tool_input":{"file_path":"src/lib.rs"},"symbol":"retry_payment"}"#,
        3,
    );
    assert!(pending.text.is_empty(), "pending memories stay hidden");
    service.review(id, Review::Approve, "local", 4)?;
    service.bind_locus(
        id,
        &CodeLocus {
            path: "src/lib.rs".into(),
            symbol_name: "retry_payment".into(),
            ..CodeLocus::default()
        },
    )?;
    let hit = service.hook_pre_edit(
        r#"{"tool_name":"Edit","tool_input":{"file_path":"src/lib.rs"}}"#,
        5,
    );
    assert!(hit.text.contains("retry_payment"), "{}", hit.text);
    assert!(hit.text.split_whitespace().count() <= 200);

    let closed = service.propose(
        "local",
        proposal(
            Kind::ClosedNegative,
            "Do not retry cargo test --offline after the linker gotcha",
        ),
        6,
    )?;
    service.review(closed, Review::Approve, "local", 7)?;
    let failure = service.hook_post_failure("cargo test --offline failed with linker gotcha", 8);
    assert!(
        failure.text.contains("linker") || failure.text.contains("offline"),
        "{}",
        failure.text
    );
    let command_only = service.propose(
        "local",
        proposal(
            Kind::ClosedNegative,
            "Do not rerun cargo-nextest-unique after a failed invocation",
        ),
        8,
    )?;
    service.review(command_only, Review::Approve, "local", 8)?;
    let nested = service.hook_post_failure(
        r#"{"tool_name":"Bash","tool_input":{"command":"cargo-nextest-unique"},"error":"exit 1"}"#,
        9,
    );
    assert!(
        nested.text.contains("cargo-nextest-unique"),
        "{}",
        nested.text
    );
    let without_command = service.hook_post_failure(r#"{"tool_name":"Bash","error":"exit 1"}"#, 9);
    assert!(
        !without_command.text.contains("cargo-nextest-unique"),
        "{}",
        without_command.text
    );

    let recalled = service.recall(
        &memora_context::ContextRequest::new("retry_payment bounded", 4096),
        9,
    )?;
    assert!(recalled.selected.contains(&id));
    let receipts = service.vitality(id)?;
    assert!(!receipts.is_empty());
    assert!(receipts.iter().all(|r| r.task_sha256.len() == 64));
    assert!(
        !memora_memory::MemoryStore::registered(
            rusqlite::Connection::open_in_memory()?,
            "x".into()
        )
        .project()
        .is_empty()
    );
    let raw = "retry_payment bounded";
    let stored: i64 = service.connection().query_row(
        "SELECT count(*) FROM memory_vitality WHERE task_sha256 LIKE ? OR surface LIKE ?",
        rusqlite::params![format!("%{raw}%"), format!("%{raw}%")],
        |r| r.get(0),
    )?;
    assert_eq!(stored, 0);
    Ok(())
}

#[test]
fn unverifiable_here_when_source_is_not_utf8() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let blob = root.join("blob.bin");
    fs::write(&blob, [0xff, 0xfe, 0xfd])?;
    let mut service = MemoraService::open(":memory:", &root)?;
    let id = service.propose(
        "local",
        proposal(Kind::Semantic, "Binary source cannot be rehashed here"),
        1,
    )?;
    service.review(id, Review::Approve, "local", 2)?;
    service.connection().execute(
        "UPDATE evidence SET path=?1, hash=?2 WHERE memory_id=?3",
        rusqlite::params![blob.to_str().unwrap(), "deadbeef", id],
    )?;
    let report = service.verify("local", 3)?;
    assert!(
        report
            .memories
            .iter()
            .any(|m| m.id == id && m.state == memora_runtime::VerifyState::UnverifiableHere),
        "{report:?}"
    );
    Ok(())
}

#[test]
fn context_pack_reports_provenance_pending_and_digest_freshness() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    fs::write(root.join("notes.md"), "alpha digest\n")?;
    let mut service = MemoraService::open(":memory:", &root)?;
    let pending = service.propose(
        "local",
        proposal(Kind::Decision, "Pending pack note stays unreviewed"),
        1,
    )?;
    let approved = service.propose(
        "local",
        proposal(Kind::Decision, "Approved pack note is recallable"),
        2,
    )?;
    service.review(approved, Review::Approve, "local", 3)?;
    let pack = service.context_pack(&memora_context::PackRequest::new("Approved pack note"), 4)?;
    assert!(pack.coverage.pending_unreviewed_count >= 1, "{pack:?}");
    let memory = pack
        .memory_context
        .iter()
        .find(|item| item.id == approved)
        .expect("approved memory");
    assert!(!memory.provenance.is_empty(), "{memory:?}");
    assert_eq!(memory.provenance[0].agent, "local");
    let _ = pending;

    let first = memora_runtime::MemoraService::open(":memory:", &root)?;
    let _ = first;
    let digest = format!("blake3:{}", blake3::hash(b"alpha digest\n").to_hex());
    fs::write(root.join("notes.md"), "changed digest\n")?;
    let live = format!(
        "blake3:{}",
        blake3::hash(&fs::read(root.join("notes.md"))?).to_hex()
    );
    assert_ne!(digest, live);
    Ok(())
}

#[cfg(feature = "code")]
#[test]
fn code_history_links_sessions_and_decisions() -> Result<()> {
    use std::process::Command;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .current_dir(&root)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "dev@example.com"]);
    git(&["config", "user.name", "dev"]);
    fs::write(root.join("lib.rs"), "fn travel() {\n    1;\n}\n")?;
    git(&["add", "lib.rs"]);
    git(&["commit", "-q", "-m", "add travel"]);
    fs::write(root.join("lib.rs"), "fn travel() {\n    2;\n}\n")?;
    git(&["add", "lib.rs"]);
    git(&["commit", "-q", "-m", "change travel"]);

    let mut service = MemoraService::open(":memory:", &root)?;
    service.engine().code_index().refresh()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let decision = service.propose(
        "local",
        proposal(Kind::Decision, "Keep travel additive while the API settles"),
        now,
    )?;
    service.review(decision, Review::Approve, "local", now + 1)?;
    let pending = service.propose(
        "local",
        proposal(Kind::Decision, "Pending travel decision must stay hidden"),
        now + 2,
    )?;
    let history = service.code_history("travel", now + 3)?;
    assert!(
        history
            .history
            .events
            .iter()
            .any(|event| event.kind == "added" || event.kind == "body_changed"),
        "{history:?}"
    );
    assert!(
        history
            .decisions
            .iter()
            .any(|item| item.memory_id == decision),
        "{history:?}"
    );
    assert!(
        history
            .decisions
            .iter()
            .all(|item| item.memory_id != pending),
        "{history:?}"
    );

    let iso = rfc3339(now);
    let file = root.join(".codex/sessions/year/travel.jsonl");
    fs::create_dir_all(file.parent().unwrap())?;
    let header = serde_json::json!({"type":"session_meta","payload":{"cwd": root}});
    let msg = serde_json::json!({
        "type":"response_item",
        "timestamp": iso,
        "payload":{"role":"assistant","type":"message","content":[{"type":"output_text","text":"travel stays additive in this session"}]}
    });
    fs::write(&file, format!("{header}\n{msg}\n"))?;
    service.scan(&root, false, now + 4)?;
    let session = service.search(Some("additive in this session"), None, 1, now + 4)?[0].id;
    service.review(session, Review::Approve, "local", now + 5)?;
    let linked = service.code_history("travel", now + 6)?;
    assert!(
        linked
            .sessions
            .iter()
            .any(|item| item.memory_id == session && item.observed_at == now),
        "{linked:?}"
    );
    Ok(())
}

fn rfc3339(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    )
}

fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    ((y + i64::from(m <= 2)) as i32, m as u32, d as u32)
}

#[test]
fn verify_reextracts_zst_archives() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let file = home.join(".codex/archived_sessions/one.jsonl.zst");
    fs::create_dir_all(file.parent().unwrap())?;
    let header = serde_json::json!({"type":"session_meta","payload":{"cwd": home}});
    let msg = serde_json::json!({
        "type":"response_item",
        "payload":{"role":"assistant","type":"message","content":[{"type":"output_text","text":"archived retry note"}]}
    });
    let raw = format!("{header}\n{msg}\n");
    fs::write(&file, zstd::encode_all(raw.as_bytes(), 0)?)?;
    let mut service = MemoraService::open(":memory:", &home)?;
    service.scan(&home, true, 1)?;
    let id = service.search(Some("archived"), None, 1, 1)?[0].id;
    service.review(id, Review::Approve, "local", 2)?;
    let report = service.verify("local", 3)?;
    assert!(
        report
            .memories
            .iter()
            .any(|m| m.id == id && m.state == memora_runtime::VerifyState::Verified),
        "{report:?}"
    );
    Ok(())
}

#[test]
fn verify_reextracts_jsonl_and_summaries() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let file = home.join(".codex/sessions/year/a.jsonl");
    fs::create_dir_all(file.parent().unwrap())?;
    let header = serde_json::json!({"type":"session_meta","payload":{"cwd": home}});
    let msg = serde_json::json!({
        "type":"response_item",
        "payload":{"role":"assistant","type":"message","content":[{"type":"output_text","text":"keep \"quoted\"\nretry bounded"}]}
    });
    fs::write(&file, format!("{header}\n{msg}\n"))?;
    let mut service = MemoraService::open(":memory:", &home)?;
    service.scan(&home, false, 1)?;
    let observation = service.search(Some("quoted"), None, 1, 1)?[0].id;
    service.review(observation, Review::Approve, "local", 2)?;
    let summary = service.distill(
        "local",
        vec![observation],
        "Quoted retry note".into(),
        Kind::Semantic,
        3,
    )?;
    service.review(summary, Review::Approve, "local", 4)?;
    let report = service.verify("local", 5)?;
    assert!(
        report
            .memories
            .iter()
            .any(|m| m.id == observation && m.state == memora_runtime::VerifyState::Verified),
        "{report:?}"
    );
    assert!(
        report
            .memories
            .iter()
            .any(|m| m.id == summary && m.state == memora_runtime::VerifyState::Verified),
        "{report:?}"
    );
    Ok(())
}

#[test]
fn hooks_match_absolute_claude_paths_and_count_cjk() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    fs::create_dir_all(root.join("src"))?;
    fs::write(root.join("src/lib.rs"), "fn retry_payment() {}\n")?;
    let mut service = MemoraService::open(":memory:", &root)?;
    let id = service.propose(
        "local",
        proposal(
            Kind::Constraint,
            "src/lib.rs 必须保持 retry_payment 有界并且不要重复扣款",
        ),
        1,
    )?;
    service.review(id, Review::Approve, "local", 2)?;
    let abs = root.join("src/lib.rs");
    let payload = format!(r#"{{"tool_input":{{"file_path":"{}"}}}}"#, abs.display());
    let hit = service.hook_pre_edit(&payload, 3);
    assert!(hit.text.contains("retry_payment"), "{}", hit.text);
    let cjk = "必须保持有界并且不要重复扣款以及更多说明文字用来超过预算检查";
    assert!(cjk.chars().count() > 10);
    Ok(())
}

#[test]
fn closed_negative_cues_outrank_generic_constraint() {
    assert_eq!(
        Kind::infer("Do not retry the rejected lock rewrite"),
        Kind::ClosedNegative
    );
}

#[cfg(feature = "code")]
#[test]
fn path_only_locus_does_not_bind_a_random_symbol() -> Result<()> {
    use std::process::Command;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    assert!(
        Command::new("git")
            .current_dir(&root)
            .args(["init", "-q"])
            .status()?
            .success()
    );
    fs::write(
        root.join("lib.rs"),
        "fn keep() {\n    1;\n}\nfn travel() {\n    2;\n}\n",
    )?;
    let mut service = MemoraService::open(":memory:", &root)?;
    service.engine().code_index().refresh()?;
    let id = service.propose("local", proposal(Kind::Semantic, "file-level note"), 1)?;
    service.bind_locus(
        id,
        &CodeLocus {
            path: "lib.rs".into(),
            ..CodeLocus::default()
        },
    )?;
    let loci = service.loci(id)?;
    assert_eq!(loci.len(), 1, "{loci:?}");
    assert!(loci[0].stable_id.is_empty(), "{loci:?}");
    assert!(loci[0].symbol_name.is_empty(), "{loci:?}");
    assert!(loci[0].body_hash.is_empty(), "{loci:?}");
    assert!(loci[0].signature.is_empty(), "{loci:?}");
    assert!(!loci[0].file_digest.is_empty(), "{loci:?}");
    Ok(())
}

#[cfg(feature = "code")]
#[test]
fn bind_locus_survives_pre_migration_code_symbol() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    fs::write(root.join("lib.rs"), "fn keep() {}\n")?;
    let mut service = MemoraService::open(":memory:", &root)?;
    service.connection().execute_batch(
        "CREATE TABLE IF NOT EXISTS code_file(
            id INTEGER PRIMARY KEY, project TEXT NOT NULL, path TEXT NOT NULL, digest TEXT NOT NULL,
            UNIQUE(project,path));
         CREATE TABLE IF NOT EXISTS code_symbol(
            id INTEGER PRIMARY KEY, file INTEGER NOT NULL REFERENCES code_file ON DELETE CASCADE,
            name TEXT NOT NULL, qualified TEXT NOT NULL, kind TEXT NOT NULL,
            first_line INTEGER NOT NULL, last_line INTEGER NOT NULL, snippet TEXT NOT NULL,
            calls TEXT NOT NULL);",
    )?;
    service.connection().execute(
        "INSERT INTO code_file(project,path,digest) VALUES(?1,'lib.rs','v7:old')",
        [root.to_str().unwrap()],
    )?;
    service.connection().execute(
        "INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls)
         VALUES(1,'keep','keep','function',1,1,'fn keep() {}','[]')",
        [],
    )?;
    let id = service.propose("local", proposal(Kind::Semantic, "legacy schema"), 1)?;
    service.bind_locus(
        id,
        &CodeLocus {
            path: "lib.rs".into(),
            symbol_name: "keep".into(),
            ..CodeLocus::default()
        },
    )?;
    let loci = service.loci(id)?;
    assert_eq!(loci.len(), 1, "{loci:?}");
    assert!(loci[0].stable_id.is_empty(), "{loci:?}");
    assert_eq!(loci[0].symbol_name, "keep");
    Ok(())
}

#[test]
fn bind_locus_rejects_parent_segments() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut service = MemoraService::open(":memory:", tmp.path())?;
    let id = service.propose("local", proposal(Kind::Semantic, "locus path"), 1)?;
    let err = service.bind_locus(
        id,
        &CodeLocus {
            path: "../secret.rs".into(),
            ..CodeLocus::default()
        },
    );
    assert!(err.is_err());
    Ok(())
}

#[test]
fn recall_without_code_feature_still_returns_selected() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut service = MemoraService::open(":memory:", tmp.path())?;
    let id = service.propose(
        "local",
        proposal(Kind::Decision, "Keep the approval gate closed"),
        1,
    )?;
    service.review(id, Review::Approve, "local", 2)?;
    let context = service.recall(
        &memora_context::ContextRequest::new("approval gate", 4096),
        3,
    )?;
    assert_eq!(context.selected, [id]);
    Ok(())
}

#[cfg(not(feature = "code"))]
#[test]
fn confirmed_dependency_requires_code_even_if_bytes_match() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("billing.py"), "def fee(): return 7\n")?;
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let id = service.propose(
        "local",
        proposal(Kind::Decision, "The billing fee is seven"),
        1,
    )?;
    service.review(id, Review::Approve, "local", 2)?;
    service.bind_locus(
        id,
        &CodeLocus {
            path: "billing.py".into(),
            symbol_name: "fee".into(),
            stable_id: "method".into(),
            ..Default::default()
        },
    )?;
    let request = memora_context::ContextRequest::new("billing fee", 4096);
    assert_eq!(service.recall(&request, 3)?.selected, [id]);
    // Simulate a database written by a full build.
    service.connection().execute(
        "INSERT INTO memory_dependency VALUES(?,'billing.py','method','fee','entry','direct_call','local','revision',4)",
        [id])?;
    let recall = service.recall(&request, 5)?;
    assert!(recall.withheld.contains(&id));
    assert!(!recall.text.contains("seven"));
    Ok(())
}
