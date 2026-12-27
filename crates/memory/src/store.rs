mod resolution;
use crate::domain::*;
use anyhow::Context as _;
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde::{Serialize, de::DeserializeOwned};
use std::path::Path;

pub struct MemoryStore {
    pub(crate) db: Connection,
    pub(crate) project: String,
}
pub fn name<T: Serialize>(v: T) -> String {
    serde_json::to_string(&v)
        .unwrap()
        .trim_matches('"')
        .to_string()
}
pub(crate) fn decode<T: DeserializeOwned>(r: &Row, col: usize) -> rusqlite::Result<T> {
    let value: String = r.get(col)?;
    serde_json::from_value(value.into()).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(col, rusqlite::types::Type::Text, Box::new(e))
    })
}

macro_rules! scope {
    ($view:literal,$filter:literal) => {
        concat!(
            "WITH scoped AS (
 SELECT *,CASE
 WHEN state IN ('active','pending','source') AND valid_from IS NOT NULL AND valid_from>?2 THEN 'future'
 WHEN state IN ('active','pending','source') AND (sources=0 OR missing_support) THEN 'stale'
 WHEN state IN ('active','pending') AND valid_until<=?2 THEN 'expired'
 ELSE state END AS status FROM ",
            $view,
            " ",
            $filter,
            ") "
        )
    };
}
pub const SCOPED: &str = scope!("supported_memory_v2", "WHERE project=?1");
pub const LIBRARY: &str = scope!("supported_library", "WHERE project=?1");
pub const LIBRARY_GLOBAL: &str = scope!("supported_library", "");
pub const GLOBAL: &str = scope!("supported_memory_v2", "");
pub const READ: &str = "SELECT id,kind,content,topic,status,observed_at,valid_from,valid_until,replaces,sources FROM scoped ";
pub fn memory(r: &Row) -> rusqlite::Result<Memory> {
    Ok(Memory {
        id: r.get(0)?,
        kind: decode(r, 1)?,
        content: r.get(2)?,
        topic: r.get(3)?,
        state: decode(r, 4)?,
        observed_at: r.get(5)?,
        valid_from: r.get(6)?,
        valid_until: r.get(7)?,
        replaces: r.get(8)?,
        sources: r.get::<_, i64>(9)? as usize,
    })
}
fn get(db: &Connection, project: &str, id: i64, now: i64) -> Result<Memory> {
    Ok(db.query_row(
        &format!("{LIBRARY}{READ} WHERE id=?3"),
        params![project, now, id],
        memory,
    )?)
}
fn owner(db: &Connection, project: &str, m: &Memory, now: i64) -> Result<Option<i64>> {
    if let Some(topic) = &m.topic {
        // Future-effective approvals still own the topic so a second write
        // cannot land without `replaces` before `valid_from`.
        return Ok(db
            .query_row(
                &format!(
                    "{SCOPED}{READ} WHERE topic=?3 AND (status='active' OR (status='future' AND state='active'))"
                ),
                params![project, now, topic],
                memory,
            )
            .optional()?
            .map(|m| m.id));
    }
    if let Some(id) = m.replaces
        && matches!(
            get(db, project, id, now)?.state,
            State::Active | State::Future
        )
    {
        return Ok(Some(id));
    }
    Ok(None)
}

