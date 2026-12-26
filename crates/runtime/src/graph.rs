//! Persisted cross-domain graph over code, memory, knowledge, and checkpoints.
//!
//! Domain crates keep their own tables. This module projects typed nodes and
//! edges into SQLite so CLI and MCP can walk from a symbol into decisions,
//! sessions, commits, and knowledge without joining those stores at query time.

use anyhow::Result;
use memora_memory::store::SCOPED;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::path::Path;

mod cochange;
mod projection;
#[cfg(test)]
mod tests;
mod traverse;

pub(crate) use projection::{
    ensure_projected_node, resolve_projected_symbol, upsert_projected_edge, upsert_projected_node,
};
use projection::{
    project_checkpoints, project_cochange, project_code, project_knowledge, project_loci,
};
#[cfg(test)]
use traverse::load_node;
pub use traverse::{anchored, traverse};
#[cfg(feature = "code")]
pub mod evidence;

const DEFAULT_DEPTH: usize = 2;
const MAX_DEPTH: usize = 3;
const DEFAULT_LIMIT: usize = 64;
const MAX_LIMIT: usize = 256;
const MAX_VISIT: usize = 1024;
const MAX_COCHANGE_FILES: usize = 50;

#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct GraphNode {
    pub project: String,
    pub kind: String,
    pub key: String,
    pub label: String,
    pub path: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct GraphEdge {
    pub src_project: String,
    pub src_kind: String,
    pub src_key: String,
    pub dst_project: String,
    pub dst_kind: String,
    pub dst_key: String,
    pub kind: String,
    pub provenance: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct GraphPath {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

#[derive(Clone, Debug, Default)]
pub struct TraverseRequest {
    pub kind: Option<String>,
    pub key: Option<String>,
    pub stable_id: Option<String>,
    pub path: Option<String>,
    pub name: Option<String>,
    pub depth: Option<usize>,
    pub node_kinds: Vec<String>,
    pub edge_kinds: Vec<String>,
    pub limit: Option<usize>,
    pub cross_repo: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct TraverseReport {
    pub start: GraphNode,
    pub depth: usize,
    pub cross_repo: bool,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub paths: Vec<GraphPath>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SyncReport {
    pub nodes: usize,
    pub edges: usize,
    pub synced_at: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct AnchoredMemory {
    pub memory_id: i64,
    pub kind: String,
    pub state: String,
    pub content: String,
    pub path: String,
    pub stable_id: String,
    pub symbol_name: String,
}

pub fn ensure_schema(db: &Connection) -> Result<()> {
    memora_storage::apply_sql(db, include_str!("graph_schema.sql"))?;
    let has_digest = db
        .prepare("SELECT 1 FROM pragma_table_info('graph_meta') WHERE name='source_digest'")?
        .exists([])?;
    if !has_digest {
        db.execute(
            "ALTER TABLE graph_meta ADD COLUMN source_digest TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    Ok(())
}

pub fn table_exists(db: &Connection, name: &str) -> Result<bool> {
    Ok(db
        .prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1")?
        .exists([name])?)
}

pub fn backfill(db: &Connection, project: &str, root: &Path, now: i64) -> Result<SyncReport> {
    ensure_schema(db)?;
    rebuild(db, project, root, now, false)
}

fn rebuild(
    db: &Connection,
    project: &str,
    root: &Path,
    now: i64,
    use_history_cache: bool,
) -> Result<SyncReport> {
    let tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    let cochanges = cochange::read(&tx, project, root, use_history_cache)?;
    cochanges.save(&tx, project)?;
    tx.execute("DELETE FROM graph_edge WHERE project=?", [project])?;
    tx.execute("DELETE FROM graph_node WHERE project=?", [project])?;
    project_code(&tx, project, now)?;
    project_loci(&tx, project, now)?;
    crate::distill::project_graph(&tx, project, now)?;
    project_checkpoints(&tx, project, now)?;
    project_knowledge(&tx, project, now)?;
    project_cochange(&tx, project, &cochanges.pairs, now)?;
    let nodes: i64 = tx.query_row(
        "SELECT count(*) FROM graph_node WHERE project=?",
        [project],
        |row| row.get(0),
    )?;
    let edges: i64 = tx.query_row(
        "SELECT count(*) FROM graph_edge WHERE project=?",
        [project],
        |row| row.get(0),
    )?;
    let digest = source_digest(&tx, project, &cochanges.pairs, now)?;
    tx.execute(
        "INSERT INTO graph_meta(project,synced_at,nodes,edges,source_digest) VALUES(?1,?2,?3,?4,?5)
         ON CONFLICT(project) DO UPDATE SET
           synced_at=excluded.synced_at, nodes=excluded.nodes, edges=excluded.edges,
           source_digest=excluded.source_digest",
        params![project, now, nodes, edges, digest],
    )?;
    tx.commit()?;
    crate::graph_cross::link_registered(db, now)?;
    Ok(SyncReport {
        nodes: nodes as usize,
        edges: edges as usize,
        synced_at: now,
    })
}

/// Refresh the project projection after code indexing. Peer manifests can
/// change independently of this project's nodes and edges.
#[cfg(feature = "code")]
pub(crate) fn sync_after_code_index(
    db: &Connection,
    project: &str,
    root: &Path,
    now: i64,
) -> Result<()> {
    if !sync_if_changed(db, project, root, now)? {
        crate::graph_cross::link_registered(db, now)?;
    }
    Ok(())
}

pub fn ensure_synced(db: &Connection, project: &str, root: &Path, now: i64) -> Result<()> {
    sync_if_changed(db, project, root, now).map(|_| ())
}

fn sync_if_changed(db: &Connection, project: &str, root: &Path, now: i64) -> Result<bool> {
    ensure_schema(db)?;
    let tx = db.unchecked_transaction()?;
    let stored: Option<String> = tx
        .query_row(
            "SELECT coalesce(source_digest,'') FROM graph_meta WHERE project=?",
            [project],
            |row| row.get(0),
        )
        .optional()?;
    let (unchanged, cochanges) = if let Some(stored) = stored.filter(|digest| !digest.is_empty()) {
        let cochanges = cochange::read(&tx, project, root, true)?;
        let unchanged = stored == source_digest(&tx, project, &cochanges.pairs, now)?;
        (unchanged, Some(cochanges))
    } else {
        (false, None)
    };
    tx.commit()?;
    if let Some(cochanges) = cochanges {
        // The cache entry includes the inputs from the read snapshot, so a
        // concurrent writer cannot make the cached pairs valid for other paths.
        cochanges.save(db, project)?;
    }
    if !unchanged {
        rebuild(db, project, root, now, true)?;
    }
    Ok(!unchanged)
}

fn json_text(value: String) -> String {
    value.trim_matches('"').to_string()
}

pub(crate) fn memory_is_active(db: &Connection, project: &str, id: i64, now: i64) -> Result<bool> {
    memory_active(db, project, id, now)
}

fn memory_active(db: &Connection, project: &str, id: i64, now: i64) -> Result<bool> {
    if !table_exists(db, "memory")? {
        return Ok(false);
    }
    Ok(db
        .prepare(&format!(
            "{SCOPED} SELECT 1 FROM scoped WHERE id=?3 AND status='active'"
        ))?
        .exists(params![project, now, id])?)
}

fn source_digest(
    db: &Connection,
    project: &str,
    cochanges: &[(String, String)],
    now: i64,
) -> Result<String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"graph projection v2");
    // Only hash fields the projection reads. Body edits that preserve the
    // file paths and symbol identities leave the unified graph unchanged.
    for (table, sql) in [
        (
            "code_file",
            "SELECT path FROM code_file WHERE project=? ORDER BY path",
        ),
        (
            "code_symbol",
            "SELECT s.stable_id,s.name,s.qualified,f.path
             FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=? ORDER BY f.path,s.qualified,s.stable_id,s.rowid",
        ),
        (
            "evidence",
            "SELECT e.memory_id,e.agent,e.path,e.position,e.role,e.live
             FROM library_evidence e JOIN library_memory m ON m.id=e.memory_id
             WHERE m.project=? ORDER BY e.memory_id,e.agent,e.path,e.position,e.role",
        ),
        (
            "memory_locus",
            "SELECT l.memory_id,l.path,l.stable_id,l.symbol_name
             FROM memory_locus l JOIN memory m ON m.id=l.memory_id
             WHERE m.project=? ORDER BY l.memory_id,l.path,l.stable_id,l.symbol_name",
        ),
        (
            "support",
            "SELECT s.summary,s.observation,orig.state,
                    EXISTS(SELECT 1 FROM library_evidence e WHERE e.memory_id=orig.id AND e.live)
             FROM library_support s JOIN memory m ON m.id=s.summary
             JOIN library_memory orig ON orig.id=s.observation
             WHERE m.project=? ORDER BY s.summary,s.observation",
        ),
        (
            "work_checkpoint",
            "SELECT id,intent FROM work_checkpoint WHERE project=? ORDER BY id",
        ),
        (
            "work_checkpoint_change",
            "SELECT checkpoint_id,path,stable_id,symbol_name
             FROM work_checkpoint_change WHERE project=?
             ORDER BY checkpoint_id,path,stable_id,symbol_name",
        ),
        (
            "work_checkpoint_slice",
            "SELECT checkpoint_id,session_id FROM work_checkpoint_slice
             WHERE project=? ORDER BY checkpoint_id,session_id",
        ),
        (
            "work_checkpoint_commit",
            "SELECT checkpoint_id,commit_sha,confidence FROM work_checkpoint_commit
             WHERE project=? ORDER BY checkpoint_id,commit_sha",
        ),
        (
            "work_checkpoint_pr",
            "SELECT checkpoint_id,provider,pr_number,confidence FROM work_checkpoint_pr
             WHERE project=? ORDER BY checkpoint_id,provider,pr_number,confidence",
        ),
        (
            "knowledge_node",
            "SELECT id,kind,name,path,symbol_id,memory_id,source FROM knowledge_node
             WHERE project=? AND present=1 ORDER BY id",
        ),
        (
            "knowledge_relation",
            "SELECT id,kind,from_id,to_id FROM knowledge_relation
             WHERE project=? AND present=1 ORDER BY id",
        ),
    ] {
        hash_query(db, &mut hasher, table, sql, [project])?;
    }
    // The scoped status includes time-based expiry and evidence availability.
    hash_query(
        db,
        &mut hasher,
        "memory",
        &format!("{SCOPED} SELECT id,kind,state,status,content,replaces FROM scoped ORDER BY id"),
        params![project, now],
    )?;
    for (left, right) in cochanges {
        hash_bytes(&mut hasher, left.as_bytes());
        hash_bytes(&mut hasher, right.as_bytes());
    }
    Ok(hasher.finalize().to_hex().to_string())
}

fn hash_bytes(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn hash_query(
    db: &Connection,
    hasher: &mut blake3::Hasher,
    table: &str,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<()> {
    use rusqlite::types::ValueRef;

    hash_bytes(hasher, table.as_bytes());
    if !table_exists(db, table)? {
        return Ok(());
    }
    let mut stmt = db.prepare(sql)?;
    let columns = stmt.column_count();
    let mut rows = stmt.query(params)?;
    while let Some(row) = rows.next()? {
        hasher.update(b"row");
        for index in 0..columns {
            match row.get_ref(index)? {
                ValueRef::Null => {
                    hasher.update(b"N");
                }
                ValueRef::Integer(value) => {
                    hasher.update(b"I");
                    hasher.update(&value.to_le_bytes());
                }
                ValueRef::Real(value) => {
                    hasher.update(b"R");
                    hasher.update(&value.to_le_bytes());
                }
                ValueRef::Text(bytes) | ValueRef::Blob(bytes) => {
                    hasher.update(b"T");
                    hash_bytes(hasher, bytes);
                }
            }
        }
    }
    Ok(())
}
