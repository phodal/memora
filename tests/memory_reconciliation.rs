use anyhow::Result;
use memora::{Kind, MemoraService, Proposal, Review, State};

fn add(service: &mut MemoraService, text: &str, approve: bool) -> Result<i64> {
    let id = service.propose(
        "local",
        Proposal {
            kind: Kind::Constraint,
            content: text.into(),
            topic: None,
            replaces: None,
            valid_until: None,
        },
        1,
    )?;
    if approve {
        service.review(id, Review::Approve, "local", 2)?;
    }
    Ok(id)
}

#[test]
fn conflicting_rules_queue_once_and_dismissal_does_not_edit_the_rules() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = temp.path().join("mem.sqlite");
    let mut s = MemoraService::open(&db, temp.path())?;
    let a = add(
        &mut s,
        "When retrying payment, preserve the idempotency key.",
        true,
    )?;
    let b = add(
        &mut s,
        "When retrying payment, always generate a new idempotency key.",
        false,
    )?;
    let preflight = s.compare_pending(b, 2)?;
    assert_eq!(
        preflight["matches"],
        serde_json::json!([{"approved":a,"relation":"possible_conflict"}])
    );
    assert!(s.compare_pending(a, 2).is_err());
    let other = tempfile::tempdir()?;
    assert!(
        MemoraService::open(&db, other.path())?
            .compare_pending(b, 2)
            .is_err()
    );
    assert_eq!(s.lifecycle_sweep("local", 2)?.queued, 0);
    assert!(s.reconcile(2)?.is_empty());
    s.review(b, Review::Approve, "local", 3)?;
    let first = s.lifecycle_sweep("local", 4)?;
    assert_eq!(first.queued, 2);
    assert!(first.memories.iter().all(|m| m.conflict));
    let second = s.lifecycle_sweep("local", 5)?;
    assert_eq!(second.queued, 0);
    assert_eq!(second.reused, 2);
    let pairs = s.reconcile(6)?;
    assert_eq!(pairs.len(), 1);
    let pair = &pairs[0];
    assert_eq!((pair.lhs, pair.rhs), (a, b));
    assert_eq!(pair.relation, "possible_conflict");
    assert_eq!(
        s.inspect_comparison(pair.id, 7)?["records"][0]["claim"]["id"],
        a
    );
    let other = tempfile::tempdir()?;
    let outside = MemoraService::open(&db, other.path())?;
    assert!(outside.reconcile(7)?.is_empty());
    assert!(outside.inspect_comparison(pair.id, 7).is_err());
    assert!(outside.dismiss_comparison(pair.id, 7).is_err());
    s.dismiss_comparison(pair.id, 8)?;
    assert!(s.reconcile(9)?.is_empty());
    assert!(s.lifecycle_sweep("local", 10)?.reviews.is_empty());
    for key in [a, b] {
        assert_eq!(s.explain(key, 11)?.memory.state, State::Active);
    }
    s.review(b, Review::Revoke, "local", 12)?;
    s.review(b, Review::Reopen, "local", 13)?;
    s.review(b, Review::Approve, "local", 14)?;
    let new = s.reconcile(15)?;
    assert_eq!(new.len(), 1);
    assert_ne!(new[0].id, pair.id);
    s.review(a, Review::Revoke, "local", 16)?;
    assert!(s.reconcile(17)?.is_empty());
    Ok(())
}

#[test]
fn conditions_and_duplicates_are_not_unconditional_conflicts() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut s = MemoraService::open(":memory:", temp.path())?;
    add(&mut s, "支付重试时必须保留原幂等键", true)?;
    add(&mut s, "支付重试时只有原订单撤销后才创建新幂等键", true)?;
    add(&mut s, "Always validate release manifests", true)?;
    add(&mut s, "Always  validate release manifests", true)?;
    add(
        &mut s,
        "Never send private source files to a hosted index",
        true,
    )?;
    let pairs = s.reconcile(3)?;
    assert_eq!(
        pairs
            .iter()
            .map(|p| p.relation.as_str())
            .collect::<Vec<_>>(),
        ["condition_change", "duplicate"]
    );
    assert_eq!(s.lifecycle_sweep("local", 4)?.queued, 0);
    add(&mut s, "支付重试时必须生成新幂等键", true)?;
    let pairs = s.reconcile(5)?;
    assert_eq!(
        pairs
            .iter()
            .filter(|p| p.relation == "possible_conflict")
            .count(),
        1
    );
    assert_eq!(s.lifecycle_sweep("local", 6)?.queued, 2);
    Ok(())
}

#[test]
fn independent_approvals_in_one_second_reopen_a_dismissed_comparison() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = MemoraService::open(dir.path().join("db"), dir.path())?;
    add(
        &mut s,
        "Preserve the idempotency key on payment retries.",
        true,
    )?;
    let b = add(
        &mut s,
        "Generate a new idempotency key on payment retries.",
        true,
    )?;
    let pair = s.reconcile(2)?.remove(0);
    s.dismiss_comparison(pair.id, 2)?;
    for action in [Review::Revoke, Review::Reopen, Review::Approve] {
        s.review(b, action, "local", 2)?;
    }
    assert_ne!(pair.id, s.reconcile(2)?[0].id);
    Ok(())
}