pub(crate) fn insert(
    tx: &Transaction,
    project: &str,
    p: &Proposal,
    now: i64,
    actor: &str,
    origin: &str,
) -> Result<i64> {
    let hash = blake3::hash(&serde_json::to_vec(&(origin, p))?)
        .to_hex()
        .to_string();
    let changed=tx.execute("INSERT OR IGNORE INTO memory(id,project,fingerprint,kind,content,topic,observed_at,valid_until,replaces) VALUES((SELECT coalesce(max(id),0)+1 FROM library_identity),?,?,?,?,?,?,?,?)",
        params![project,hash,name(p.kind),p.content,p.topic,now,p.valid_until,p.replaces])?;
    if changed == 0 {
        return Ok(tx.query_row(
            "SELECT id FROM memory WHERE project=? AND fingerprint=?",
            params![project, hash],
            |r| r.get(0),
        )?);
    }
    let id = tx.last_insert_rowid();
    tx.execute(
        "INSERT INTO terms(rowid,body) VALUES(?,?)",
        params![id, tokens(&p.content)],
    )?;
    tx.execute(
        "INSERT INTO audit VALUES(?,?,?,'proposed')",
        params![id, now, actor],
    )?;
    Ok(id)
}
impl MemoryStore {
    /// Borrow this project's database for trusted local queries.
    pub fn connection(&self) -> &Connection {
        &self.db
    }
    pub fn project(&self) -> &str {
        &self.project
    }
    pub fn into_parts(self) -> (Connection, String) {
        (self.db, self.project)
    }
    /// Reopen a registered project even if its directory is temporarily offline.
    pub fn registered(db: Connection, project: String) -> Self {
        Self { db, project }
    }
    pub fn directory(project: &Path) -> Result<String> {
        let project = project.canonicalize()?;
        ensure!(project.is_dir(), "project must be a directory");
        project
            .into_os_string()
            .into_string()
            .map_err(|_| anyhow::anyhow!("expected UTF-8 path"))
    }
    pub fn database(path: impl AsRef<Path>) -> Result<Connection> {
        let mut db = memora_storage::open(path)?;
        memora_storage::apply_sql(&db, include_str!("schema.sql"))?;
        // Install views, compatibility triggers and the backfill as one unit.
        // Avoid taking a write lock to recreate views on every subsequent open.
        if !crate::collect::installed(&db)? {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if !crate::collect::installed(&tx)? {
                memora_source::ensure_schema(&tx)?;
                memora_storage::apply_sql(&tx, include_str!("sources.sql"))?;
                crate::collect::migrate(&tx)?;
            }
            tx.commit()?;
        }
        migrate_embeddings(&db)?;
        Ok(db)
    }
    pub fn open(path: impl AsRef<Path>, project: impl AsRef<Path>) -> Result<Self> {
        Ok(Self {
            project: Self::directory(project.as_ref())?,
            db: Self::database(path)?,
        })
    }
    pub fn propose(&mut self, actor: &str, p: Proposal, now: i64) -> Result<i64> {
        self.propose_with_scope(actor, p, now, false)
    }
    pub fn propose_with_scope(
        &mut self,
        actor: &str,
        mut p: Proposal,
        now: i64,
        repository: bool,
    ) -> Result<i64> {
        let key = if repository {
            Some(
                crate::repository::identity(&self.project)
                    .context("repository scope requires a verified Git worktree root")?,
            )
        } else {
            None
        };
        p.content = p.content.trim().into();
        p.topic = p.topic.map(|s| s.trim().to_lowercase());
        p.validate(now)?;
        let tx = self.db.transaction()?;
        if let Some(old) = p.replaces {
            let prev = get(&tx, &self.project, old, now)?;
            ensure!(
                prev.state == State::Active,
                "replacement requires a current memory"
            );
            if p.topic.is_none() {
                p.topic = prev.topic.clone();
            }
            ensure!(prev.topic == p.topic, "topic mismatch");
        }
        let origin = key.as_ref().map(|k| format!("repository:{k}"));
        let id = insert(
            &tx,
            &self.project,
            &p,
            now,
            actor,
            origin.as_deref().unwrap_or("proposal"),
        )?;
        if let Some(key) = key {
            tx.execute(
                "INSERT OR IGNORE INTO repository_memory VALUES(?,?)",
                params![id, key],
            )?;
        }
        tx.execute(
            "INSERT OR IGNORE INTO evidence VALUES(?,?,'proposal',?,'author',NULL,?,1)",
            params![
                id,
                actor,
                id.to_string(),
                blake3::hash(p.content.as_bytes()).to_hex().as_str()
            ],
        )?;
        tx.commit()?;
        Ok(id)
    }
    /// Explicit local user action. A failed decision must not leave a new proposal.
    pub fn confirm_local_note(&mut self, content: String, kind: Kind, now: i64) -> Result<i64> {
        let p = Proposal {
            content: content.trim().into(),
            kind,
            topic: None,
            replaces: None,
            valid_until: None,
        };
        p.validate(now)?;
        let tx = self.db.transaction()?;
        let id = insert(&tx, &self.project, &p, now, "local", "proposal")?;
        tx.execute(
            "INSERT OR IGNORE INTO evidence VALUES(?,'local','proposal',?,'author',NULL,?,1)",
            params![
                id,
                id.to_string(),
                blake3::hash(p.content.as_bytes()).to_hex().as_str()
            ],
        )?;
        decide(&tx, &self.project, id, Review::Approve, "local", now)?;
        tx.commit()?;
        Ok(id)
    }
    /// Link a reviewer-authored summary to original observations. Every input
    /// must retain at least one live source. Summaries never depend on summaries.
    pub fn distill(
        &mut self,
        actor: &str,
        observations: Vec<i64>,
        content: String,
        kind: Kind,
        now: i64,
    ) -> Result<i64> {
        let tx = self.db.transaction()?;
        let id = summary(&tx, &self.project, actor, observations, content, kind, now)?;
        tx.commit()?;
        Ok(id)
    }
    pub fn review(&mut self, id: i64, action: Review, actor: &str, now: i64) -> Result<State> {
        if action == Review::Approve {
            ensure_distill_sources_ready(&self.db, id)?;
        }
        let tx = self.db.transaction()?;
        if matches!(action, Review::Approve | Review::Reject)
            && get(&tx, &self.project, id, now)?.state == State::Source
        {
            crate::collect::promote(&tx, &self.project, id, actor, now)?;
        }
        let next = decide(&tx, &self.project, id, action, actor, now)?;
        tx.commit()?;
        if next == State::Active {
            crate::lifecycle::clear_after_approval(&self.db, id, actor, now)?;
        }
        Ok(next)
    }
    pub fn lifecycle_snapshot(&self, memory_id: i64) -> Result<Option<crate::LifecycleSnapshot>> {
        crate::lifecycle::load_snapshot_for(&self.db, Some(&self.project), memory_id)
    }
    pub fn adopt(&mut self, ids: Vec<i64>, now: i64) -> Result<()> {
        ensure!(!ids.is_empty(), "empty selection");
        let tx = self.db.transaction()?;
        for id in ids {
            let ordinary:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM brief_item WHERE id=? AND peer IS NULL AND rank IS NOT NULL)",[id],|r|r.get(0))?;
            ensure!(ordinary, "select conflicts individually");
            decide(&tx, &self.project, id, Review::Approve, "local", now)?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn suggest(
        &mut self,
        ids: Vec<i64>,
        content: String,
        replaces: Option<i64>,
        now: i64,
    ) -> Result<i64> {
        let tx = self.db.transaction()?;
        let first = content
            .trim()
            .split(['，', '。', '\n'])
            .next()
            .unwrap_or_default();
        let title = if first.chars().count() > 20 {
            format!("{}…", first.chars().take(20).collect::<String>())
        } else if first.is_empty() {
            "对话建议".to_string()
        } else {
            first.to_string()
        };
        let id = summary(
            &tx,
            &self.project,
            "chat",
            ids,
            content,
            Kind::Decision,
            now,
        )?;
        ensure!(
            get(&tx, &self.project, id, now)?.state == State::Pending,
            "这条建议已经审核过"
        );
        let reason = if let Some(old) = replaces {
            let current = get(&tx, &self.project, old, now)?;
            ensure!(current.state == State::Active, "原规则已变更，请重新核对");
            let topic = current.topic.unwrap_or_else(|| format!("brief/{old}"));
            tx.execute("UPDATE memory SET topic=? WHERE id=?", params![topic, old])?;
            tx.execute(
                "UPDATE memory SET topic=?,replaces=? WHERE id=?",
                params![topic, old, id],
            )?;
            Some("要用对话中的新建议替换现行规则吗？")
        } else {
            None
        };
        tx.execute(
            "INSERT INTO brief_item(id,title,rank,peer,reason) VALUES(?,?,-1,?,?)",
            params![id, title, replaces, reason],
        )
        .context("已有相同的待审建议")?;
        tx.commit()?;
        Ok(id)
    }
    pub fn revise(&mut self, id: i64, content: String, now: i64) -> Result<i64> {
        let original = self.explain(id, now)?;
        let tx = self.db.transaction()?;
        let (title, rank): (String, i64) = tx.query_row(
            "SELECT title,rank FROM brief_item WHERE id=? AND peer IS NULL AND rank IS NOT NULL",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let revised = summary(
            &tx,
            &self.project,
            "local",
            original.observations,
            content,
            original.memory.kind,
            now,
        )?;
        if id != revised {
            tx.execute(
                "INSERT INTO brief_item(id,title,rank) VALUES(?,?,?)",
                params![revised, title, rank],
            )?;
            decide(&tx, &self.project, id, Review::Reject, "local", now)?;
        }
        decide(&tx, &self.project, revised, Review::Approve, "local", now)?;
        tx.commit()?;
        Ok(revised)
    }
    /// Once a brief exists, the project inbox follows its ranked decisions.
    /// Full history remains available via search.
    pub fn inbox(&self, limit: usize, now: i64) -> Result<Vec<Memory>> {
        let has_brief: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM brief_run WHERE project=?)",
            [&self.project],
            |r| r.get(0),
        )?;
        if !has_brief {
            return self.search(None, Some(State::Pending), limit, now);
        }
        let mut stmt = self.db.prepare(&format!(
            "{SCOPED}{READ}
            WHERE status='pending' AND (id IN (SELECT id FROM brief_item WHERE rank IS NOT NULL)
                OR id IN (SELECT id FROM source_document WHERE project=?1)
                OR (id IN (SELECT summary FROM memory_support) AND id NOT IN (SELECT id FROM brief_item)))
            ORDER BY (SELECT rank FROM brief_item b WHERE b.id=scoped.id), id LIMIT ?3"
        ))?;
        Ok(stmt
            .query_map(params![self.project, now, i64::try_from(limit)?], memory)?
            .collect::<rusqlite::Result<_>>()?)
    }
    /// No state filter is for the local reviewer only.
    pub fn search(
        &self,
        q: Option<&str>,
        state: Option<State>,
        limit: usize,
        now: i64,
    ) -> Result<Vec<Memory>> {
        let filter = " (?3 IS NULL OR status=?3) ";
        let stmt = if q.is_some() && matches!(state, None | Some(State::Source | State::Stale)) {
            format!("{LIBRARY}, hits AS (SELECT rowid AS key,rank FROM terms WHERE terms MATCH ?4
             UNION ALL SELECT rowid,rank FROM source_terms WHERE source_terms MATCH ?4 AND rowid NOT IN (SELECT id FROM memory WHERE state!='source'))
             {READ} JOIN hits ON hits.key=scoped.id WHERE {filter} ORDER BY hits.rank,id DESC LIMIT ?5")
        } else if q.is_some() {
            format!(
                "{SCOPED}{READ} JOIN terms ON terms.rowid=scoped.id WHERE {filter} AND terms MATCH ?4 ORDER BY bm25(terms),id DESC LIMIT ?5"
            )
        } else {
            let scope = if matches!(state, None | Some(State::Source | State::Stale)) {
                LIBRARY
            } else {
                SCOPED
            };
            format!("{scope}{READ} WHERE {filter} AND ?4 IS NULL ORDER BY id DESC LIMIT ?5")
        };
        Ok(self
            .db
            .prepare(&stmt)?
            .query_map(
                params![
                    self.project,
                    now,
                    state.map(name),
                    q.map(query).transpose()?,
                    i64::try_from(limit)?
                ],
                memory,
            )?
            .collect::<rusqlite::Result<_>>()?)
    }
    /// Check the exact contents of a saved reference, including expiry and
    /// source withdrawal, independently of any search result limit.
    pub fn matches_active(&self, id: i64, content: &str, now: i64) -> Result<bool> {
        let scope = crate::repository::recall_scope(&self.db, &self.project)?;
        Ok(self.db.prepare_cached(&format!(
            "{scope}SELECT EXISTS(SELECT 1 FROM scoped WHERE id=?3 AND status='active' AND content=?4)"
        ))?.query_row(params![self.project, now, id, content], |row| row.get(0))?)
    }

