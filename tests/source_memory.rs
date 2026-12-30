//! Cross-domain invariants. Keep the old schema fixture independent of the scanner.
use anyhow::Result;
use memora::{Kind, MemoraService, MemoryStore, Proposal, Review, State};
use std::fs;

#[test]
fn source_sync_preserves_positions_without_creating_any_memories() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let text = "Release must use an offline sandbox";
    fs::write(root.join("AGENTS.md"), text)?;
    fs::write(root.join("CLAUDE.md"), text)?;
    let mut db = MemoraService::open(":memory:", root)?;
    assert_eq!(db.scan(root, false, 1)?.observations, 2);
    assert_eq!(db.scan(root, false, 2)?.unchanged, 2);
    for table in ["memory", "audit", "terms"] {
        assert_eq!(
            db.connection()
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))?,
            0
        );
    }
    assert!(db.inbox(10, 2)?.is_empty());
    let sources = db.search(Some("release"), Some(State::Source), 10, 2)?;
    assert_eq!(sources.len(), 1);
    let id = sources[0].id;
    let refs = db.source_refs(id)?;
    assert_eq!(refs.len(), 2);
    assert_ne!(refs[0].occurrence, refs[1].occurrence);
    let summary = db.distill(
        "owner",
        vec![id],
        "Release in sandbox".into(),
        Kind::Constraint,
        2,
    )?;
    assert_ne!(summary, id);
    db.review(summary, Review::Approve, "owner", 3)?;
    assert_eq!(db.explain(summary, 3)?.evidence.len(), 2);
    let pinned = db.memory_support(summary)?;
    assert_eq!(pinned.len(), 2);
    assert!(pinned.iter().all(|s| s.memory_id == summary
        && s.document_id == id
        && s.live
        && refs.iter().any(|r| r.occurrence == s.occurrence)));
    db.connection().execute(
        "INSERT INTO source_embedding VALUES(?,'model','space','digest',0,8,x'01')",
        [id],
    )?;
    db.propose_source(id, "owner", 4)?;
    assert!(
        db.connection()
            .prepare("SELECT 1 FROM embedding WHERE memory_id=? AND backend='space'")?
            .exists([id])?
    );
    assert_eq!(db.inbox(10, 4)?[0].id, id);
    db.review(id, Review::Approve, "owner", 5)?;
    // A pattern can depend on an approved summary as well as a direct proposal.
    let pattern = db.propose(
        "owner",
        Proposal {
            kind: Kind::Constraint,
            content: "Sandbox pattern".into(),
            topic: None,
            valid_until: None,
            replaces: None,
        },
        5,
    )?;
    db.connection().execute("INSERT INTO evidence VALUES(?,'distill','pattern:release','site','pattern',NULL,'digest',1)",[pattern])?;
    db.connection()
        .execute("INSERT INTO support VALUES(?,?)", [pattern, summary])?;
    db.connection()
        .execute("INSERT INTO support VALUES(?,?)", [pattern, id])?;
    db.review(pattern, Review::Approve, "owner", 5)?;
    assert_eq!(db.explain(pattern, 5)?.memory.state, State::Active);
    assert!(
        db.distill(
            "owner",
            vec![pattern],
            "Recursive summary".into(),
            Kind::Decision,
            5
        )
        .is_err()
    );
    fs::remove_file(root.join("CLAUDE.md"))?;
    db.scan(root, false, 6)?;
    assert_eq!(db.explain(id, 6)?.memory.sources, 1);
    assert_eq!(db.explain(summary, 6)?.memory.state, State::Active);
    fs::write(root.join("AGENTS.md"), "Another rule")?;
    db.scan(root, false, 7)?;
    for key in [id, summary] {
        assert_eq!(db.explain(key, 7)?.memory.state, State::Stale);
    }
    assert!(db.inbox(10, 7)?.is_empty());
    assert!(db.propose_source(id, "owner", 8).is_err());
    fs::write(root.join("CLAUDE.md"), format!("New entry\n\n{text}"))?;
    db.scan(root, false, 9)?;
    db.reindex()?;
    for key in [id, summary] {
        assert_eq!(db.explain(key, 9)?.memory.state, State::Stale);
    }
    assert!(db.source_refs(id)?.iter().any(|r| r.live));
    for key in [id, summary] {
        let support = db.memory_support(key)?;
        assert_eq!(support.len(), 2);
        assert!(
            support
                .iter()
                .all(|s| !s.live && pinned.iter().any(|p| p.occurrence == s.occurrence))
        );
    }
    db.connection().execute_batch(
        "DROP VIEW supported_memory; CREATE VIEW supported_memory AS SELECT * FROM memory;",
    )?;
    for key in [id, summary, pattern] {
        assert_eq!(db.explain(key, 9)?.memory.state, State::Stale);
    }
    assert!(
        !db.explain(pattern, 9)?
            .evidence
            .iter()
            .any(|e| e.live && e.role == "document")
    );
    for key in [id, summary] {
        let detail = db.explain(key, 9)?;
        assert!(!detail.evidence.iter().any(|e| e.live));
        assert_eq!(detail.strength.observations, 0);
    }
    Ok(())
}

