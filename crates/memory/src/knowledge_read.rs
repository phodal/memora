//! Read-only memory queries for downstream crates.
//!
//! Knowledge extraction and query-time revalidation consume this API instead of
//! issuing SQL against `memory` or `supported_memory`.
use crate::domain::{Kind, State};
use crate::store::decode;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

/// Snapshot of one memory row as knowledge extraction needs it.
///
/// `state` is the stored review state, not the computed stale/expired status.
/// Support counts follow `supported_memory` when that view exists.
#[derive(Clone, Debug, Serialize)]
pub struct KnowledgeMemory {
    pub id: i64,
    pub kind: Kind,
    pub content: String,
    pub state: State,
    pub observed_at: i64,
    pub valid_from: Option<i64>,
    pub valid_until: Option<i64>,
    pub sources: i64,
    pub missing_support: bool,
}

impl KnowledgeMemory {
    pub fn expired(&self, now: i64) -> bool {
        self.valid_until.is_some_and(|until| until <= now)
    }

    pub fn stale(&self) -> bool {
        self.sources == 0 || self.missing_support
    }

    /// Same gate knowledge uses when extracting an approved node.
    pub fn approved_for_knowledge(&self, now: i64) -> bool {
        self.state == State::Active
            && self.observed_at <= now
            && self.valid_from.is_none_or(|from| from <= now)
            && !self.expired(now)
            && !self.stale()
    }

    /// Query-time validity for a previously extracted memory node.
    pub fn currently_valid(&self, now: i64) -> bool {
        self.approved_for_knowledge(now)
    }

    pub fn effective_state(&self, now: i64) -> &'static str {
        if self.expired(now) {
            "expired"
        } else if self.stale() && matches!(self.state, State::Active | State::Pending) {
            "stale"
        } else if matches!(self.state, State::Active | State::Pending | State::Source)
            && self.valid_from.is_some_and(|from| from > now)
        {
            "future"
        } else {
            match self.state {
                State::Source => "source",
                State::Pending => "pending",
                State::Active => "active",
                State::Superseded => "superseded",
                State::Rejected => "rejected",
                State::Revoked => "revoked",
                State::Stale => "stale",
                State::Expired => "expired",
                State::Future => "future",
            }
        }
    }
}

const EXTRACTABLE_KINDS: &str = "('decision','constraint','procedural','closed_negative')";

pub fn schema_ready(db: &Connection) -> Result<bool> {
    table_exists(db, "memory")
}