    /// For owner-only actions, never expand a read grant to a write grant.
    pub fn owned_memory(&self, id: i64, now: i64) -> Result<Memory> {
        get(&self.db, &self.project, id, now)
    }

    pub fn explain(&self, id: i64, now: i64) -> Result<Explanation> {
        let m = match self.owned_memory(id, now) {
            Ok(m) => m,
            Err(error)
                if matches!(
                    error.downcast_ref::<rusqlite::Error>(),
                    Some(rusqlite::Error::QueryReturnedNoRows)
                ) =>
            {
                let Some(mut memory) = crate::repository::shared(&self.db, &self.project, id, now)?
                else {
                    return Err(error);
                };
                memory.replaces = None;
                return Ok(Explanation {
                    scope: "repository",
                    memory,
                    strength: Default::default(),
                    observations: vec![],
                    current_topic_owner: None,
                    evidence: vec![],
                    audit: vec![],
                    successors: vec![],
                    lifecycle: None,
                    applicability: None,
                });
            }
            Err(error) => return Err(error),
        };
        let evidence=self.db.prepare("SELECT agent,path,position,role,event_time,hash,live FROM support_evidence WHERE owner=?1 ORDER BY agent,path,position")?
            .query_map([id],|r|Ok(Evidence{agent:r.get(0)?,path:r.get(1)?,position:r.get(2)?,role:r.get(3)?,event_time:r.get(4)?,hash:r.get(5)?,live:r.get(6)?}))?.collect::<rusqlite::Result<_>>()?;
        let audit = self
            .db
            .prepare("SELECT at,actor,action FROM audit WHERE memory_id=? ORDER BY rowid")?
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let successors = self
            .db
            .prepare("SELECT id FROM memory WHERE replaces=? ORDER BY id")?
            .query_map([id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let observations = self
            .db
            .prepare(
                "SELECT observation FROM library_support WHERE summary=? ORDER BY observation",
            )?
            .query_map([id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let confirmed_at = m.valid_from.unwrap_or(m.observed_at);
        let lifecycle = if m.state == State::Active {
            crate::lifecycle::explain(&self.db, id, confirmed_at, now)?
        } else {
            None
        };
        let repository = self
            .db
            .prepare_cached("SELECT 1 FROM repository_memory WHERE memory_id=?")?
            .exists([id])?;
        Ok(Explanation {
            scope: if repository { "repository" } else { "worktree" },
            strength: crate::Strength::load(&self.db, &self.project, id)?,
            observations,
            current_topic_owner: owner(&self.db, &self.project, &m, now)?,
            memory: m,
            evidence,
            audit,
            successors,
            lifecycle,
            applicability: None,
        })
    }
    pub fn counts(&self) -> Result<Vec<(String, i64, i64)>> {
        Ok(self.db.prepare("SELECT agent,count(DISTINCT path),count(DISTINCT memory_id) FROM library_evidence JOIN library_memory m ON m.id=memory_id WHERE project=? AND live GROUP BY agent ORDER BY agent")?.query_map([&self.project],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?.collect::<rusqlite::Result<_>>()?)
    }
    pub fn reindex(&mut self) -> Result<()> {
        let tx = self.db.transaction()?;
        for (table, query) in [
            (
                "terms",
                "SELECT id,content FROM memory WHERE state!='source'",
            ),
            ("source_terms", "SELECT id,content FROM source_document"),
        ] {
            tx.execute(&format!("DELETE FROM {table}"), [])?;
            let mut stmt = tx.prepare(query)?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                tx.execute(
                    &format!("INSERT INTO {table}(rowid,body) VALUES(?,?)"),
                    params![row.get::<_, i64>(0)?, tokens(&row.get::<_, String>(1)?)],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }
    pub fn bind_locus(&self, memory_id: i64, locus: &crate::CodeLocus) -> Result<()> {
        let exists: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM memory WHERE id=? AND project=?)",
            params![memory_id, self.project],
            |r| r.get(0),
        )?;
        ensure!(exists, "memory is not in the bound project");
        crate::locus::bind(&self.db, memory_id, locus)
    }
    pub fn loci(&self, memory_id: i64) -> Result<Vec<crate::CodeLocus>> {
        crate::locus::list(&self.db, memory_id)
    }
    pub fn record_vitality(
        &self,
        memory_id: i64,
        surface: &str,
        head_commit: Option<&str>,
        task: &str,
        now: i64,
    ) -> Result<()> {
        crate::vitality::record(&self.db, memory_id, surface, head_commit, task, now)
    }
    pub fn vitality(&self, memory_id: i64) -> Result<Vec<crate::VitalityReceipt>> {
        crate::vitality::list(&self.db, memory_id)
    }
    pub fn lifecycle_status(
        &self,
        memory_id: Option<i64>,
    ) -> Result<Vec<crate::LifecycleSnapshot>> {
        if let Some(id) = memory_id {
            return Ok(
                crate::lifecycle::load_snapshot_for(&self.db, Some(&self.project), id)?
                    .into_iter()
                    .collect(),
            );
        }
        crate::lifecycle::list_snapshots(&self.db, &self.project)
    }
    pub fn lifecycle_reviews(&self, pending_only: bool) -> Result<Vec<crate::LifecycleReview>> {
        crate::lifecycle::list_reviews(&self.db, &self.project, pending_only)
    }
    pub fn record_audit(
        &self,
        memory_id: Option<i64>,
        actor: &str,
        action: &str,
        now: i64,
    ) -> Result<()> {
        self.db.execute(
            "INSERT INTO audit(memory_id,at,actor,action) VALUES(?1,?2,?3,?4)",
            params![memory_id, now, actor, action],
        )?;
        Ok(())
    }
}

fn ensure_distill_sources_ready(db: &Connection, id: i64) -> Result<()> {
    ensure!(
        crate::lifecycle::distill_sources_ready(db, id)?,
        "distilled candidate sources are not confirmed"
    );
    Ok(())
}

pub(crate) fn summary(
    tx: &Transaction,
    project: &str,
    actor: &str,
    mut observations: Vec<i64>,
    content: String,
    kind: Kind,
    now: i64,
) -> Result<i64> {
    observations.sort_unstable();
    observations.dedup();
    ensure!(!observations.is_empty(), "select one or more observations");
    let p = Proposal {
        kind,
        content: content.trim().into(),
        topic: None,
        replaces: None,
        valid_until: None,
    };
    p.validate(now)?;

    let key = format!("summary:{observations:?}");
    let id = insert(tx, project, &p, now, actor, &key)?;
    for input in observations {
        let m = get(tx, project, input, now)?;
        if tx
            .prepare("SELECT 1 FROM source_document WHERE project=? AND id=?")?
            .exists(params![project, input])?
        {
            ensure!(
                matches!(m.state, State::Source | State::Active | State::Pending),
                "expected live imported observations"
            );
            if tx.execute("INSERT OR IGNORE INTO memory_support SELECT ?1,?2 WHERE NOT EXISTS(SELECT 1 FROM support WHERE summary=?1 AND observation=?2)",params![id,input])? == 1 {
                crate::collect::pin_sources(tx,id,input)?;
            }
            continue;
        }
        let original: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM evidence WHERE memory_id=? AND path!='proposal' AND agent!='distill' AND role IN ('user','assistant','document') AND live AND NOT EXISTS(SELECT 1 FROM library_support WHERE summary=memory_id))",
            [input],
            |r| r.get(0),
        )?;
        ensure!(
            original && matches!(m.state, State::Active | State::Pending),
            "expected live imported observations"
        );
        tx.execute(
            "INSERT OR IGNORE INTO support VALUES(?,?)",
            params![id, input],
        )?;
    }
    Ok(id)
}
/// An explicit human decision about one displayed project summary. The
/// caller holds the write transaction that validated this exact occurrence.
pub fn confirm_project_summary(
    tx: &Transaction,
    project: &str,
    document: i64,
    occurrence: i64,
    content: String,
    kind: Kind,
    now: i64,
) -> Result<i64> {
    let id = summary(tx, project, "local", vec![document], content, kind, now)?;
    ensure!(
        tx.prepare(
            "SELECT 1 FROM memory_source_ref WHERE memory_id=? AND document_id=? AND occurrence=?"
        )?
        .exists(params![id, document, occurrence])?,
        "来源已变化，请重新审核"
    );
    ensure_distill_sources_ready(tx, id)?;
    decide(tx, project, id, Review::Approve, "local", now)?;
    Ok(id)
}

fn decide(
    tx: &Transaction,
    project: &str,
    id: i64,
    action: Review,
    actor: &str,
    now: i64,
) -> Result<State> {
    let m = get(tx, project, id, now)?;
    let next = m.transition(action, owner(tx, project, &m, now)?)?;
    if next == State::Pending {
        let brief: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM brief_item WHERE id=? AND rank IS NOT NULL)",
            [id],
            |r| r.get(0),
        )?;
        if brief {
            let can_reopen: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM brief_item b LEFT JOIN memory p ON b.peer=p.id WHERE b.id=? AND b.rank IS NOT NULL AND (p.state IS NULL OR p.state!='active'))",
                [id],
                |r| r.get(0),
            )?;
            ensure!(can_reopen, "请先撤回已采纳的另一条建议");
        }
        tx.execute(
            "UPDATE memory SET valid_from=NULL,valid_until=NULL WHERE id=?",
            [id],
        )?;
    }
    if next == State::Active {
        if let Some(old) = m.replaces {
            tx.execute(
                "UPDATE memory SET state='superseded',valid_until=? WHERE id=?",
                params![now, old],
            )?;
            tx.execute(
                "INSERT INTO audit VALUES(?,?,?,'superseded')",
                params![old, now, actor],
            )?;
        }
        tx.execute(
            "UPDATE memory SET valid_from=? WHERE id=?",
            params![now, id],
        )?;
    }
    tx.execute("UPDATE memory SET state=?,valid_until=CASE WHEN ?='revoked' THEN ? ELSE valid_until END WHERE id=?",params![name(next),name(next),now,id])?;
    tx.execute(
        "INSERT INTO audit VALUES(?,?,?,?)",
        params![id, now, actor, name(next)],
    )?;

    if next == State::Pending {
        ensure!(
            get(tx, project, id, now)?.state == State::Pending,
            "来源已失效"
        );
    }
    if next == State::Active {
        let peer: Option<i64> = tx
            .query_row(
                "SELECT peer FROM brief_item WHERE id=? AND peer IS NOT NULL",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(peer) = peer {
            match get(tx, project, peer, now)?.state {
                State::Active => anyhow::bail!("the alternative is already active"),
                State::Pending => {
                    decide(tx, project, peer, Review::Reject, actor, now)?;
                }
                _ => {}
            }
        }
    }
    Ok(next)
}