#[test]
fn migration_preserves_review_history_and_does_not_guess_unknown_origins() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let project = temp.path().canonicalize()?;
    let path = project.join("old.db");
    let old = memora::storage::open(&path)?;
    old.execute_batch(include_str!("fixtures/memory_legacy.sql"))?;
    for (id, state) in [
        (1, "pending"),
        (2, "active"),
        (3, "rejected"),
        (4, "pending"),
    ] {
        let content = format!("release check {id}");
        let proposal = Proposal {
            kind: Kind::Constraint,
            content: content.clone(),
            topic: None,
            valid_until: None,
            replaces: None,
        };
        let origin = if id == 4 { "unknown" } else { "scan" };
        let fp = blake3::hash(&serde_json::to_vec(&(origin, proposal))?)
            .to_hex()
            .to_string();
        old.execute(
            "INSERT INTO memory(id,project,fingerprint,kind,content,state,observed_at)
            VALUES(?,?,?,'constraint',?,?,1)",
            memora::storage::rusqlite::params![id, project.to_str(), fp, content, state],
        )?;
        old.execute(
            "INSERT INTO evidence VALUES(?,'project','AGENTS.md',?,'document',NULL,?,1)",
            memora::storage::rusqlite::params![
                id,
                format!("line:{id}"),
                blake3::hash(content.as_bytes()).to_hex().to_string()
            ],
        )?;
        old.execute(
            "INSERT INTO terms(rowid,body) VALUES(?,?)",
            memora::storage::rusqlite::params![id, content],
        )?;
        old.execute(
            "INSERT INTO audit VALUES(?,1,'local',?)",
            memora::storage::rusqlite::params![
                id,
                if state == "pending" {
                    "proposed"
                } else {
                    state
                }
            ],
        )?;
    }
    old.execute(
        "INSERT INTO memory(id,project,fingerprint,kind,content,state,observed_at)
         VALUES(5,?,'summary','constraint','release','active',2)",
        [project.to_str()],
    )?;
    old.execute("INSERT INTO support VALUES(5,1)", [])?;
    old.execute_batch(
        "CREATE TRIGGER interrupt_backfill BEFORE UPDATE OF state ON memory BEGIN
        SELECT RAISE(ABORT,'simulated interruption'); END;",
    )?;
    drop(old);
    let plan = MemoryStore::source_inventory(&path, &project)?;
    assert!(!plan.installed);
    assert_eq!(plan.scan_documents, 3);
    assert_eq!(plan.retained_ids, [4]);
    assert!(MemoryStore::open(&path, &project).is_err());
    let old = memora::storage::open(&path)?;
    assert!(
        !old.prepare("SELECT 1 FROM sqlite_schema WHERE name='source_document'")?
            .exists([])?
    );
    old.execute_batch("DROP TRIGGER interrupt_backfill")?;
    drop(old);
    for _ in 0..2 {
        let db = MemoryStore::open(&path, &project)?;
        assert_eq!(db.explain(1, 3)?.memory.state, State::Source);
        assert_eq!(db.explain(2, 3)?.memory.state, State::Active);
        assert_eq!(db.explain(3, 3)?.memory.state, State::Rejected);
        assert_eq!(db.explain(3, 3)?.audit[0].2, "rejected");
        assert_eq!(
            db.inbox(10, 3)?.iter().map(|m| m.id).collect::<Vec<_>>(),
            [4]
        );
        assert_eq!(db.explain(5, 3)?.memory.state, State::Active);
        assert_eq!(db.source_refs(1)?.len(), 1);
        assert!(db.source_refs(4)?.is_empty());
        let legacy = db.memory_support(4)?;
        assert_eq!(legacy.len(), 1);
        assert!(legacy[0].occurrence < 0);
        assert_eq!(legacy[0].path, "AGENTS.md");
        let other = tempfile::tempdir()?;
        let other_store = MemoryStore::open(&path, other.path())?;
        for id in [1, 2, 4, 5] {
            assert!(other_store.memory_support(id)?.is_empty());
        }
        assert_eq!(
            db.connection()
                .query_row("SELECT count(*) FROM legacy_observation_map", [], |r| r
                    .get::<_, i64>(0))?,
            3
        );
    }
    let mut db = MemoryStore::open(&path, &project)?;
    db.propose_source(1, "local", 4)?;
    db.review(1, Review::Reject, "local", 4)?;
    assert_eq!(db.explain(5, 4)?.memory.state, State::Stale);
    Ok(())
}

