//! Deterministic lifecycle health for confirmed memories.
//!
//! Health combines usage receipts, stored drift, and conflict signals. Snapshots
//! and review-queue rows are inspectable. Confirmed records are never deleted.
use crate::vitality::{self, VitalityStats};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

pub const DAY: i64 = 86_400;
pub const AGING_AFTER: i64 = 14 * DAY;
pub const STALE_AFTER: i64 = 45 * DAY;
pub const CRITICAL_AFTER: i64 = 90 * DAY;

#[derive(Clone, Debug, Serialize)]
pub struct LifecycleSnapshot {
    pub memory_id: i64,
    pub health: String,
    pub vitality: String,
    pub drift: String,
    pub conflict: bool,
    pub serve_count: i64,
    pub last_served_at: Option<i64>,
    pub demotion: i32,
    pub reasons: Vec<String>,
    pub evidence: serde_json::Value,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct LifecycleReview {
    pub id: i64,
    pub memory_id: i64,
    pub fingerprint: String,
    pub reason: String,
    pub evidence: String,
    pub state: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug)]
pub struct HealthInput {
    pub memory_id: i64,
    pub confirmed_at: i64,
    pub drift: String,
    pub conflict: bool,
    pub conflict_ids: Vec<i64>,
    pub loci: Vec<String>,
}

pub fn table_ready(db: &Connection) -> bool {
    db.prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='memory_lifecycle'")
        .and_then(|mut stmt| stmt.exists([]))
        .unwrap_or(false)
}

pub fn vitality_band(now: i64, confirmed_at: i64, stats: &VitalityStats) -> &'static str {
    let anchor = stats.last_served_at.unwrap_or(confirmed_at);
    let age = now.saturating_sub(anchor).max(0);
    if stats.serve_count == 0 && age >= CRITICAL_AFTER {
        "critical"
    } else if age >= STALE_AFTER {
        "stale"
    } else if age >= AGING_AFTER {
        "aging"
    } else {
        "fresh"
    }
}

pub fn drift_severity(kind: &str) -> &'static str {
    match kind {
        "file_missing" | "symbol_deleted" => "missing",
        "current" | "unchecked" | "unverifiable" | "" => "current",
        _ => "drifted",
    }
}

pub fn combine_health(vitality: &str, drift: &str, conflict: bool) -> String {
    if drift_severity(drift) == "missing" || vitality == "critical" {
        "critical".into()
    } else if drift_severity(drift) == "drifted" {
        "drifted".into()
    } else if conflict {
        "conflicted".into()
    } else if vitality == "stale" {
        "stale".into()
    } else if vitality == "aging" {
        "aging".into()
    } else {
        "fresh".into()
    }
}

pub fn demotion_for(health: &str, vitality: &str, drift: &str, conflict: bool) -> i32 {
    let mut demotion = match vitality {
        "aging" => 400,
        "stale" => 1200,
        "critical" => 2000,
        _ => 0,
    };
    demotion += match drift_severity(drift) {
        "missing" => 2400,
        "drifted" => 1600,
        _ => 0,
    };
    if conflict {
        demotion += 800;
    }
    if health == "fresh" { 0 } else { demotion }
}

pub fn needs_review(health: &str) -> bool {
    matches!(health, "stale" | "drifted" | "conflicted" | "critical")
}

pub fn evaluate(db: &Connection, input: &HealthInput, now: i64) -> Result<LifecycleSnapshot> {
    let stats = vitality::stats(db, input.memory_id).unwrap_or_default();
    let vitality = vitality_band(now, input.confirmed_at, &stats);
    let health = combine_health(vitality, &input.drift, input.conflict);
    let mut reasons = Vec::new();
    if vitality != "fresh" {
        reasons.push(format!(
            "vitality {vitality}: serves={} last_served_at={:?} confirmed_at={}",
            stats.serve_count, stats.last_served_at, input.confirmed_at
        ));
    }
    if drift_severity(&input.drift) != "current" {
        reasons.push(format!("locus drift {}", input.drift));
    }
    if input.conflict {
        reasons.push(format!("conflict with {:?}", input.conflict_ids));
    }
    let evidence = serde_json::json!({
        "serve_count": stats.serve_count,
        "last_served_at": stats.last_served_at,
        "first_served_at": stats.first_served_at,
        "confirmed_at": input.confirmed_at,
        "drift": input.drift,
        "conflict_ids": input.conflict_ids,
        "loci": input.loci,
    });
    Ok(LifecycleSnapshot {
        memory_id: input.memory_id,
        health: health.clone(),
        vitality: vitality.into(),
        drift: input.drift.clone(),
        conflict: input.conflict,
        serve_count: stats.serve_count,
        last_served_at: stats.last_served_at,
        demotion: demotion_for(&health, vitality, &input.drift, input.conflict),
        reasons,
        evidence,
        updated_at: now,
    })
}