/// Decision, constraint, procedural and closed-negative memories for one project.
/// Returns an empty list when the memory schema is absent.
pub fn list_extractable(db: &Connection, project: &str) -> Result<Vec<KnowledgeMemory>> {
    if !schema_ready(db)? {
        return Ok(Vec::new());
    }
    let view = if view_exists(db, "supported_memory_v2")? {
        "supported_memory_v2"
    } else {
        "supported_memory"
    };
    let sql = if view_exists(db, view)? {
        format!(
            "SELECT m.id, m.kind, m.content, m.state, m.valid_until, m.sources, m.missing_support,
                    m.observed_at, m.valid_from
             FROM {view} m
             WHERE m.project=? AND m.kind IN {EXTRACTABLE_KINDS}
             ORDER BY m.id"
        )
    } else {
        format!(
            "SELECT m.id, m.kind, m.content, m.state, m.valid_until, 1, 0, m.observed_at, m.valid_from
             FROM memory m
             WHERE m.project=? AND m.kind IN {EXTRACTABLE_KINDS}
             ORDER BY m.id"
        )
    };
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt.query_map([project], read_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Load one memory by project and id, including kinds knowledge does not extract.
pub fn get(db: &Connection, project: &str, id: i64) -> Result<Option<KnowledgeMemory>> {
    if !schema_ready(db)? {
        return Ok(None);
    }
    let view = if view_exists(db, "supported_memory_v2")? {
        "supported_memory_v2"
    } else {
        "supported_memory"
    };
    let sql = if view_exists(db, view)? {
        format!(
            "SELECT state, valid_until, sources, missing_support, kind, content, observed_at, valid_from
         FROM {view} WHERE project=? AND id=?"
        )
    } else {
        "SELECT state, valid_until, 1, 0, kind, content, observed_at, valid_from
         FROM memory WHERE project=? AND id=?"
            .to_string()
    };
    let row = db.query_row(&sql, params![project, id], |r| {
        Ok(KnowledgeMemory {
            id,
            kind: decode(r, 4)?,
            content: r.get(5)?,
            state: decode(r, 0)?,
            observed_at: r.get(6)?,
            valid_from: r.get(7)?,
            valid_until: r.get(1)?,
            sources: r.get(2)?,
            missing_support: r.get::<_, i64>(3)? != 0,
        })
    });
    match row {
        Ok(memory) => Ok(Some(memory)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

pub fn currently_valid(db: &Connection, project: &str, id: i64, now: i64) -> Result<bool> {
    Ok(get(db, project, id)?.is_some_and(|memory| memory.currently_valid(now)))
}

fn read_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<KnowledgeMemory> {
    Ok(KnowledgeMemory {
        id: r.get(0)?,
        kind: decode(r, 1)?,
        content: r.get(2)?,
        state: decode(r, 3)?,
        observed_at: r.get(7)?,
        valid_from: r.get(8)?,
        valid_until: r.get(4)?,
        sources: r.get(5)?,
        missing_support: r.get::<_, i64>(6)? != 0,
    })
}

fn table_exists(db: &Connection, name: &str) -> Result<bool> {
    Ok(db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?",
            [name],
            |_| Ok(true),
        )
        .optional()?
        .unwrap_or(false))
}

fn view_exists(db: &Connection, name: &str) -> Result<bool> {
    Ok(db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='view' AND name=?",
            [name],
            |_| Ok(true),
        )
        .optional()?
        .unwrap_or(false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MemoryStore, Proposal, Review};

    fn propose(
        store: &mut MemoryStore,
        kind: Kind,
        content: &str,
        valid_until: Option<i64>,
        now: i64,
    ) -> i64 {
        store
            .propose(
                "local",
                Proposal {
                    kind,
                    content: content.into(),
                    topic: None,
                    valid_until,
                    replaces: None,
                },
                now,
            )
            .unwrap()
    }

    #[test]
    fn extractable_list_keeps_review_gates_and_kind_filter() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = MemoryStore::open(":memory:", dir.path())?;
        let pending = propose(
            &mut store,
            Kind::Decision,
            "Pending retry identity stays unapproved",
            None,
            1,
        );
        let approved = propose(
            &mut store,
            Kind::Decision,
            "Approved retry identity is extractable",
            None,
            1,
        );
        store.review(approved, Review::Approve, "local", 2)?;
        let rejected = propose(
            &mut store,
            Kind::Constraint,
            "Rejected retry constraint stays out of approval",
            None,
            1,
        );
        store.review(rejected, Review::Reject, "local", 2)?;
        let episodic = propose(
            &mut store,
            Kind::Episodic,
            "Episodic notes are not knowledge extract sources",
            None,
            1,
        );
        store.review(episodic, Review::Approve, "local", 2)?;
        let expired = propose(
            &mut store,
            Kind::Decision,
            "Expired retry window is not currently valid",
            Some(10),
            1,
        );
        store.review(expired, Review::Approve, "local", 2)?;

        let listed = list_extractable(store.connection(), store.project())?;
        let ids: Vec<_> = listed.iter().map(|row| row.id).collect();
        assert_eq!(ids, vec![pending, approved, rejected, expired]);
        assert!(listed.iter().all(|row| row.id != episodic));

        let pending_row = listed.iter().find(|row| row.id == pending).unwrap();
        assert_eq!(pending_row.state, State::Pending);
        assert!(!pending_row.approved_for_knowledge(3));

        let approved_row = listed.iter().find(|row| row.id == approved).unwrap();
        assert!(approved_row.approved_for_knowledge(3));
        assert!(!approved_row.approved_for_knowledge(1));
        assert!(!approved_row.approved_for_knowledge(0));
        assert!(currently_valid(
            store.connection(),
            store.project(),
            approved,
            3
        )?);

        let rejected_row = listed.iter().find(|row| row.id == rejected).unwrap();
        assert_eq!(rejected_row.state, State::Rejected);
        assert!(!rejected_row.currently_valid(3));

        assert!(currently_valid(
            store.connection(),
            store.project(),
            expired,
            9
        )?);
        assert!(!currently_valid(
            store.connection(),
            store.project(),
            expired,
            10
        )?);
        assert_eq!(approved_row.effective_state(1), "future");
        assert_eq!(approved_row.effective_state(3), "active");
        Ok(())
    }

    #[test]
    fn missing_schema_returns_empty_reads() -> Result<()> {
        let db = rusqlite::Connection::open_in_memory()?;
        assert!(!schema_ready(&db)?);
        assert!(list_extractable(&db, "/tmp/project")?.is_empty());
        assert!(get(&db, "/tmp/project", 1)?.is_none());
        assert!(!currently_valid(&db, "/tmp/project", 1, 1)?);
        Ok(())
    }
}
