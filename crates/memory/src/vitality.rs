//! Recording-only receipts for approved memories that were served to a caller.
//! Raw task text is never persisted.
use anyhow::{Result, ensure};
use rusqlite::{Connection, params};
use serde::Serialize;

/// Repeated hook/recall delivery of the same task is counted once per minute.
/// This bounds write amplification while preserving useful serving recency.
const DEDUPE_WINDOW_SECS: i64 = 60;

#[derive(Clone, Debug, Serialize)]
pub struct VitalityReceipt {
    pub id: i64,
    pub memory_id: i64,
    pub surface: String,
    pub head_commit: Option<String>,
    pub task_sha256: String,
    pub served_at: i64,
}

pub fn task_sha256(task: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(task.as_bytes()))
}

pub fn record(
    db: &Connection,
    memory_id: i64,
    surface: &str,
    head_commit: Option<&str>,
    task: &str,
    now: i64,
) -> Result<()> {
    ensure!(!surface.trim().is_empty(), "surface is required");
    let digest = task_sha256(task);
    let since = now.saturating_sub(DEDUPE_WINDOW_SECS);
    let duplicate: bool = db.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM memory_vitality
            WHERE memory_id=?1 AND surface=?2 AND head_commit IS ?3
              AND task_sha256=?4 AND served_at>=?5
         )",
        params![memory_id, surface, head_commit, digest, since],
        |row| row.get(0),
    )?;
    if duplicate {
        return Ok(());
    }
    db.execute(
        "INSERT INTO memory_vitality(memory_id,surface,head_commit,task_sha256,served_at)
         VALUES(?1,?2,?3,?4,?5)",
        params![memory_id, surface, head_commit, digest, now],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Kind, MemoryStore, Proposal};

    #[test]
    fn repeated_serves_are_deduplicated_inside_the_window() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = MemoryStore::open(":memory:", dir.path())?;
        let id = store.propose(
            "test",
            Proposal {
                kind: Kind::Semantic,
                content: "repeatable receipt".into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            1,
        )?;
        store.record_vitality(id, "hook.pre-edit", Some("abc"), "same task", 100)?;
        store.record_vitality(id, "hook.pre-edit", Some("abc"), "same task", 130)?;
        assert_eq!(store.vitality(id)?.len(), 1);
        store.record_vitality(id, "hook.pre-edit", Some("abc"), "same task", 161)?;
        assert_eq!(store.vitality(id)?.len(), 2);
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct VitalityStats {
    pub serve_count: i64,
    pub last_served_at: Option<i64>,
    pub first_served_at: Option<i64>,
}

pub fn stats(db: &Connection, memory_id: i64) -> Result<VitalityStats> {
    db.query_row(
        "SELECT count(*), max(served_at), min(served_at)
         FROM memory_vitality WHERE memory_id=?",
        [memory_id],
        |r| {
            Ok(VitalityStats {
                serve_count: r.get(0)?,
                last_served_at: r.get(1)?,
                first_served_at: r.get(2)?,
            })
        },
    )
    .map_err(Into::into)
}

pub fn list(db: &Connection, memory_id: i64) -> Result<Vec<VitalityReceipt>> {
    let mut stmt = db.prepare(
        "SELECT id,memory_id,surface,head_commit,task_sha256,served_at
         FROM memory_vitality WHERE memory_id=? ORDER BY id",
    )?;
    let rows = stmt.query_map([memory_id], |r| {
        Ok(VitalityReceipt {
            id: r.get(0)?,
            memory_id: r.get(1)?,
            surface: r.get(2)?,
            head_commit: r.get(3)?,
            task_sha256: r.get(4)?,
            served_at: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

#[cfg(test)]
pub fn contains_raw_task(db: &Connection, task: &str) -> Result<bool> {
    if task.trim().is_empty() {
        return Ok(false);
    }
    let tables = [
        "SELECT task_sha256 FROM memory_vitality",
        "SELECT surface FROM memory_vitality",
        "SELECT COALESCE(head_commit,'') FROM memory_vitality",
    ];
    for sql in tables {
        let mut stmt = db.prepare(sql)?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for row in rows {
            if row?.contains(task) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}
