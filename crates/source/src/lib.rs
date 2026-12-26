//! Project-scoped sources. Documents share text, never occurrence identity.
pub mod catalog;
mod collect;
pub mod session;
use anyhow::Result;
pub use collect::{Inventory, Scan, Source, discover, extract_evidence_text};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::Serialize;

pub fn ensure_schema(db: &Connection) -> Result<()> {
    memora_storage::apply_sql(db, include_str!("schema.sql"))
}

pub struct SourceStore<'a> {
    pub db: &'a mut Connection,
    pub project: &'a str,
    pub classify: fn(&str) -> String,
    pub tokenize: fn(&str) -> String,
}

#[derive(Debug, Serialize)]
pub struct SourceRef {
    pub occurrence: i64,
    pub document_id: i64,
    pub agent: String,
    pub path: String,
    pub position: String,
    pub revision: String,
    pub live: bool,
}

pub fn references(db: &Connection, project: &str, id: i64) -> Result<Vec<SourceRef>> {
    Ok(db
        .prepare(
            "SELECT occurrence,document_id,agent,path,position,revision,live FROM source_record
        WHERE project=? AND document_id=? ORDER BY occurrence",
        )?
        .query_map(params![project, id], |r| {
            Ok(SourceRef {
                occurrence: r.get(0)?,
                document_id: r.get(1)?,
                agent: r.get(2)?,
                path: r.get(3)?,
                position: r.get(4)?,
                revision: r.get(5)?,
                live: r.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

fn observe(
    tx: &Transaction,
    project: &str,
    src: &Source,
    record: collect::Record,
    now: i64,
    classify: fn(&str) -> String,
    tokenize: fn(&str) -> String,
) -> Result<bool> {
    let text = record.text.trim();
    if text.is_empty() || text.len() > 65536 || memora_storage::sensitive(text) {
        return Ok(false);
    }
    let kind = record
        .kind
        .map(str::to_owned)
        .unwrap_or_else(|| classify(text));
    let digest = blake3::hash(text.as_bytes()).to_hex().to_string();
    let id = tx
        .prepare_cached("SELECT id FROM source_document WHERE project=? AND kind=? AND digest=?")?
        .query_row(params![project, kind, digest], |r| r.get::<_, i64>(0))
        .optional()?;
    let id = if let Some(id) = id {
        id
    } else {
        tx.prepare_cached("INSERT INTO library_identity DEFAULT VALUES")?
            .execute([])?;
        let id = tx.last_insert_rowid();
        tx.prepare_cached("INSERT INTO source_document VALUES(?,?,?,?,?,?)")?
            .execute(params![id, project, kind, text, digest, now])?;
        tx.prepare_cached("INSERT INTO source_terms(rowid,body) VALUES(?,?)")?
            .execute(params![id, tokenize(text)])?;
        id
    };
    let revision = revision(&digest, &kind, &record.role, record.time.as_deref());
    tx.prepare_cached("INSERT INTO source_record(project,document_id,agent,path,position,role,event_time,revision,live)
         VALUES(?,?,?,?,?,?,?,?,1) ON CONFLICT(project,agent,path,position,revision) DO UPDATE SET live=1")?.execute(
         params![project,id,src.agent,src.path.to_str(),record.position,record.role,record.time,revision])?;
    Ok(true)
}

pub fn revision(digest: &str, kind: &str, role: &str, time: Option<&str>) -> String {
    blake3::hash(&serde_json::to_vec(&(digest, kind, role, time)).expect("string tuple"))
        .to_hex()
        .to_string()
}
