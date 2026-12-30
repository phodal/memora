//! Bridge for hosts using the original MemoryStore entry points.
use crate::{Kind, MemoryStore, Proposal, domain::tokens, store::name};
use anyhow::{Result, ensure};
pub use memora_source::{Inventory, Scan, Source, extract_evidence_text};
use rusqlite::{Connection, params};
use std::path::Path;

impl MemoryStore {
    pub fn discover(&self, home: &Path, archives: bool) -> Inventory {
        memora_source::discover(&self.project, home, archives)
    }

    pub fn scan(&mut self, home: &Path, archives: bool, now: i64) -> Result<Scan> {
        self.source_store().scan(home, archives, now)
    }
    pub fn scan_batch(
        &mut self,
        home: &Path,
        archives: bool,
        now: i64,
        agents: &[String],
        window: std::ops::Range<usize>,
    ) -> Result<Scan> {
        self.source_store()
            .scan_batch(home, archives, now, agents, window)
    }
    pub fn scan_selected(
        &mut self,
        home: &Path,
        archives: bool,
        now: i64,
        agents: &[String],
    ) -> Result<Scan> {
        self.source_store()
            .scan_selected(home, archives, now, agents)
    }
    pub fn sync_sessions(
        &mut self,
        folder: &memora_source::catalog::Folder,
        now: i64,
    ) -> Result<Scan> {
        self.source_store().sync_sessions(folder, now)
    }
    pub fn sync_sessions_with_progress(
        &mut self,
        folder: &memora_source::catalog::Folder,
        now: i64,
        progress: impl FnMut(usize, &Scan),
    ) -> Result<Scan> {
        self.source_store()
            .sync_sessions_with_progress(folder, now, progress)
    }
    fn source_store(&mut self) -> memora_source::SourceStore<'_> {
        memora_source::SourceStore {
            db: &mut self.db,
            project: &self.project,
            classify: |s| name(Kind::infer(s)),
            tokenize: tokens,
        }
    }
}