#[cfg(feature = "code")]
#[test]
fn non_git_preview_and_delivery_share_selection_but_not_receipts() -> Result<()> {
    use memora::runtime::{ContextInput, TaskEvidenceOptions, TaskRequest};
    let tmp = tempfile::tempdir()?;
    let mut db = MemoraService::open(":memory:", tmp.path())?;
    let id = db.propose(
        "owner",
        Proposal {
            kind: Kind::Decision,
            content: "Use sandbox for refunds".into(),
            topic: None,
            valid_until: None,
            replaces: None,
        },
        1,
    )?;
    let request = || TaskRequest {
        query: "refunds",
        intent: "should",
        workspace: "default",
        budget: 4096,
        semantic: false,
        sessions: false,
    };
    let options = || TaskEvidenceOptions {
        sources: &[ContextInput::ApprovedMemory],
        expected_head: None,
        review_base: None,
    };
    let preview = |db: &MemoraService| -> Result<_> {
        Ok(serde_json::to_value(db.preview_task(
            request(),
            options(),
            3,
            None,
        )?)?)
    };
    assert_eq!(preview(&db)?["evidence"], serde_json::json!([]));
    db.review(id, Review::Approve, "owner", 2)?;
    let before = preview(&db)?;
    assert!(before["head"].is_null());
    assert_eq!(before["evidence"][0]["kind"], "approved_memory");
    assert!(db.vitality(id)?.is_empty());
    let actual = db.task_evidence(request(), options(), &mut Default::default(), 3, None)?;
    assert_eq!(serde_json::to_value(actual)?, before);
    assert_eq!(db.vitality(id)?.len(), 1);
    assert!(
        db.preview_task(
            request(),
            TaskEvidenceOptions {
                expected_head: Some("missing"),
                ..options()
            },
            4,
            None
        )
        .is_err()
    );
    assert!(
        db.preview_task(
            request(),
            TaskEvidenceOptions {
                sources: &[ContextInput::Code],
                ..options()
            },
            4,
            None
        )
        .is_err()
    );
    db.review(id, Review::Revoke, "owner", 4)?;
    assert_eq!(preview(&db)?["evidence"], serde_json::json!([]));
    fs::write(tmp.path().join(".git"), "broken")?;
    assert!(preview(&db).is_err());
    Ok(())
}