/// Keep one vector row per memory and embedding backend. Existing llama.cpp
/// rows stay readable under the default backend token.
fn table_exists(db: &Connection, name: &str) -> Result<bool> {
    Ok(db
        .prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1")?
        .exists([name])?)
}

#[cfg(test)]
thread_local! {
    static FAIL_EMBEDDING_COPY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn migrate_embeddings(db: &Connection) -> Result<()> {
    if table_exists(db, "embedding")? && !memora_storage::column_exists(db, "embedding", "backend")?
    {
        let tx = db.unchecked_transaction()?;
        tx.execute_batch(
            "DROP TABLE IF EXISTS embedding_new;
             CREATE TABLE embedding_new(
                memory_id INTEGER NOT NULL REFERENCES memory, model TEXT NOT NULL,
                backend TEXT NOT NULL DEFAULT 'llama.cpp',
                digest TEXT NOT NULL, vector BLOB NOT NULL,
                PRIMARY KEY(memory_id, backend));
             INSERT INTO embedding_new(memory_id,model,backend,digest,vector)
             SELECT memory_id,model,'llama.cpp',digest,vector FROM embedding;",
        )?;
        #[cfg(test)]
        if FAIL_EMBEDDING_COPY.with(std::cell::Cell::get) {
            anyhow::bail!("injected embedding migration failure");
        }
        tx.execute_batch(
            "DROP TABLE embedding;
             ALTER TABLE embedding_new RENAME TO embedding;",
        )?;
        tx.commit()?;
    }
    if table_exists(db, "memory_passage_embedding")?
        && !memora_storage::column_exists(db, "memory_passage_embedding", "backend")?
    {
        let tx = db.unchecked_transaction()?;
        tx.execute_batch(
            "DROP TABLE IF EXISTS memory_passage_embedding_new;
             CREATE TABLE memory_passage_embedding_new(
                memory_id INTEGER NOT NULL REFERENCES memory ON DELETE CASCADE,
                backend TEXT NOT NULL DEFAULT 'llama.cpp',
                start_byte INTEGER NOT NULL, end_byte INTEGER NOT NULL,
                digest TEXT NOT NULL, vector BLOB NOT NULL,
                PRIMARY KEY(memory_id, backend, start_byte),
                CHECK(start_byte>=0 AND end_byte>start_byte));
             INSERT INTO memory_passage_embedding_new(
                memory_id,backend,start_byte,end_byte,digest,vector)
             SELECT memory_id,'llama.cpp',start_byte,end_byte,digest,vector
             FROM memory_passage_embedding;
             DROP TABLE memory_passage_embedding;
             ALTER TABLE memory_passage_embedding_new RENAME TO memory_passage_embedding;",
        )?;
        tx.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod migrate_tests {
    use super::*;

    #[test]
    fn legacy_embedding_tables_migrate_and_retry_after_a_leftover_rebuild() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("legacy.sqlite");
        let db = Connection::open(&path)?;
        db.execute_batch(
            "CREATE TABLE memory(
                id INTEGER PRIMARY KEY, project TEXT NOT NULL, fingerprint TEXT NOT NULL,
                kind TEXT NOT NULL, content TEXT NOT NULL, topic TEXT, state TEXT NOT NULL DEFAULT 'pending',
                observed_at INTEGER NOT NULL, valid_from INTEGER, valid_until INTEGER, replaces INTEGER,
                UNIQUE(project,fingerprint));
             CREATE TABLE embedding(
                memory_id INTEGER PRIMARY KEY REFERENCES memory, model TEXT NOT NULL,
                digest TEXT NOT NULL, vector BLOB NOT NULL);
             CREATE TABLE memory_passage_embedding(
                memory_id INTEGER NOT NULL REFERENCES memory ON DELETE CASCADE,
                start_byte INTEGER NOT NULL, end_byte INTEGER NOT NULL,
                digest TEXT NOT NULL, vector BLOB NOT NULL,
                PRIMARY KEY(memory_id,start_byte));
             CREATE TABLE embedding_new(id INTEGER);
             INSERT INTO memory(id,project,fingerprint,kind,content,state,observed_at)
             VALUES(1,'/tmp','fp','episodic','legacy','active',1);
             INSERT INTO embedding VALUES(1,'Qwen3-Embedding-0.6B-Q8_0','digest',x'00');
             INSERT INTO memory_passage_embedding VALUES(1,0,4,'digest',x'00');",
        )?;
        drop(db);
        let opened = MemoryStore::database(&path)?;
        let backend: String =
            opened.query_row("SELECT backend FROM embedding WHERE memory_id=1", [], |r| {
                r.get(0)
            })?;
        let passage_backend: String = opened.query_row(
            "SELECT backend FROM memory_passage_embedding WHERE memory_id=1",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(backend, "llama.cpp");
        assert_eq!(passage_backend, "llama.cpp");
        assert!(!table_exists(&opened, "embedding_new")?);
        drop(opened);
        let again = MemoryStore::database(&path)?;
        let count: i64 = again.query_row("SELECT count(*) FROM embedding", [], |r| r.get(0))?;
        assert_eq!(count, 1);
        Ok(())
    }

    #[test]
    fn failed_embedding_rebuild_rolls_back_and_retries() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("legacy.sqlite");
        let db = Connection::open(&path)?;
        db.execute_batch(
            "CREATE TABLE memory(
                id INTEGER PRIMARY KEY, project TEXT NOT NULL, fingerprint TEXT NOT NULL,
                kind TEXT NOT NULL, content TEXT NOT NULL, topic TEXT, state TEXT NOT NULL DEFAULT 'pending',
                observed_at INTEGER NOT NULL, valid_from INTEGER, valid_until INTEGER, replaces INTEGER,
                UNIQUE(project,fingerprint));
             CREATE TABLE embedding(
                memory_id INTEGER PRIMARY KEY REFERENCES memory, model TEXT NOT NULL,
                digest TEXT NOT NULL, vector BLOB NOT NULL);
             INSERT INTO memory(id,project,fingerprint,kind,content,state,observed_at)
             VALUES(1,'/tmp','fp','episodic','legacy','active',1);
             INSERT INTO embedding VALUES(1,'Qwen3-Embedding-0.6B-Q8_0','digest',x'00');",
        )?;
        drop(db);
        FAIL_EMBEDDING_COPY.with(|flag| flag.set(true));
        assert!(MemoryStore::database(&path).is_err());
        FAIL_EMBEDDING_COPY.with(|flag| flag.set(false));
        let raw = Connection::open(&path)?;
        assert!(table_exists(&raw, "embedding")?);
        assert!(!memora_storage::column_exists(
            &raw,
            "embedding",
            "backend"
        )?);
        assert!(!table_exists(&raw, "embedding_new")?);
        drop(raw);
        let opened = MemoryStore::database(&path)?;
        let backend: String =
            opened.query_row("SELECT backend FROM embedding WHERE memory_id=1", [], |r| {
                r.get(0)
            })?;
        assert_eq!(backend, "llama.cpp");
        Ok(())
    }
}

