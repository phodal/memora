use anyhow::Result;
use memora_handoff::{
    ContextRequestInput, HandoffError, PrepareRequest, ProgressInput, SessionRefInput, TargetInput,
    WorkHandoffStatus, WorkItemInput, WorkStore, empty_content,
};
use memora_storage::{apply_sql, open, open_in_memory};
use serde_json::json;

fn request(title: &str, key: Option<&str>) -> PrepareRequest {
    PrepareRequest {
        work_item: WorkItemInput {
            id: None,
            external_ref: None,
            title: Some(title.into()),
            goal: Some("Keep retries idempotent".into()),
            acceptance_criteria: vec!["no double charge".into()],
        },
        reason: "agent_switch".into(),
        target: Some(TargetInput {
            agent: Some("codex".into()),
            role: Some("implementer".into()),
        }),
        source_session: Some(SessionRefInput {
            provider: Some("claude_code".into()),
            native_session_id: Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into()),
            imported_session_ref: None,
            previous_native_session_id: None,
        }),
        progress: ProgressInput {
            next_steps: vec!["add recovery tests".into()],
            ..ProgressInput::default()
        },
        decisions: vec![],
        historical_validation: vec![],
        source_reads: vec![],
        workspace: None,
        context_request: ContextRequestInput::default(),
        idempotency_key: key.map(ToOwned::to_owned),
        expires_at: None,
    }
}

fn pack_for(now: i64) -> memora_handoff::ContextPackContent {
    let mut pack = empty_content("pending", "pending", now);
    pack.task = json!({"goal": "Keep retries idempotent"});
    pack.progress = json!({"next_steps": ["add recovery tests"]});
    pack.coverage.requested = vec!["task".into(), "memory_context".into()];
    pack.coverage.covered = vec!["task".into()];
    pack
}

#[test]
fn prepare_accept_complete_does_not_close_work_item() -> Result<()> {
    let db = open_in_memory()?;
    let store = WorkStore::new(&db, "/tmp/project")?;
    let prepared = store.prepare(
        "claude",
        &request("Retry payments", Some("k1")),
        pack_for(10),
        10,
    )?;
    assert_eq!(prepared.status, WorkHandoffStatus::Prepared);
    assert_eq!(prepared.version, 1);
    let replay = store.prepare(
        "claude",
        &request("Retry payments", Some("k1")),
        pack_for(11),
        11,
    )?;
    assert_eq!(replay.handoff_id, prepared.handoff_id);

    let mut different = request("Retry payments", Some("k1"));
    different.work_item.goal = Some("different goal text for conflict".into());
    let conflict = store
        .prepare("claude", &different, pack_for(12), 12)
        .unwrap_err();
    assert!(conflict.to_string().contains("idempotency_conflict"));

    assert!(
        store
            .accept("cursor", &prepared.handoff_id, 1, None, 20)
            .unwrap_err()
            .to_string()
            .contains("actor_mismatch")
    );
    let accepted = store.accept("codex", &prepared.handoff_id, 1, None, 21)?;
    assert_eq!(accepted.status, WorkHandoffStatus::Accepted);
    assert_eq!(accepted.version, 2);
    let version_err = store
        .complete(
            "codex",
            &prepared.handoff_id,
            1,
            "continued",
            memora_handoff::HandoffResult {
                summary: "mapped the state machine".into(),
                ..Default::default()
            },
            22,
        )
        .unwrap_err();
    assert!(version_err.to_string().contains("version_conflict"));

    let completed = store.complete(
        "codex",
        &prepared.handoff_id,
        2,
        "continued",
        memora_handoff::HandoffResult {
            summary: "mapped the state machine".into(),
            verification: vec![memora_handoff::VerificationItem {
                name: "unit tests".into(),
                status: "not_run".into(),
                execution_ref: None,
                commit: None,
            }],
            ..Default::default()
        },
        23,
    )?;
    assert_eq!(completed.handoff.status, WorkHandoffStatus::Completed);
    assert_eq!(
        completed.work_item.status,
        memora_handoff::WorkItemStatus::Open
    );
    assert!(
        completed
            .events
            .iter()
            .any(|event| event.event_type == "prepared")
    );
    assert!(
        completed
            .events
            .iter()
            .any(|event| event.event_type == "completed")
    );
    Ok(())
}

