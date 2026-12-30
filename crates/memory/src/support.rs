//! Project-scoped provenance for imported sources, summaries and legacy records.
//! The support_evidence view resolves pinned occurrences and compatibility rows.

use crate::{Evidence, MemoryStore};
use anyhow::Result;
use rusqlite::params;
use serde::Serialize;

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct MemorySupport {
    pub memory_id: i64,
    pub document_id: i64,
    pub occurrence: i64,
    pub agent: String,
    pub path: String,
    pub position: String,
    pub role: String,
    pub event_time: Option<String>,
    pub digest: String,
    pub live: bool,
}

impl From<MemorySupport> for Evidence {
    fn from(support: MemorySupport) -> Self {
        Self {
            agent: support.agent,
            path: support.path,
            position: support.position,
            role: support.role,
            event_time: support.event_time,
            hash: support.digest,
            live: support.live,
        }
    }
}

impl MemoryStore {
    /// Return the same occurrences as `explain`, including withdrawn sources.
    /// Legacy evidence uses negative occurrence IDs to distinguish it from imports.
    pub fn memory_support(&self, memory_id: i64) -> Result<Vec<MemorySupport>> {
        let mut stmt = self.db.prepare_cached(
            "SELECT e.owner,e.memory_id,e.rowid,e.agent,e.path,e.position,
                    e.role,e.event_time,e.hash,e.live
             FROM support_evidence e
             JOIN library_memory owner ON owner.id=e.owner AND owner.project=?1
             JOIN library_memory source ON source.id=e.memory_id AND source.project=?1
             WHERE e.owner=?2 ORDER BY e.agent,e.path,e.position,e.rowid",
        )?;
        let rows = stmt.query_map(params![self.project, memory_id], |row| {
            Ok(MemorySupport {
                memory_id: row.get(0)?,
                document_id: row.get(1)?,
                occurrence: row.get(2)?,
                agent: row.get(3)?,
                path: row.get(4)?,
                position: row.get(5)?,
                role: row.get(6)?,
                event_time: row.get(7)?,
                digest: row.get(8)?,
                live: row.get(9)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}