pub fn store_snapshot(db: &Connection, snapshot: &LifecycleSnapshot) -> Result<()> {
    if !table_ready(db) {
        return Ok(());
    }
    db.execute(
        "INSERT INTO memory_lifecycle(
            memory_id,health,vitality,drift,conflict,serve_count,last_served_at,
            demotion,reasons,evidence,updated_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
         ON CONFLICT(memory_id) DO UPDATE SET
            health=excluded.health,
            vitality=excluded.vitality,
            drift=excluded.drift,
            conflict=excluded.conflict,
            serve_count=excluded.serve_count,
            last_served_at=excluded.last_served_at,
            demotion=excluded.demotion,
            reasons=excluded.reasons,
            evidence=excluded.evidence,
            updated_at=excluded.updated_at",
        params![
            snapshot.memory_id,
            snapshot.health,
            snapshot.vitality,
            snapshot.drift,
            i64::from(snapshot.conflict),
            snapshot.serve_count,
            snapshot.last_served_at,
            snapshot.demotion,
            serde_json::to_string(&snapshot.reasons)?,
            snapshot.evidence.to_string(),
            snapshot.updated_at
        ],
    )?;
    Ok(())
}

pub fn load_snapshot(db: &Connection, memory_id: i64) -> Result<Option<LifecycleSnapshot>> {
    load_snapshot_for(db, None, memory_id)
}