#[test]
fn work_item_supports_multiple_sessions_and_handoffs() -> Result<()> {
    let db = open_in_memory()?;
    let store = WorkStore::new(&db, "/tmp/project")?;
    let first = store.prepare("claude", &request("Shared work", Some("a")), pack_for(1), 1)?;
    let mut second = request("Shared work", Some("b"));
    second.work_item.id = Some(first.work_item_id.clone());
    second.work_item.title = None;
    second.work_item.goal = None;
    second.source_session = Some(SessionRefInput {
        provider: Some("claude_code".into()),
        native_session_id: Some("bbbbbbbb-cccc-dddd-eeee-ffffffffffff".into()),
        imported_session_ref: None,
        previous_native_session_id: Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into()),
    });
    let prepared = store.prepare("claude", &second, pack_for(2), 2)?;
    assert_eq!(prepared.work_item_id, first.work_item_id);
    let lineage = store.session_lineage(&first.work_item_id)?;
    assert!(lineage.len() >= 2);
    assert_ne!(lineage[0].native_session_id, lineage[1].native_session_id);
    Ok(())
}

#[test]
fn project_isolation_hides_foreign_ids() -> Result<()> {
    let db = open_in_memory()?;
    let left = WorkStore::new(&db, "/tmp/left")?;
    let right = WorkStore::new(&db, "/tmp/right")?;
    let prepared = left.prepare("claude", &request("Secret work", None), pack_for(1), 1)?;
    let err = right.get(&prepared.handoff_id, 2).unwrap_err();
    assert!(err.to_string().contains("not_found"));
    assert!(!err.to_string().contains(&prepared.work_item_id));
    Ok(())
}

#[test]
fn lease_expiry_allows_reclaim_and_blocks_late_complete() -> Result<()> {
    let db = open_in_memory()?;
    let store = WorkStore::new(&db, "/tmp/project")?;
    let prepared = store.prepare("claude", &request("Lease work", None), pack_for(1), 1)?;
    let accepted = store.accept("codex", &prepared.handoff_id, 1, None, 10)?;
    let lease_until = accepted.lease_until.unwrap();
    let recovered = store.get(&prepared.handoff_id, lease_until + 1)?;
    assert_eq!(recovered.handoff.status, WorkHandoffStatus::Prepared);
    let late = store
        .complete(
            "codex",
            &prepared.handoff_id,
            recovered.handoff.version,
            "continued",
            memora_handoff::HandoffResult {
                summary: "late".into(),
                ..Default::default()
            },
            lease_until + 2,
        )
        .unwrap_err();
    assert!(late.to_string().contains("state_conflict"));
    let reclaimed = store.accept(
        "codex",
        &prepared.handoff_id,
        recovered.handoff.version,
        None,
        lease_until + 3,
    )?;
    assert_eq!(reclaimed.lease_owner.as_deref(), Some("codex"));
    Ok(())
}

#[test]
fn same_second_refresh_preserves_the_whole_pack_chain() -> Result<()> {
    let db = open_in_memory()?;
    let store = WorkStore::new(&db, "/tmp/project")?;
    let first = store.prepare("claude", &request("Refresh", None), pack_for(1), 1)?;
    let mut parent = first.context_pack.id;
    for version in 1..=3 {
        let (view, _) = store.refresh("claude", &first.handoff_id, version, pack_for(1), 1)?;
        let id = view.handoff.context_pack_id.unwrap();
        assert_ne!(id, parent);
        assert_eq!(store.pack(&id)?.parent_pack_id, Some(parent));
        assert_eq!(view.handoff.version, version + 1);
        parent = id;
    }
    Ok(())
}