#[cfg(test)]
mod future_status_tests {
    use super::*;
    use crate::{Kind, Proposal, Review};

    fn propose_topic(store: &mut MemoryStore, content: &str, topic: &str, now: i64) -> i64 {
        store
            .propose(
                "local",
                Proposal {
                    kind: Kind::Decision,
                    content: content.into(),
                    topic: Some(topic.into()),
                    valid_until: None,
                    replaces: None,
                },
                now,
            )
            .unwrap()
    }

    #[test]
    fn unfiltered_search_decodes_future_status_before_valid_from() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = MemoryStore::open(":memory:", dir.path())?;
        let id = propose_topic(
            &mut store,
            "Queue uses PostgreSQL after cutover",
            "queue.store",
            1,
        );
        store.review(id, Review::Approve, "local", 200)?;
        let before = store.search(None, None, 8, 100)?;
        let row = before
            .iter()
            .find(|m| m.id == id)
            .expect("future memory is readable");
        assert_eq!(row.state, State::Future);
        assert!(
            store
                .search(None, Some(State::Active), 8, 100)?
                .iter()
                .all(|m| m.id != id)
        );
        let after = store.search(None, Some(State::Active), 8, 200)?;
        assert!(after.iter().any(|m| m.id == id && m.state == State::Active));
        Ok(())
    }

    #[test]
    fn future_approval_still_owns_the_topic() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = MemoryStore::open(":memory:", dir.path())?;
        let first = propose_topic(
            &mut store,
            "Queue uses PostgreSQL after cutover",
            "queue.store",
            1,
        );
        store.review(first, Review::Approve, "local", 200)?;
        let second = propose_topic(
            &mut store,
            "Queue uses Redis after cutover",
            "queue.store",
            50,
        );
        let err = store
            .review(second, Review::Approve, "local", 100)
            .expect_err("future owner must block a second approval");
        assert!(
            err.to_string().contains("topic conflict") || err.to_string().contains("obsolete"),
            "{err}"
        );
        store
            .connection()
            .execute("UPDATE memory SET valid_from=100 WHERE id=?", [first])?;
        let active = store.search(None, Some(State::Active), 8, 200)?;
        assert_eq!(
            active
                .iter()
                .filter(|m| m.topic.as_deref() == Some("queue.store"))
                .count(),
            1
        );
        Ok(())
    }
}