pub fn load_snapshot_for(
    db: &Connection,
    project: Option<&str>,
    memory_id: i64,
) -> Result<Option<LifecycleSnapshot>> {
    if !table_ready(db) {
        return Ok(None);
    }
    if let Some(project) = project {
        let owned: bool = db
            .prepare("SELECT 1 FROM memory WHERE id=? AND project=?")?
            .exists(params![memory_id, project])?;
        if !owned {
            return Ok(None);
        }
    }
    db.query_row(
        "SELECT memory_id,health,vitality,drift,conflict,serve_count,last_served_at,
                demotion,reasons,evidence,updated_at
         FROM memory_lifecycle WHERE memory_id=?",
        [memory_id],
        |r| {
            let reasons: String = r.get(8)?;
            let evidence: String = r.get(9)?;
            Ok(LifecycleSnapshot {
                memory_id: r.get(0)?,
                health: r.get(1)?,
                vitality: r.get(2)?,
                drift: r.get(3)?,
                conflict: r.get::<_, i64>(4)? != 0,
                serve_count: r.get(5)?,
                last_served_at: r.get(6)?,
                demotion: r.get(7)?,
                reasons: serde_json::from_str(&reasons).unwrap_or_default(),
                evidence: serde_json::from_str(&evidence).unwrap_or(serde_json::json!({})),
                updated_at: r.get(10)?,
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

pub fn ranking_demotion(
    db: &Connection,
    memory_id: i64,
    confirmed_at: i64,
    now: i64,
) -> Result<i32> {
    if let Some(snapshot) = load_snapshot(db, memory_id)? {
        return Ok(snapshot.demotion);
    }
    let stats = vitality::stats(db, memory_id).unwrap_or_default();
    let vitality = vitality_band(now, confirmed_at, &stats);
    let drift = default_drift(db, memory_id)?;
    let health = combine_health(vitality, &drift, false);
    Ok(demotion_for(&health, vitality, &drift, false))
}

pub fn ranking_signals(
    db: &Connection,
    memory_id: i64,
    confirmed_at: i64,
    now: i64,
) -> Result<(i32, String, String, String, Vec<String>)> {
    if let Some(snapshot) = load_snapshot(db, memory_id)? {
        return Ok((
            snapshot.demotion,
            snapshot.health,
            snapshot.vitality,
            snapshot.drift,
            snapshot.reasons,
        ));
    }
    let stats = vitality::stats(db, memory_id).unwrap_or_default();
    let vitality = vitality_band(now, confirmed_at, &stats);
    let drift = default_drift(db, memory_id)?;
    let health = combine_health(vitality, &drift, false);
    let mut reasons = Vec::new();
    if vitality != "fresh" {
        reasons.push(format!(
            "vitality {vitality}: serves={} last_served_at={:?} confirmed_at={confirmed_at}",
            stats.serve_count, stats.last_served_at
        ));
    }
    Ok((
        demotion_for(&health, vitality, &drift, false),
        health,
        vitality.into(),
        drift,
        reasons,
    ))
}

fn default_drift(_db: &Connection, _memory_id: i64) -> Result<String> {
    Ok("unchecked".into())
}

/// Lifecycle explanation for a confirmed memory, including demotion reasons.
pub fn explain(
    db: &Connection,
    memory_id: i64,
    confirmed_at: i64,
    now: i64,
) -> Result<Option<LifecycleSnapshot>> {
    if let Some(snapshot) = load_snapshot(db, memory_id)? {
        if snapshot.updated_at >= now {
            return Ok(Some(snapshot));
        }
        return Ok(Some(recompute_aged_snapshot(
            db,
            snapshot,
            confirmed_at,
            now,
        )?));
    }
    if !table_ready(db) {
        return Ok(None);
    }
    let (demotion, health, vitality, drift, reasons) =
        ranking_signals(db, memory_id, confirmed_at, now)?;
    if demotion == 0 && health == "fresh" {
        return Ok(None);
    }
    let stats = vitality::stats(db, memory_id).unwrap_or_default();
    Ok(Some(LifecycleSnapshot {
        memory_id,
        health,
        vitality,
        drift,
        conflict: false,
        serve_count: stats.serve_count,
        last_served_at: stats.last_served_at,
        demotion,
        reasons,
        evidence: serde_json::json!({ "confirmed_at": confirmed_at }),
        updated_at: now,
    }))
}

fn recompute_aged_snapshot(
    db: &Connection,
    snapshot: LifecycleSnapshot,
    confirmed_at: i64,
    now: i64,
) -> Result<LifecycleSnapshot> {
    let stats = vitality::stats(db, snapshot.memory_id).unwrap_or_default();
    let vitality = vitality_band(now, confirmed_at, &stats);
    let health = combine_health(vitality, &snapshot.drift, snapshot.conflict);
    let conflict_ids = snapshot
        .evidence
        .get("conflict_ids")
        .and_then(|value| serde_json::from_value::<Vec<i64>>(value.clone()).ok())
        .unwrap_or_default();
    let mut reasons = Vec::new();
    if vitality != "fresh" {
        reasons.push(format!(
            "vitality {vitality}: serves={} last_served_at={:?} confirmed_at={confirmed_at}",
            stats.serve_count, stats.last_served_at
        ));
    }
    if drift_severity(&snapshot.drift) != "current" {
        reasons.push(format!("locus drift {}", snapshot.drift));
    }
    if snapshot.conflict {
        reasons.push(format!("conflict with {conflict_ids:?}"));
    }
    Ok(LifecycleSnapshot {
        memory_id: snapshot.memory_id,
        health: health.clone(),
        vitality: vitality.into(),
        drift: snapshot.drift.clone(),
        conflict: snapshot.conflict,
        serve_count: stats.serve_count,
        last_served_at: stats.last_served_at,
        demotion: demotion_for(&health, vitality, &snapshot.drift, snapshot.conflict),
        reasons,
        evidence: snapshot.evidence,
        updated_at: now,
    })
}

pub fn fingerprint(snapshot: &LifecycleSnapshot) -> String {
    let digest = blake3::hash(
        format!(
            "{}:{}:{}:{}",
            snapshot.health,
            snapshot.vitality,
            snapshot.drift,
            snapshot.reasons.join("|")
        )
        .as_bytes(),
    )
    .to_hex();
    format!("lifecycle:{}:{digest}", snapshot.memory_id)
}

pub fn queue_review(
    db: &Connection,
    snapshot: &LifecycleSnapshot,
    actor: &str,
    now: i64,
) -> Result<bool> {
    if !table_ready(db) || !needs_review(&snapshot.health) {
        return Ok(false);
    }
    let fingerprint = fingerprint(snapshot);
    let pending: Option<(i64, String, String, String)> = db
        .query_row(
            "SELECT id,fingerprint,reason,evidence FROM memory_lifecycle_review
             WHERE memory_id=? AND state='pending' ORDER BY id LIMIT 1",
            [snapshot.memory_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    if let Some((id, current_fingerprint, reason, evidence)) = pending {
        let next_reason = snapshot.reasons.join("; ");
        let next_evidence = snapshot.evidence.to_string();
        if current_fingerprint == fingerprint && reason == next_reason && evidence == next_evidence
        {
            db.execute(
                "UPDATE memory_lifecycle_review SET state='cleared', updated_at=?2
                 WHERE memory_id=?1 AND state='pending' AND id!=?3",
                params![snapshot.memory_id, now, id],
            )?;
            return Ok(false);
        }
        let fingerprint_taken: bool = db
            .prepare(
                "SELECT 1 FROM memory_lifecycle_review
                 WHERE memory_id=? AND fingerprint=? AND id!=?",
            )?
            .exists(params![snapshot.memory_id, fingerprint, id])?;
        if fingerprint_taken {
            db.execute(
                "UPDATE memory_lifecycle_review
                 SET reason=?2, evidence=?3, updated_at=?4
                 WHERE id=?1",
                params![id, next_reason, next_evidence, now],
            )?;
        } else {
            db.execute(
                "UPDATE memory_lifecycle_review
                 SET fingerprint=?2, reason=?3, evidence=?4, updated_at=?5
                 WHERE id=?1",
                params![id, fingerprint, next_reason, next_evidence, now],
            )?;
        }
        db.execute(
            "UPDATE memory_lifecycle_review SET state='cleared', updated_at=?2
             WHERE memory_id=?1 AND state='pending' AND id!=?3",
            params![snapshot.memory_id, now, id],
        )?;
        db.execute(
            "INSERT INTO audit(memory_id,at,actor,action) VALUES(?1,?2,?3,?4)",
            params![
                snapshot.memory_id,
                now,
                actor,
                format!("lifecycle:updated:{}", snapshot.health)
            ],
        )?;
        return Ok(false);
    }
    let existing: Option<String> = db
        .query_row(
            "SELECT state FROM memory_lifecycle_review
             WHERE memory_id=? AND fingerprint=?",
            params![snapshot.memory_id, fingerprint],
            |r| r.get(0),
        )
        .optional()?;
    match existing.as_deref() {
        Some(_) => {
            db.execute(
                "UPDATE memory_lifecycle_review
                 SET state='pending', reason=?3, evidence=?4, updated_at=?5
                 WHERE memory_id=?1 AND fingerprint=?2",
                params![
                    snapshot.memory_id,
                    fingerprint,
                    snapshot.reasons.join("; "),
                    snapshot.evidence.to_string(),
                    now
                ],
            )?;
        }
        None => {
            db.execute(
                "INSERT INTO memory_lifecycle_review(
                    memory_id,fingerprint,reason,evidence,state,created_at,updated_at)
                 VALUES(?1,?2,?3,?4,'pending',?5,?5)",
                params![
                    snapshot.memory_id,
                    fingerprint,
                    snapshot.reasons.join("; "),
                    snapshot.evidence.to_string(),
                    now
                ],
            )?;
        }
    }
    db.execute(
        "INSERT INTO audit(memory_id,at,actor,action) VALUES(?1,?2,?3,?4)",
        params![
            snapshot.memory_id,
            now,
            actor,
            format!("lifecycle:queued:{}", snapshot.health)
        ],
    )?;
    Ok(true)
}

pub fn clear_resolved(
    db: &Connection,
    snapshot: &LifecycleSnapshot,
    actor: &str,
    now: i64,
) -> Result<usize> {
    if !table_ready(db) || needs_review(&snapshot.health) {
        return Ok(0);
    }
    let pending: i64 = db.query_row(
        "SELECT count(*) FROM memory_lifecycle_review
         WHERE memory_id=? AND state='pending'",
        [snapshot.memory_id],
        |r| r.get(0),
    )?;
    if pending == 0 {
        return Ok(0);
    }
    db.execute(
        "UPDATE memory_lifecycle_review
         SET state='cleared', updated_at=?2
         WHERE memory_id=?1 AND state='pending'",
        params![snapshot.memory_id, now],
    )?;
    db.execute(
        "INSERT INTO audit(memory_id,at,actor,action) VALUES(?1,?2,?3,?4)",
        params![
            snapshot.memory_id,
            now,
            actor,
            format!("lifecycle:cleared:{}", snapshot.health)
        ],
    )?;
    Ok(pending as usize)
}

pub fn list_reviews(
    db: &Connection,
    project: &str,
    pending_only: bool,
) -> Result<Vec<LifecycleReview>> {
    if !table_ready(db) {
        return Ok(Vec::new());
    }
    let sql = if pending_only {
        "SELECT r.id,r.memory_id,r.fingerprint,r.reason,r.evidence,r.state,r.created_at,r.updated_at
         FROM memory_lifecycle_review r
         JOIN memory m ON m.id=r.memory_id
         WHERE m.project=? AND r.state='pending' ORDER BY r.id"
    } else {
        "SELECT r.id,r.memory_id,r.fingerprint,r.reason,r.evidence,r.state,r.created_at,r.updated_at
         FROM memory_lifecycle_review r
         JOIN memory m ON m.id=r.memory_id
         WHERE m.project=? ORDER BY r.id"
    };
    let mut stmt = db.prepare(sql)?;
    let rows = stmt.query_map([project], |r| {
        Ok(LifecycleReview {
            id: r.get(0)?,
            memory_id: r.get(1)?,
            fingerprint: r.get(2)?,
            reason: r.get(3)?,
            evidence: r.get(4)?,
            state: r.get(5)?,
            created_at: r.get(6)?,
            updated_at: r.get(7)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn list_snapshots(db: &Connection, project: &str) -> Result<Vec<LifecycleSnapshot>> {
    if !table_ready(db) {
        return Ok(Vec::new());
    }
    let mut stmt = db.prepare(
        "SELECT l.memory_id FROM memory_lifecycle l
         JOIN memory m ON m.id=l.memory_id
         WHERE m.project=? ORDER BY l.memory_id",
    )?;
    let ids = stmt
        .query_map([project], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    for id in ids {
        if let Some(snapshot) = load_snapshot(db, id)? {
            out.push(snapshot);
        }
    }
    Ok(out)
}

pub fn confirmed_at(db: &Connection, memory_id: i64) -> Result<i64> {
    db.query_row(
        "SELECT coalesce(valid_from, observed_at) FROM memory WHERE id=?",
        [memory_id],
        |r| r.get(0),
    )
    .map_err(Into::into)
}

pub fn clear_after_approval(db: &Connection, memory_id: i64, actor: &str, now: i64) -> Result<()> {
    if !table_ready(db) {
        return Ok(());
    }
    let Some(snapshot) = load_snapshot(db, memory_id)? else {
        return Ok(());
    };
    if needs_review(&snapshot.health) {
        return Ok(());
    }
    let _ = clear_resolved(db, &snapshot, actor, now)?;
    Ok(())
}

pub fn distill_sources_ready(db: &Connection, memory_id: i64) -> Result<bool> {
    let distilled: bool = db
        .prepare(
            "SELECT 1 FROM evidence
             WHERE memory_id=? AND agent='distill' AND role='pattern' AND live=1
             LIMIT 1",
        )?
        .exists([memory_id])?;
    if !distilled {
        return Ok(true);
    }
    Ok(db
        .prepare(
            "SELECT 1 FROM supported_memory_v2 WHERE id=? AND sources>0 AND NOT missing_support",
        )?
        .exists([memory_id])?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Kind, MemoryStore, Proposal, Review};

    #[test]
    fn unused_confirmed_memory_becomes_stale_then_critical() {
        let stats = VitalityStats::default();
        assert_eq!(vitality_band(10, 1, &stats), "fresh");
        assert_eq!(vitality_band(1 + AGING_AFTER, 1, &stats), "aging");
        assert_eq!(vitality_band(1 + STALE_AFTER, 1, &stats), "stale");
        assert_eq!(vitality_band(1 + CRITICAL_AFTER, 1, &stats), "critical");
        let served = VitalityStats {
            serve_count: 3,
            last_served_at: Some(1 + CRITICAL_AFTER),
            first_served_at: Some(2),
        };
        assert_eq!(vitality_band(1 + CRITICAL_AFTER + 10, 1, &served), "fresh");
    }

    #[test]
    fn missing_locus_outranks_fresh_vitality() {
        assert_eq!(combine_health("fresh", "file_missing", false), "critical");
        assert_eq!(combine_health("fresh", "symbol_renamed", false), "drifted");
        assert_eq!(combine_health("stale", "current", false), "stale");
        assert!(demotion_for("drifted", "fresh", "body_changed", false) > 0);
        assert_eq!(demotion_for("fresh", "fresh", "current", false), 0);
    }

    #[test]
    fn explain_recomputes_age_when_now_passes_a_fresh_snapshot() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = MemoryStore::open(":memory:", dir.path())?;
        let id = store.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: "Keep explain from serving a stale lifecycle snapshot".into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            10,
        )?;
        store.review(id, Review::Approve, "local", 11)?;
        let snapshot = evaluate(
            store.connection(),
            &HealthInput {
                memory_id: id,
                confirmed_at: 11,
                drift: "current".into(),
                conflict: false,
                conflict_ids: Vec::new(),
                loci: Vec::new(),
            },
            12,
        )?;
        store_snapshot(store.connection(), &snapshot)?;
        assert_eq!(snapshot.health, "fresh");
        let later = 12 + STALE_AFTER;
        let explained = explain(store.connection(), id, 11, later)?.expect("aged snapshot");
        assert_eq!(explained.vitality, "stale", "{explained:?}");
        assert!(explained.demotion > 0, "{explained:?}");
        assert!(
            explained
                .reasons
                .iter()
                .any(|reason| reason.contains("vitality")),
            "{explained:?}"
        );
        Ok(())
    }

    #[test]
    fn review_queue_is_idempotent_and_clears_after_refresh() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = MemoryStore::open(":memory:", dir.path())?;
        let id = store.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: "Keep lifecycle reviews auditable".into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            1,
        )?;
        store.review(id, Review::Approve, "local", 2)?;
        let snapshot = evaluate(
            store.connection(),
            &HealthInput {
                memory_id: id,
                confirmed_at: 2,
                drift: "file_missing".into(),
                conflict: false,
                conflict_ids: Vec::new(),
                loci: vec!["gone.rs".into()],
            },
            3,
        )?;
        store_snapshot(store.connection(), &snapshot)?;
        assert!(queue_review(store.connection(), &snapshot, "local", 3)?);
        assert!(!queue_review(store.connection(), &snapshot, "local", 4)?);
        assert_eq!(
            list_reviews(store.connection(), store.project(), true)?.len(),
            1
        );
        let healthy = evaluate(
            store.connection(),
            &HealthInput {
                memory_id: id,
                confirmed_at: 2,
                drift: "current".into(),
                conflict: false,
                conflict_ids: Vec::new(),
                loci: vec!["gone.rs".into()],
            },
            5,
        )?;
        store_snapshot(store.connection(), &healthy)?;
        assert_eq!(clear_resolved(store.connection(), &healthy, "local", 5)?, 1);
        assert!(list_reviews(store.connection(), store.project(), true)?.is_empty());
        let state: String =
            store
                .connection()
                .query_row("SELECT state FROM memory WHERE id=?", [id], |r| r.get(0))?;
        assert_eq!(state, "active");
        Ok(())
    }
}