#[test]
fn refresh_keeps_old_pack_and_events_are_append_only() -> Result<()> {
    let db = open_in_memory()?;
    let store = WorkStore::new(&db, "/tmp/project")?;
    let prepared = store.prepare("claude", &request("Refresh", None), pack_for(1), 1)?;
    let original = prepared.context_pack.id.clone();
    let mut next = pack_for(2);
    next.memory_context = vec![json!({"id": 7, "summary": "approved rule"})];
    let (view, diff) = store.refresh("claude", &prepared.handoff_id, 1, next, 2)?;
    assert_ne!(
        view.handoff.context_pack_id.as_deref(),
        Some(original.as_str())
    );
    assert!(diff.added.iter().any(|item| item.contains("memory")) || view.context_pack.is_some());
    let old = db.query_row(
        "SELECT digest FROM handoff_context_pack WHERE id=?1",
        [&original],
        |row| row.get::<_, String>(0),
    )?;
    assert!(!old.is_empty());
    assert!(
        db.execute(
            "UPDATE handoff_event SET actor='x' WHERE handoff_id=?1",
            [&prepared.handoff_id]
        )
        .is_err()
    );
    assert!(
        db.execute(
            "UPDATE handoff_context_pack SET digest='x' WHERE id=?1",
            [&original]
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn migration_upgrades_legacy_session_handoff() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("center.sqlite3");
    let db = open(&path)?;
    apply_sql(
        &db,
        "CREATE TABLE session_handoff(
            id INTEGER PRIMARY KEY,
            project TEXT NOT NULL,
            portable_id TEXT NOT NULL,
            source_session_id TEXT NOT NULL,
            source_agent_id TEXT NOT NULL,
            source_runtime TEXT,
            target_constraints TEXT NOT NULL,
            objective TEXT NOT NULL,
            summary TEXT NOT NULL,
            decisions TEXT NOT NULL,
            pending_steps TEXT NOT NULL,
            blockers TEXT NOT NULL,
            changed_files TEXT NOT NULL,
            artifact_refs TEXT NOT NULL,
            source_sequence INTEGER NOT NULL,
            source_checkpoint TEXT,
            git_branch TEXT,
            base_commit TEXT,
            head_commit TEXT,
            content_hash TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            expires_at INTEGER,
            status TEXT NOT NULL DEFAULT 'open',
            accepted_at INTEGER,
            accepted_by TEXT,
            successor_session_id TEXT,
            idempotency_key TEXT
        );",
    )?;
    WorkStore::ensure_schema(&db)?;
    WorkStore::ensure_schema(&db)?;
    let store = WorkStore::new(&db, "/tmp/project")?;
    store.prepare("claude", &request("Migrated", None), pack_for(1), 1)?;
    Ok(())
}

#[test]
fn context_pages_split_on_utf8_boundaries() -> Result<()> {
    let db = open_in_memory()?;
    let store = WorkStore::new(&db, "/tmp/project")?;
    let mut pack = pack_for(1);
    pack.task = json!({"goal": "支付失败后必须复用原交易幂等身份，避免重复扣款。"});
    let prepared = store.prepare("claude", &request("utf8-page", None), pack, 1)?;
    let mut assembled = String::new();
    let mut cursor = None;
    loop {
        let page = store.context(
            &prepared.handoff_id,
            Some("all"),
            cursor.as_deref(),
            Some(7),
            2,
        )?;
        assert_eq!(page.digest, prepared.context_pack.digest);
        let text = if page.content.get("encoding").is_some() {
            page.content["text"].as_str().unwrap().to_string()
        } else {
            page.content.to_string()
        };
        assert!(!text.contains('\u{FFFD}'));
        assembled.push_str(&text);
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    assert!(assembled.contains("支付失败后必须复用原交易幂等身份"));
    let full = store.context(&prepared.handoff_id, Some("all"), None, None, 3)?;
    assert_eq!(full.digest, prepared.context_pack.digest);
    Ok(())
}

#[test]
fn prepared_refresh_rejects_unrelated_actor() -> Result<()> {
    let db = open_in_memory()?;
    let store = WorkStore::new(&db, "/tmp/project")?;
    let prepared = store.prepare("claude", &request("refresh-auth", None), pack_for(1), 1)?;
    let err = store
        .refresh("mallory", &prepared.handoff_id, 1, pack_for(2), 2)
        .unwrap_err();
    assert!(err.to_string().contains("actor_mismatch"));
    store.refresh("claude", &prepared.handoff_id, 1, pack_for(3), 3)?;
    Ok(())
}

#[test]
fn context_cursor_is_bound_to_pack() -> Result<()> {
    let db = open_in_memory()?;
    let store = WorkStore::new(&db, "/tmp/project")?;
    let prepared = store.prepare("claude", &request("Cursor", None), pack_for(1), 1)?;
    let page = store.context(&prepared.handoff_id, Some("task"), None, Some(32), 2)?;
    if let Some(cursor) = page.next_cursor {
        let err = store
            .context(
                &prepared.handoff_id,
                Some("progress"),
                Some(&cursor),
                Some(32),
                3,
            )
            .unwrap_err();
        assert!(err.to_string().contains("invalid_argument") || err.to_string().contains("cursor"));
    }
    let _ = HandoffError::NotFound;
    Ok(())
}

#[test]
fn missing_native_session_is_unknown_not_guessed() -> Result<()> {
    let db = open_in_memory()?;
    let store = WorkStore::new(&db, "/tmp/project")?;
    let mut req = request("Unknown session", None);
    req.source_session = Some(SessionRefInput {
        provider: Some("cursor".into()),
        native_session_id: None,
        imported_session_ref: None,
        previous_native_session_id: None,
    });
    req.target = None;
    let prepared = store.prepare("cursor", &req, pack_for(1), 1)?;
    let view = store.get(&prepared.handoff_id, 2)?;
    let session = view.handoff.from_session.unwrap();
    assert!(session.native_session_id.is_none());
    assert_eq!(
        session.identity_confidence,
        memora_handoff::IdentityConfidence::Unknown
    );
    assert_eq!(
        session.capture_status,
        memora_handoff::CaptureStatus::Unavailable
    );
    Ok(())
}

#[test]
fn passed_verification_requires_execution_and_commit() -> Result<()> {
    let db = open_in_memory()?;
    let store = WorkStore::new(&db, "/tmp/project")?;
    let mut req = request("Verify", None);
    req.target = None;
    let prepared = store.prepare("claude", &req, pack_for(1), 1)?;
    store.accept("claude", &prepared.handoff_id, 1, None, 2)?;
    let err = store
        .complete(
            "claude",
            &prepared.handoff_id,
            2,
            "continued",
            memora_handoff::HandoffResult {
                summary: "claimed tests passed".into(),
                verification: vec![memora_handoff::VerificationItem {
                    name: "unit tests".into(),
                    status: "passed".into(),
                    execution_ref: None,
                    commit: None,
                }],
                ..Default::default()
            },
            3,
        )
        .unwrap_err();
    assert!(err.to_string().contains("execution_ref"));
    Ok(())
}

#[test]
fn legacy_pack_digest_survives_pending_count_default() -> Result<()> {
    let db = open_in_memory()?;
    let store = WorkStore::new(&db, "/tmp/project")?;
    let prepared = store.prepare(
        "claude",
        &request("Legacy digest", Some("legacy-digest")),
        pack_for(10),
        10,
    )?;
    let page = store.context(&prepared.handoff_id, Some("all"), None, None, 11)?;
    assert!(!page.digest.is_empty());
    let encoded = serde_json::to_value(&pack_for(10).coverage)?;
    assert!(encoded.get("pending_unreviewed_count").is_none());
    Ok(())
}

#[test]
fn same_second_identical_requests_in_two_projects_are_isolated() -> Result<()> {
    let db = open_in_memory()?;
    let a = WorkStore::new(&db, "/tmp/a")?;
    let b = WorkStore::new(&db, "/tmp/b")?;
    let input = request("Shared title", Some("same-key"));
    let first = a.prepare("claude", &input, pack_for(1), 1)?;
    let second = b.prepare("claude", &input, pack_for(1), 1)?;
    assert_ne!(first.handoff_id, second.handoff_id);
    assert_ne!(first.context_pack.id, second.context_pack.id);
    assert!(a.get(&second.handoff_id, 1).is_err());
    assert!(b.pack(&first.context_pack.id).is_err());
    Ok(())
}

#[test]
fn budget_counts_the_sealed_digest_and_drops_paired_knowledge_evidence() -> Result<()> {
    let mut content = empty_content("h", "c", 1);
    content
        .domain_context
        .push(json!({"id":"rule","summary":"工作项保持原状态".repeat(50)}));
    content.evidence.push(memora_handoff::EvidenceRef {
        kind: "knowledge".into(),
        locator: json!({"domain_id":"rule"}),
        source_digest: None,
        provenance: "approved".into(),
        freshness: memora_handoff::EvidenceFreshness::Current,
        relation: None,
    });
    let (sealed, _, used, truncated) = memora_handoff::seal_pack(content.clone(), 9999)?;
    assert!(!truncated);
    assert_eq!(used, serde_json::to_vec(&sealed)?.len());
    let (small, _, bytes, truncated) = memora_handoff::seal_pack(content, used - 1)?;
    assert!(truncated && bytes < used);
    assert_eq!(bytes, serde_json::to_vec(&small)?.len());
    assert!(small.domain_context.is_empty() && small.evidence.is_empty());
    Ok(())
}