#[cfg(feature = "local-model")]
#[test]
fn only_current_same_space_cached_vectors_can_suggest_review() -> Result<()> {
    use memora_model::{DIM, MODEL, Unit};
    let dir = tempfile::tempdir()?;
    let mut s = MemoraService::open(dir.path().join("db"), dir.path())?;
    let vector = Unit::new(vec![1.; DIM])?.bytes();
    for (text, backend, stale) in [
        (
            "When rerunning payments retain the deduplication token.",
            "test:1234567812345678",
            false,
        ),
        ("重复扣款应沿用原始幂等键。", "test:1234567812345678", false),
        ("Different vector space.", "test:1234567812345679", false),
        ("Obsolete document.", "test:1234567812345678", true),
    ] {
        let id = add(&mut s, text, true)?;
        let digest = blake3::hash(if stale { b"stale" } else { text.as_bytes() })
            .to_hex()
            .to_string();
        s.connection().execute(
            "INSERT INTO embedding VALUES(?,?,?,?,?)",
            rusqlite::params![id, MODEL, backend, digest, vector],
        )?;
    }
    let pairs = s.reconcile(3)?;
    assert_eq!(pairs.len(), 1);
    assert_eq!(pairs[0].relation, "related");
    assert_eq!(s.lifecycle_sweep("local", 4)?.queued, 0);
    Ok(())
}

#[test]
fn intervening_neutral_notes_cannot_hide_a_live_conflict() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut s = MemoraService::open(":memory:", temp.path())?;
    let left = add(
        &mut s,
        "Preserve the idempotency key on payment retries.",
        true,
    )?;
    for n in 0..65 {
        add(
            &mut s,
            &format!("Log payment retries and idempotency key in trace{n}."),
            true,
        )?;
    }
    let right = add(
        &mut s,
        "Generate a new idempotency key on payment retries.",
        false,
    )?;
    assert_eq!(s.compare_pending(right, 2)?["matches"][0]["approved"], left);
    s.review(right, Review::Approve, "local", 3)?;
    // Neither the ranking cutoff nor which side matched can decide the winner.
    for word in ["preserve", "generate"] {
        let one = s.recall(&memora::ContextRequest::new(word, 4096), 4)?;
        assert!(one.selected.is_empty());
        assert_eq!(one.conflicts.len(), 1);
        assert!(one.conflicts[0].contains(&format!("#{left} / #{right}")));
    }
    let query = memora::ContextRequest::new("preserve generate", 4096);
    let context = s.recall(&query, 4)?;
    assert!(
        !context.selected.contains(&left) && !context.selected.contains(&right),
        "{:?}",
        context.selected
    );
    assert_eq!(context.conflicts.len(), 1);
    let pairs = s.reconcile(5)?;
    assert_eq!(pairs.len(), 1);
    assert_eq!((pairs[0].lhs, pairs[0].rhs), (left, right));
    s.dismiss_comparison(pairs[0].id, 6)?;
    let context = s.recall(&query, 7)?;
    assert!(context.selected.contains(&left) && context.selected.contains(&right));
    assert!(context.conflicts.is_empty());
    Ok(())
}

#[test]
fn unmatched_positive_rule_still_blocks_its_negative_peer() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut s = MemoraService::open(":memory:", temp.path())?;
    let a = add(
        &mut s,
        "Publish release manifests alongside signed artifacts.",
        true,
    )?;
    let b = add(
        &mut s,
        "Never publish release manifests alongside signed artifacts.",
        true,
    )?;
    let q = memora::ContextRequest::new("never", 4096);
    let context = s.recall(&q, 3)?;
    assert!(context.selected.is_empty());
    assert_eq!(context.conflicts.len(), 1);
    s.review(a, Review::Revoke, "local", 4)?;
    assert_eq!(s.recall(&q, 5)?.selected, vec![b]);
    Ok(())
}

#[test]
fn review_notice_has_room_before_other_matching_text() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut s = MemoraService::open(":memory:", temp.path())?;
    add(
        &mut s,
        "Preserve the gateway header for payment retries.",
        true,
    )?;
    add(
        &mut s,
        "Replace the gateway header for payment retries.",
        true,
    )?;
    let neutral = add(&mut s, "Document payment retries in the handbook.", true)?;
    let q = memora::ContextRequest::new("payment retries", 64);
    let context = s.recall(&q, 4)?;
    assert!(
        context.text.contains("conflict #1 / #2"),
        "{}",
        context.text
    );
    assert!(context.bytes <= q.budget);
    assert_eq!(context.bytes, context.text.len());
    assert!(!context.selected.contains(&neutral));
    assert!(context.over_budget.contains(&neutral));
    Ok(())
}
