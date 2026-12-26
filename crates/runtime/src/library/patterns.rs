//! Human-only cross-project review. Project decisions are separate from sharing.
//! Store occurrence IDs and decisions, not a second copy of the transcripts.
use crate::Workbench;
use anyhow::{Result, ensure};
use memora_memory::source::catalog;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

mod cluster;
mod verification;
pub(crate) use cluster::Discovery;
mod extract;
mod grant;
mod legacy;
pub use grant::Grant;
mod scope;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS pattern_binding(
 review INTEGER NOT NULL REFERENCES pattern_review(id), memory INTEGER NOT NULL,
 PRIMARY KEY(review,memory));
CREATE TABLE IF NOT EXISTS pattern_member(
 revision INTEGER PRIMARY KEY, fingerprint TEXT NOT NULL, project TEXT NOT NULL,
 member INTEGER NOT NULL, at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS pattern_group ON pattern_member(fingerprint,project,revision);
CREATE INDEX IF NOT EXISTS pattern_source ON memory_source_ref(occurrence,document_id);
CREATE TABLE IF NOT EXISTS pattern_review(
 id INTEGER PRIMARY KEY, fingerprint TEXT NOT NULL, state TEXT NOT NULL,
 occurrences TEXT NOT NULL, at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS pattern_history ON pattern_review(fingerprint,id);";

// Only live, managed user turns with a current import binding are eligible.
// Never reuse a rejected or revoked source as a new recommendation.
const ELIGIBLE: &str = "
 SELECT r.project,r.agent,r.path,r.position,r.occurrence,d.content,r.document_id,w.id,
 CASE WHEN r.agent='opencode' THEN substr(r.position,1,instr(r.position,':')-1)
      WHEN r.agent='cursor' THEN r.path ELSE sc.native_id END,
 EXISTS(SELECT 1 FROM memory_source_ref ref WHERE ref.occurrence=r.occurrence AND ref.document_id=r.document_id)
 FROM source_record r JOIN source_document d ON d.id=r.document_id AND d.project=r.project
 JOIN source_cursor c ON c.project=r.project AND c.path=r.path AND c.agent=r.agent
 JOIN workspace w ON w.path=r.project
 LEFT JOIN session_catalog sc ON sc.agent=r.agent AND sc.path=r.path AND sc.cwd=r.project
 LEFT JOIN memory m ON m.id=d.id
 WHERE r.live AND r.role='user' AND length(CAST(d.content AS BLOB))<=4096
 AND (m.state IS NULL OR m.state IN ('pending','active'))
 AND (m.valid_until IS NULL OR m.valid_until>?1)";

#[derive(Serialize, Clone)]
struct Evidence {
    project: String,
    repository: PathBuf,
    workspace: i64,
    agent: String,
    path: String,
    position: String,
    occurrence: i64,
    quote: String,
    document: i64,
    memory: Option<i64>,
    version: Option<i64>,
    #[serde(skip)]
    session: String,
    #[serde(skip)]
    kind: String,
}

#[derive(Serialize)]
struct Pattern {
    key: String,
    semantic: bool,
    group: Option<scope::Group>,
    kind: String,
    content: String,
    evidence: Vec<Evidence>,
    state: &'static str,
}
impl Pattern {
    fn ids(&self) -> Vec<i64> {
        self.evidence.iter().map(|e| e.occurrence).collect()
    }
    fn record(&self, db: &Connection, state: &str, now: i64) -> Result<()> {
        db.execute(
            "INSERT INTO pattern_review(fingerprint,state,occurrences,at) VALUES(?,?,?,?)",
            params![self.key, state, serde_json::to_string(&self.ids())?, now],
        )?;
        if self.semantic && state == "active" {
            let review = db.last_insert_rowid();
            for e in &self.evidence {
                db.execute(
                    "INSERT INTO pattern_binding VALUES(?,?)",
                    params![review, e.memory],
                )?;
            }
        }
        Ok(())
    }

    fn cluster(mut evidence: Vec<Evidence>) -> Result<Self> {
        evidence.sort_by(|a, b| a.repository.cmp(&b.repository));
        let first = &evidence[0];
        let digest = blake3::hash(&serde_json::to_vec(&evidence)?);
        Ok(Self {
            key: format!("cluster:{digest}"),
            semantic: true,
            group: None,
            kind: first.kind.clone(),
            content: first.quote.clone(),
            state: if evidence.iter().all(|e| e.memory.is_some()) {
                "pending"
            } else {
                "lead"
            },
            evidence,
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Mode {
    Legacy,
    Exact,
    Semantic,
    Verified,
}

impl Mode {
    pub(crate) fn requested(semantic: bool, verify: bool) -> Self {
        if verify {
            Self::Verified
        } else if semantic {
            Self::Semantic
        } else {
            Self::Exact
        }
    }
}

#[derive(Default)]
struct Groups(
    BTreeMap<(String, String), BTreeMap<PathBuf, Evidence>>,
    BTreeMap<i64, Vec<String>>,
);
impl Groups {
    fn add(
        &mut self,
        db: &Connection,
        repo: &Path,
        row: &rusqlite::Row<'_>,
        mode: Mode,
        now: i64,
    ) -> Result<()> {
        let path: String = row.get(2)?;
        let agent: String = row.get(1)?;
        if !catalog::managed(&agent, Path::new(&path)) {
            return Ok(());
        }
        let text: String = row.get(5)?;
        let Some(session) = row.get::<_, Option<String>>(8)? else {
            return Ok(());
        };
        if session.is_empty() {
            return Ok(());
        }
        let claims = if matches!(mode, Mode::Legacy) {
            let quotes = extract::quotes(&text);
            let Some(&first) = quotes.first() else {
                return Ok(());
            };
            let id: i64 = row.get(4)?;
            self.1
                .insert(id, quotes.into_iter().map(str::to_owned).collect());
            legacy::approved(db, row)?
                .into_iter()
                .map(|(kind, content)| (kind, content, first))
                .collect::<Vec<_>>()
        } else {
            extract::claims(&text, mode)
                .into_iter()
                .map(|(k, c, q)| (k.to_owned(), c, q))
                .collect()
        };
        for (kind, content, quote) in claims {
            let occurrence: i64 = row.get(4)?;
            let approval = if row.get::<_, bool>(9)? {
                db.prepare_cached(
                    "SELECT m.id,m.valid_from FROM memory_source_ref p
               JOIN supported_memory_v2 m ON m.id=p.memory_id
               WHERE p.occurrence=?1 AND p.document_id=?2 AND m.project=?3
                 AND m.state='active' AND m.sources>0 AND NOT m.missing_support
                 AND (m.valid_until IS NULL OR m.valid_until>?4)
                 AND m.content=?5 AND m.kind=?6 ORDER BY m.id LIMIT 1",
                )?
                .query_row(
                    params![
                        occurrence,
                        row.get::<_, i64>(6)?,
                        row.get::<_, String>(0)?,
                        now,
                        content,
                        kind
                    ],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?)),
                )
                .optional()?
            } else {
                None
            };
            // Keep one stable supporting turn per repository, even with many worktrees.
            let entry = self.0.entry((kind.clone(), content)).or_default();

            if entry.get(repo).is_some_and(|old| {
                (old.memory.is_none(), old.occurrence) <= (approval.is_none(), occurrence)
            }) {
                continue;
            }
            entry.insert(
                repo.to_owned(),
                Evidence {
                    project: row.get(0)?,
                    repository: repo.into(),
                    workspace: row.get(7)?,
                    agent: agent.clone(),
                    path: path.clone(),
                    position: row.get(3)?,
                    occurrence,
                    quote: quote.into(),
                    kind,
                    document: row.get(6)?,
                    memory: approval.map(|a| a.0),
                    version: approval.and_then(|a| a.1),
                    session: session.clone(),
                },
            );
        }
        Ok(())
    }
    fn finish(
        self,
        legacy_key: Option<&str>,
        mut singles: Option<&mut Vec<Evidence>>,
    ) -> Result<Vec<Pattern>> {
        let mut items = vec![];
        for ((kind, content), by_repo) in self.0 {
            if by_repo.len() < 2 {
                if let Some(pool) = singles.as_deref_mut() {
                    pool.extend(by_repo.into_values());
                }
                continue;
            }
            let mut seen = BTreeSet::new();
            let mut evidence: Vec<_> = by_repo.into_values().collect();
            evidence.sort_by_key(|e| e.memory.is_none());
            evidence.retain(|e| seen.insert((e.agent.clone(), e.session.clone())));
            if evidence.len() < 2 {
                continue;
            }
            // Unreviewed turns are local leads only. Once there is sufficient
            // approved support, drop all raw leads from the shared candidate.
            let ready = evidence.iter().filter(|e| e.memory.is_some()).count() >= 2;
            if ready {
                evidence.retain(|e| e.memory.is_some());
            }
            let key = if let Some(key) = legacy_key {
                if !ready || !legacy::matches(&self.1, &mut evidence, &kind, &content, key)? {
                    continue;
                }
                key.to_owned()
            } else {
                let digest = blake3::hash(&serde_json::to_vec(&(&kind, &content, &evidence))?);
                format!("exact:{digest}")
            };
            items.push(Pattern {
                key,
                semantic: false,
                group: None,
                kind,
                content,
                evidence,
                state: if ready { "pending" } else { "lead" },
            });
        }
        items.sort_by_key(|p| std::cmp::Reverse(p.evidence.len()));
        Ok(items)
    }
}

fn root(path: &str) -> Option<PathBuf> {
    let dir = Path::new(path);
    (dir.is_dir() && dir.canonicalize().is_ok_and(|p| p == dir)).then(|| catalog::repository(dir))
}

fn candidates(
    db: &Connection,
    paths: Vec<String>,
    now: i64,
    mode: Mode,
    discovery: &mut Discovery,
    scan: bool,
) -> Result<(Vec<Pattern>, Value)> {
    // Earlier versions canonicalized whole turns. Do not re-propose the
    // same source under a new key after an approval, dismissal or revocation.
    let mut old = db.prepare(
        "SELECT DISTINCT j.value FROM pattern_review p,
        json_each(p.occurrences) j WHERE instr(p.fingerprint,':')=0",
    )?;
    let pinned = old
        .query_map([], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<BTreeSet<_>>>()?;
    let paths = paths.into_iter().collect::<BTreeSet<_>>();
    ensure!(
        (2..=128).contains(&paths.len()),
        "请选择 2 至 128 个已导入的目录"
    );
    let mut groups = Groups::default();
    let mut projects = BTreeSet::new();
    let mut query = db.prepare(&format!(
        "{ELIGIBLE} AND r.project=?2 ORDER BY r.occurrence DESC LIMIT 5000"
    ))?;
    let mut valid = db.prepare(
        "SELECT 1 FROM workspace w JOIN source_cursor c ON c.project=w.path WHERE w.path=?",
    )?;
    for path in paths {
        ensure!(valid.exists([&path])?, "请先导入所选目录的会话");
        let repo = root(&path).ok_or_else(|| anyhow::anyhow!("工作目录已变化，请重新扫描"))?;
        let mut rows = query.query(params![now, path])?;
        while let Some(row) = rows.next()? {
            if !pinned.contains(&row.get::<_, i64>(4)?) {
                groups.add(db, &repo, row, mode, now)?;
            }
        }
        projects.insert(repo);
    }
    ensure!(
        projects.len() >= 2,
        "请至少选择两个不同项目，同一仓库的工作目录只算一个项目"
    );
    let mut pool = Vec::new();
    let mut items = groups.finish(None, (!matches!(mode, Mode::Exact)).then_some(&mut pool))?;
    let info = match mode {
        Mode::Verified => discovery.verification.review(db, pool, scan, &mut items)?,
        Mode::Semantic => {
            discovery.extend(db, pool, scan, &mut items)?;
            json!(&discovery)
        }
        _ => Value::Null,
    };
    Ok((items, info))
}

// Replay only the pinned occurrences. A replacement, missing repository or
// loss of a single cited turn invalidates that exact approval.
fn saved(db: &Connection, now: i64) -> Result<Vec<Pattern>> {
    replay(db, now, None)
}

// Restrict service-side verification to the exact legacy approval being
// delivered. Do not replay unrelated projects or invoke a model.
pub(crate) fn legacy_available(db: &Connection, now: i64, review: i64) -> Result<bool> {
    Ok(!replay(db, now, Some(review))?.is_empty())
}

fn replay(db: &Connection, now: i64, review: Option<i64>) -> Result<Vec<Pattern>> {
    let mut reviews = db.prepare(
        "SELECT fingerprint,occurrences,id FROM pattern_review
         WHERE id IN (SELECT max(id) FROM pattern_review GROUP BY fingerprint)
         AND (?1 IS NULL OR id=?1) AND state='active' ORDER BY id DESC",
    )?;
    let mut query = db.prepare(&format!(
        "{ELIGIBLE} AND r.occurrence IN (SELECT value FROM json_each(?2))"
    ))?;
    let mut rows = reviews.query([review])?;
    let mut items = vec![];
    while let Some(review) = rows.next()? {
        let key: String = review.get(0)?;
        let mode = if key.starts_with("cluster:") {
            Mode::Semantic
        } else if key.starts_with("exact:") {
            Mode::Exact
        } else {
            Mode::Legacy
        };
        let mut pinned = query.query(params![now, review.get::<_, String>(1)?])?;
        let mut groups = Groups::default();
        while let Some(row) = pinned.next()? {
            if let Some(repo) = root(&row.get::<_, String>(0)?) {
                groups.add(
                    db,
                    &repo,
                    row,
                    if matches!(mode, Mode::Legacy) {
                        Mode::Legacy
                    } else {
                        Mode::Verified
                    },
                    now,
                )?;
            }
        }
        // Replay the exact per-project approvals. No model or cache is
        // involved, even after a restart, a port change or new imports.
        let item = if matches!(mode, Mode::Semantic) {
            let mut q = db.prepare_cached("SELECT memory FROM pattern_binding WHERE review=?")?;
            let ids = q
                .query_map([review.get::<_, i64>(2)?], |r| r.get(0))?
                .collect::<rusqlite::Result<BTreeSet<i64>>>()?;
            let members: Vec<_> = groups
                .0
                .into_values()
                .flat_map(|by_repo| by_repo.into_values())
                .filter(|e| e.memory.is_some_and(|id| ids.contains(&id)))
                .collect();
            (members.len() >= 2 && members.len() == ids.len())
                .then(|| Pattern::cluster(members))
                .transpose()?
        } else {
            groups
                .finish(matches!(mode, Mode::Legacy).then_some(key.as_str()), None)?
                .into_iter()
                .find(|p| p.key == key)
        };
        if let Some(mut item) = item.filter(|p| p.key == key && p.state == "pending") {
            item.state = "active";
            item.group = scope::load(db, &item.key)?;
            items.push(item);
        }
    }
    Ok(items)
}

impl Workbench {
    pub(crate) fn confirm_pattern_source(
        &mut self,
        paths: Vec<String>,
        key: String,
        occurrence: i64,
        mode: Mode,
        now: i64,
    ) -> Result<Value> {
        self.session_batch.idle()?;
        let db = &mut self.library.db;
        catalog::ensure_schema(db)?;
        db.execute_batch(SCHEMA)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let item = candidates(&tx, paths.clone(), now, mode, &mut self.discovery, false)?
            .0
            .into_iter()
            .find(|p| p.key == key && p.state == "lead")
            .ok_or_else(|| anyhow::anyhow!("线索已变化，请重新核对"))?;
        ensure!(
            !tx.prepare("SELECT 1 FROM pattern_review WHERE fingerprint=?")?
                .exists([&key])?,
            "这条线索已处理"
        );
        let e = item
            .evidence
            .iter()
            .find(|e| e.occurrence == occurrence && e.memory.is_none())
            .ok_or_else(|| anyhow::anyhow!("请核对项目和来源"))?;
        memora_memory::store::confirm_project_summary(
            &tx,
            &e.project,
            e.document,
            e.occurrence,
            e.quote.clone(),
            serde_json::from_value(json!(e.kind))?,
            now,
        )?;
        tx.commit()?;
        self.session_patterns(paths, None, mode, now)
    }

    pub(crate) fn session_patterns(
        &mut self,
        paths: Vec<String>,
        decision: Option<(String, bool, bool)>,
        mode: Mode,
        now: i64,
    ) -> Result<Value> {
        self.session_batch.idle()?;
        let db = &mut self.library.db;
        catalog::ensure_schema(db)?;
        db.execute_batch(SCHEMA)?;
        let tx = db.transaction_with_behavior(if decision.is_some() {
            TransactionBehavior::Immediate
        } else {
            TransactionBehavior::Deferred
        })?;
        let (mut items, discovery) = candidates(
            &tx,
            paths,
            now,
            mode,
            &mut self.discovery,
            decision.is_none(),
        )?;
        let mut applied = false;
        for item in &mut items {
            let state: Option<String> = tx.query_row(
                "SELECT (SELECT state FROM pattern_review WHERE fingerprint=? ORDER BY id DESC LIMIT 1)",
                [&item.key],
                |r| r.get(0),
            )?;
            if let Some((key, approve, grouped)) = &decision
                && key == &item.key
            {
                ensure!(
                    !approve || item.state == "pending",
                    "须先在至少两个项目分别采纳这条经验"
                );
                ensure!(state.is_none(), "该候选已审核，请刷新");
                item.state = if *approve { "active" } else { "rejected" };
                item.record(&tx, item.state, now)?;
                if *approve && *grouped {
                    for e in &item.evidence {
                        scope::record(
                            &tx,
                            &item.key,
                            e.repository
                                .to_str()
                                .ok_or_else(|| anyhow::anyhow!("无效路径"))?,
                            true,
                            now,
                        )?;
                    }
                    item.group = scope::load(&tx, &item.key)?;
                }
                applied = true;
            } else if let Some(s) = state {
                item.group = scope::load(&tx, &item.key)?;
                item.state = if s == "active" { "active" } else { "rejected" };
            }
        }
        ensure!(decision.is_none() || applied, "候选证据已变化，请重新提炼");
        tx.commit()?;
        items.retain(|p| p.state != "rejected");
        Ok(json!({"items":items,"discovery":discovery}))
    }

    pub(crate) fn saved_patterns(&mut self, revoke: Option<String>, now: i64) -> Result<Value> {
        let db = &mut self.library.db;
        catalog::ensure_schema(db)?;
        db.execute_batch(SCHEMA)?;
        let tx = db.transaction_with_behavior(if revoke.is_some() {
            TransactionBehavior::Immediate
        } else {
            TransactionBehavior::Deferred
        })?;
        let mut items = saved(&tx, now)?;
        tx.execute_batch(crate::shared::SCHEMA)?;
        // Management only. Never put these placeholders in saved(), which
        // also authorizes new grants and membership changes.
        legacy::include_suspended(&tx, &mut items)?;
        if let Some(key) = revoke {
            let index = items
                .iter()
                .position(|p| p.key == key)
                .ok_or_else(|| anyhow::anyhow!("记忆已失效，请刷新"))?;
            items.remove(index).record(&tx, "revoked", now)?;
        }
        let grants = grant::list(&tx, &items)?;
        let projects = scope::projects(&tx)?;
        tx.commit()?;
        Ok(json!({"items":items,"projects":projects,"grants":grants}))
    }
}