/// Promote a source document without conflating scanning with approval.
/// The id stays valid for saved links, even after an in-place legacy migration.
pub(crate) fn promote(
    db: &Connection,
    project: &str,
    id: i64,
    actor: &str,
    now: i64,
) -> Result<()> {
    let (content, digest): (String, String) = db.query_row(
        "SELECT content,digest FROM source_document d WHERE project=? AND id=? AND
         EXISTS(SELECT 1 FROM source_record WHERE document_id=d.id AND live)",
        params![project, id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    ensure!(!memora_storage::sensitive(&content), "possible secret");
    let changed=db.execute("INSERT INTO memory(id,project,fingerprint,kind,content,observed_at)
       SELECT id,project,'source:'||kind||':'||?3,kind,content,observed_at FROM source_document WHERE project=?1 AND id=?2
       ON CONFLICT(id) DO UPDATE SET state='pending' WHERE memory.project=excluded.project AND memory.state='source'",
       params![project,id,digest])?;
    ensure!(changed == 1, "source already reviewed or proposed");
    sync_source_support(db, id, project, &digest)?;
    // Preserve the exact vector space and passage offsets after promotion.
    // A history index is optional and must never be needed for approval.
    db.execute("INSERT OR IGNORE INTO embedding(memory_id,model,backend,digest,vector)
        SELECT document_id,model,backend,digest,vector FROM source_embedding e WHERE document_id=?1
        AND start_byte=(SELECT min(start_byte) FROM source_embedding WHERE document_id=?1 AND backend=e.backend)",[id])?;
    db.execute("INSERT OR IGNORE INTO memory_passage_embedding(memory_id,backend,start_byte,end_byte,digest,vector)
        SELECT document_id,backend,start_byte,end_byte,digest,vector FROM source_embedding e WHERE document_id=?1
        AND (SELECT count(*) FROM source_embedding WHERE document_id=?1 AND backend=e.backend)>1",[id])?;
    db.execute(
        "INSERT OR REPLACE INTO terms(rowid,body) VALUES(?,?)",
        params![id, tokens(&content)],
    )?;
    db.execute(
        "INSERT INTO audit VALUES(?,?,?,'proposed')",
        params![id, now, actor],
    )?;
    Ok(())
}

impl MemoryStore {
    pub fn propose_source(&mut self, id: i64, actor: &str, now: i64) -> Result<i64> {
        let tx = self.db.transaction()?;
        promote(&tx, &self.project, id, actor, now)?;
        tx.commit()?;
        Ok(id)
    }
    pub fn source_refs(&self, id: i64) -> Result<Vec<memora_source::SourceRef>> {
        memora_source::references(&self.db, &self.project, id)
    }
}

/// Only occurrences visible when the proposal was created can support it.
/// A later import with equal text must not silently change a reviewed decision.
pub(crate) fn pin_sources(db: &Connection, memory: i64, document: i64) -> Result<()> {
    let count = db.execute(
        "INSERT INTO memory_source_ref
        SELECT ?1,document_id,occurrence FROM source_record WHERE document_id=?2 AND live",
        params![memory, document],
    )?;
    ensure!(count > 0, "missing live source");
    Ok(())
}

// Promotion keeps the document ID. Pin live occurrences for review, but keep
// the full compatibility history, preferring live rows for duplicate positions.
fn sync_source_support(db: &Connection, id: i64, project: &str, digest: &str) -> Result<()> {
    pin_sources(db, id, id)?;
    db.execute(
        "INSERT OR REPLACE INTO evidence
         SELECT document_id,agent,path,position,role,event_time,?3,live
         FROM source_record WHERE project=?1 AND document_id=?2 ORDER BY live",
        params![project, id, digest],
    )?;
    Ok(())
}

pub(crate) fn installed(db: &Connection) -> Result<bool> {
    Ok(db
        .prepare("SELECT 1 FROM sqlite_schema WHERE type='view' AND name='supported_memory_v2'")?
        .exists([])?
        && db
            .prepare("SELECT 1 FROM source_migration WHERE version=1")?
            .exists([])?)
}

#[derive(serde::Serialize, Default)]
pub struct MigrationInventory {
    pub installed: bool,
    pub scan_documents: i64,
    pub retained_ids: Vec<i64>,
}

impl MemoryStore {
    /// Inspect one project without opening the write path or migrating the database.
    pub fn source_inventory(path: &Path, root: &Path) -> Result<MigrationInventory> {
        let project = Self::directory(root)?;
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let tx = db.unchecked_transaction()?;
        let mut report = MigrationInventory {
            installed: installed(&tx)?,
            ..Default::default()
        };
        if report.installed {
            report.scan_documents=tx.query_row("SELECT count(DISTINCT m.id) FROM memory m JOIN legacy_observation_map l ON m.id=l.memory_id WHERE m.project=?",[&project],|r|r.get(0))?;
        }
        let exclusion = if report.installed {
            "AND NOT EXISTS(SELECT 1 FROM source_document WHERE id=m.id)"
        } else {
            ""
        };
        let mut stmt = tx.prepare(&format!("{LEGACY} AND project=? {exclusion} ORDER BY id"))?;
        let mut rows = stmt.query([project])?;
        while let Some(r) = rows.next()? {
            let content: String = r.get(3)?;
            let digest = blake3::hash(content.as_bytes()).to_hex().to_string();
            if is_scan(
                &tx,
                r.get(0)?,
                &r.get::<_, String>(2)?,
                &content,
                &digest,
                &r.get::<_, String>(4)?,
            )? {
                report.scan_documents += 1;
            } else {
                report.retained_ids.push(r.get(0)?);
            }
        }
        Ok(report)
    }
}

const LEGACY:&str="SELECT id,project,kind,content,fingerprint,observed_at FROM memory m
          WHERE EXISTS(SELECT 1 FROM evidence WHERE memory_id=m.id AND path!='proposal' AND agent!='distill')";

fn is_scan(
    db: &Connection,
    id: i64,
    kind: &str,
    content: &str,
    digest: &str,
    fingerprint: &str,
) -> Result<bool> {
    let Ok(category) = serde_json::from_value(kind.into()) else {
        return Ok(false);
    };
    let proposal = Proposal {
        kind: category,
        content: content.to_owned(),
        topic: None,
        valid_until: None,
        replaces: None,
    };
    let hash = blake3::hash(&serde_json::to_vec(&("scan", proposal))?)
        .to_hex()
        .to_string();
    Ok(hash==fingerprint && !db.prepare_cached("SELECT 1 FROM evidence WHERE memory_id=? AND
       (hash!=? OR agent='distill' OR path='proposal' OR role NOT IN ('user','assistant','document'))")?.exists(params![id,digest])?)
}

/// Classify only exact legacy scan fingerprints. A synthetic proposal or an
/// unknown importer is never reclassified simply because its status is pending.
pub(crate) fn migrate(tx: &rusqlite::Transaction) -> Result<()> {
    if tx
        .prepare("SELECT 1 FROM source_migration WHERE version=1")?
        .exists([])?
    {
        return Ok(());
    }
    tx.execute(
        "INSERT OR IGNORE INTO library_identity SELECT id FROM memory",
        [],
    )?;
    tx.execute(
        "INSERT OR IGNORE INTO source_cursor SELECT * FROM checkpoint",
        [],
    )?;
    tx.execute(
        "INSERT OR IGNORE INTO source_binding SELECT project,agent,path,1 FROM checkpoint",
        [],
    )?;
    let (mut migrated, mut retained) = (0, 0);
    {
        let mut stmt = tx.prepare(LEGACY)?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let project: String = r.get(1)?;
            let kind: String = r.get(2)?;
            let content: String = r.get(3)?;
            let digest = blake3::hash(content.as_bytes()).to_hex().to_string();
            if !is_scan(tx, id, &kind, &content, &digest, &r.get::<_, String>(4)?)? {
                retained += 1;
                continue;
            }
            tx.execute(
                "INSERT INTO source_document VALUES(?,?,?,?,?,?)",
                params![id, project, kind, content, digest, r.get::<_, i64>(5)?],
            )?;
            tx.execute(
                "INSERT INTO source_terms(rowid,body) VALUES(?,?)",
                params![id, tokens(&content)],
            )?;
            let mut origins=tx.prepare("SELECT rowid,agent,path,position,role,event_time,live FROM evidence WHERE memory_id=?")?;
            let mut refs = origins.query([id])?;
            while let Some(e) = refs.next()? {
                let role: String = e.get(4)?;
                let time: Option<String> = e.get(5)?;
                let revision = memora_source::revision(&digest, &kind, &role, time.as_deref());
                tx.execute(
                    "INSERT INTO source_record VALUES(?,?,?,?,?,?,?,?,?,?)",
                    params![
                        e.get::<_, i64>(0)?,
                        project,
                        id,
                        e.get::<_, String>(1)?,
                        e.get::<_, String>(2)?,
                        e.get::<_, String>(3)?,
                        role,
                        time,
                        revision,
                        e.get::<_, bool>(6)?
                    ],
                )?;
            }
            tx.execute("INSERT INTO legacy_observation_map SELECT memory_id,agent,path,position,rowid FROM evidence WHERE memory_id=?",[id])?;
            let raw=tx.execute("UPDATE memory SET state='source' WHERE id=?1 AND state='pending' AND topic IS NULL AND replaces IS NULL
                AND NOT EXISTS(SELECT 1 FROM audit WHERE memory_id=?1 AND action!='proposed')
                AND NOT EXISTS(SELECT 1 FROM brief_item WHERE id=?1 OR peer=?1)
                AND NOT EXISTS(SELECT 1 FROM memory_locus WHERE memory_id=?1)
                AND NOT EXISTS(SELECT 1 FROM recall_hint WHERE memory_id=?1)
                AND NOT EXISTS(SELECT 1 FROM personal_pin WHERE memory_id=?1)",[id])?;
            if raw == 1 {
                tx.execute("DELETE FROM terms WHERE rowid=?", [id])?;
            }
            migrated += 1;
        }
    }
    tx.execute(
        "INSERT INTO source_migration VALUES(1,?,?)",
        params![migrated, retained],
    )?;
    Ok(())
}
