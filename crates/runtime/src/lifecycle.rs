//! Closed-loop lifecycle sweep over confirmed memories.
//!
//! Combines vitality receipts, code-locus drift, and conflict signals. Drifted
//! or critically stale records enter a review queue. Confirmed memories stay
//! stored. Default recall withholds stale code-bound records and still reports
//! them through inspect, explain, and lifecycle metadata.
use crate::drift::detect_locus_at;
use anyhow::Result;
use memora_memory::lifecycle::{self, HealthInput, LifecycleReview, LifecycleSnapshot};
use memora_memory::store::SCOPED;
use memora_memory::{CodeLocus, MemoryStore};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct LifecycleStatus {
    pub memories: Vec<LifecycleSnapshot>,
    pub reviews: Vec<LifecycleReview>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LifecycleSweepReport {
    pub scanned: usize,
    pub queued: usize,
    pub reused: usize,
    pub cleared: usize,
    pub reviews: Vec<LifecycleReview>,
    pub memories: Vec<LifecycleSnapshot>,
}

pub fn refresh(store: &MemoryStore, now: i64) -> Result<Vec<LifecycleSnapshot>> {
    let mut out = Vec::new();
    for input in confirmed_inputs(store, now)? {
        let snapshot = lifecycle::evaluate(store.connection(), &input, now)?;
        lifecycle::store_snapshot(store.connection(), &snapshot)?;
        out.push(snapshot);
    }
    Ok(out)
}

/// Refresh one memory for explain paths without sweeping every active record.
pub fn refresh_one(
    store: &MemoryStore,
    memory_id: i64,
    now: i64,
) -> Result<Option<LifecycleSnapshot>> {
    let row: Option<i64> = store
        .connection()
        .query_row(
            &format!("{SCOPED} SELECT coalesce(valid_from, observed_at) FROM scoped WHERE id=?3 AND status='active'"),
            params![store.project(), now, memory_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(confirmed_at) = row else {
        return Ok(None);
    };
    let loci = store.loci(memory_id)?;
    let drift = worst_drift(store, &loci)?;
    let conflict_ids = conflict_ids(store, memory_id, now)?;
    let input = HealthInput {
        memory_id,
        confirmed_at,
        drift,
        conflict: !conflict_ids.is_empty(),
        conflict_ids,
        loci: loci.iter().map(locus_label).collect(),
    };
    let snapshot = lifecycle::evaluate(store.connection(), &input, now)?;
    lifecycle::store_snapshot(store.connection(), &snapshot)?;
    Ok(Some(snapshot))
}

pub fn status(store: &MemoryStore, id: Option<i64>, now: i64) -> Result<LifecycleStatus> {
    let snapshots = refresh(store, now)?;
    for snapshot in &snapshots {
        if !lifecycle::needs_review(&snapshot.health) {
            let _ = lifecycle::clear_resolved(store.connection(), snapshot, "lifecycle", now)?;
        }
    }
    let memories = if let Some(id) = id {
        lifecycle::load_snapshot_for(store.connection(), Some(store.project()), id)?
            .into_iter()
            .collect()
    } else {
        lifecycle::list_snapshots(store.connection(), store.project())?
    };
    Ok(LifecycleStatus {
        memories,
        reviews: lifecycle::list_reviews(store.connection(), store.project(), true)?,
    })
}

pub fn sweep(store: &MemoryStore, actor: &str, now: i64) -> Result<LifecycleSweepReport> {
    crate::reconcile::scan(store, now)?;
    let snapshots = refresh(store, now)?;
    finish(store, actor, now, snapshots)
}

// A page owns the comparison pairs whose larger ID falls in this window.
// Prior claims remain readable as evidence but are never treated as deleted.
pub(crate) fn sweep_batch(
    store: &MemoryStore,
    now: i64,
    after: i64,
    limit: u32,
) -> Result<(LifecycleSweepReport, i64, usize)> {
    anyhow::ensure!(limit > 0, "empty review budget");
    let db = store.connection();
    let scope = memora_memory::repository::comparison_scope(db, store.project())?;
    let mut ids = db
        .prepare(&format!(
            "{scope} SELECT id FROM scoped WHERE status='active' AND id>?3 ORDER BY id LIMIT ?4"
        ))?
        .query_map(
            params![store.project(), now, after, i64::from(limit) + 1],
            |r| r.get::<_, i64>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let next = if ids.len() > limit as usize {
        ids.pop();
        *ids.last().unwrap()
    } else {
        0
    };
    crate::reconcile::compare_visible(
        store.connection(),
        store.project(),
        now,
        None,
        Some(&ids.iter().copied().collect()),
    )?;
    let mut snapshots = vec![];
    for &id in &ids {
        if let Some(snapshot) = refresh_one(store, id, now)? {
            snapshots.push(snapshot);
        }
    }
    Ok((
        finish(store, "maintenance", now, snapshots)?,
        next,
        ids.len(),
    ))
}
fn finish(
    store: &MemoryStore,
    actor: &str,
    now: i64,
    snapshots: Vec<LifecycleSnapshot>,
) -> Result<LifecycleSweepReport> {
    let mut queued = 0usize;
    let mut reused = 0usize;
    let mut cleared = 0usize;
    for snapshot in &snapshots {
        if lifecycle::needs_review(&snapshot.health) {
            if lifecycle::queue_review(store.connection(), snapshot, actor, now)? {
                queued += 1;
            } else {
                reused += 1;
            }
        } else {
            cleared += lifecycle::clear_resolved(store.connection(), snapshot, actor, now)?;
        }
    }
    store.record_audit(
        None,
        actor,
        &format!(
            "lifecycle:sweep scanned={} queued={} reused={} cleared={}",
            snapshots.len(),
            queued,
            reused,
            cleared
        ),
        now,
    )?;
    Ok(LifecycleSweepReport {
        scanned: snapshots.len(),
        queued,
        reused,
        cleared,
        reviews: lifecycle::list_reviews(store.connection(), store.project(), true)?,
        memories: snapshots,
    })
}

fn confirmed_inputs(store: &MemoryStore, now: i64) -> Result<Vec<HealthInput>> {
    let mut stmt = store.connection().prepare(&format!(
        "{SCOPED}
         SELECT id, coalesce(valid_from, observed_at)
         FROM scoped WHERE status='active' ORDER BY id"
    ))?;
    let rows = stmt.query_map(params![store.project(), now], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, confirmed_at) = row?;
        let loci = store.loci(id)?;
        let drift = worst_drift(store, &loci)?;
        let conflict_ids = conflict_ids(store, id, now)?;
        out.push(HealthInput {
            memory_id: id,
            confirmed_at,
            drift,
            conflict: !conflict_ids.is_empty(),
            conflict_ids,
            loci: loci.iter().map(locus_label).collect(),
        });
    }
    Ok(out)
}

fn worst_drift(store: &MemoryStore, loci: &[CodeLocus]) -> Result<String> {
    if loci.is_empty() {
        return Ok("unchecked".into());
    }
    let mut worst = "current".to_string();
    for locus in loci {
        let hint = detect_locus_at(store.connection(), store.project(), locus)?;
        worst = worse_drift(&worst, &hint.kind).to_string();
    }
    Ok(worst)
}

fn worse_drift<'a>(left: &'a str, right: &'a str) -> &'a str {
    if rank_drift(right) > rank_drift(left) {
        right
    } else {
        left
    }
}

fn rank_drift(kind: &str) -> u8 {
    match kind {
        "file_missing" | "symbol_deleted" => 3,
        "current" | "unchecked" | "" => 0,
        "unverifiable" => 1,
        _ => 2,
    }
}

fn locus_label(locus: &CodeLocus) -> String {
    if !locus.stable_id.is_empty() {
        locus.stable_id.clone()
    } else if !locus.symbol_name.is_empty() {
        format!("{}#{}", locus.path, locus.symbol_name)
    } else {
        locus.path.clone()
    }
}

fn conflict_ids(store: &MemoryStore, memory_id: i64, now: i64) -> Result<Vec<i64>> {
    let mut ids = Vec::new();
    let topic: Option<String> = store.connection().query_row(
        "SELECT topic FROM memory WHERE id=? AND project=?",
        params![memory_id, store.project()],
        |r| r.get(0),
    )?;
    if let Some(topic) = topic.filter(|value| !value.is_empty()) {
        let mut stmt = store.connection().prepare(&format!(
            "{SCOPED}
             SELECT id FROM scoped
             WHERE status='active' AND topic=?3 AND id!=?4
             ORDER BY id"
        ))?;
        for id in stmt.query_map(params![store.project(), now, topic, memory_id], |r| {
            r.get(0)
        })? {
            ids.push(id?);
        }
    }
    let mut replacements = store.connection().prepare(
        "SELECT id FROM memory
         WHERE project=? AND state='pending' AND replaces=?
         ORDER BY id",
    )?;
    for id in replacements.query_map(params![store.project(), memory_id], |r| r.get(0))? {
        ids.push(id?);
    }
    if table_exists(store, "brief_item")? {
        let peer: Option<i64> = store
            .connection()
            .query_row(
                "SELECT peer FROM brief_item WHERE id=? AND peer IS NOT NULL",
                [memory_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(peer) = peer
            && unresolved_conflict(store, peer, now)?
        {
            ids.push(peer);
        }
        let mut peers = store
            .connection()
            .prepare("SELECT id FROM brief_item WHERE peer=? ORDER BY id")?;
        for id in peers.query_map([memory_id], |r| r.get(0))? {
            let id = id?;
            if unresolved_conflict(store, id, now)? {
                ids.push(id);
            }
        }
    }
    let mut related = store.connection().prepare_cached(
        "SELECT CASE WHEN lhs=?2 THEN rhs ELSE lhs END FROM memory_comparison
         WHERE project=?1 AND state='pending' AND relation='possible_conflict'
           AND (lhs=?2 OR rhs=?2)",
    )?;
    for peer in related.query_map(params![store.project(), memory_id], |row| {
        row.get::<_, i64>(0)
    })? {
        let peer = peer?;
        let scope =
            memora_memory::repository::comparison_scope(store.connection(), store.project())?;
        if store
            .connection()
            .prepare(&format!(
                "{scope} SELECT 1 FROM scoped WHERE id=?3 AND status='active'"
            ))?
            .exists(params![store.project(), now, peer])?
        {
            ids.push(peer);
        }
    }
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

fn unresolved_conflict(store: &MemoryStore, id: i64, now: i64) -> Result<bool> {
    Ok(store
        .connection()
        .prepare(&format!(
            "{SCOPED} SELECT 1 FROM scoped WHERE id=?3 AND status IN ('pending','active')"
        ))?
        .exists(params![store.project(), now, id])?)
}

fn table_exists(store: &MemoryStore, name: &str) -> Result<bool> {
    Ok(store
        .connection()
        .prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?")?
        .exists([name])?)
}
