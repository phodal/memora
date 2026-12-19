mod behavior;
mod bilingual;
mod dispatch;
mod documents;
mod expand;
mod first;
mod focus;
mod frames;
#[cfg(feature = "local-model")]
mod frontier;
mod heading;
mod importers;
mod language;
mod literal;
#[cfg(feature = "local-model")]
mod matrix;
#[cfg(feature = "local-model")]
pub use matrix::VectorCache;
mod recall;
#[cfg(feature = "local-model")]
mod refine;
mod related;
mod routing;
mod source;
mod substring;
use super::{CodeIndex, digest, read};
use anyhow::{Result, ensure};
pub use dispatch::Dispatch;
use expand::Intent;
use first::Goal;
use rusqlite::params;
use serde::Serialize;
use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
};

#[derive(Serialize, Clone, Debug)]
pub struct Location {
    pub path: String,
    pub name: String,
    pub kind: String,
    pub start: usize,
    pub end: usize,
    /// Line in the caller, for adjacent definitions only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
}
#[derive(Serialize, Clone, Debug)]
pub struct Expansion {
    pub path: String,
    pub name: String,
    pub call_line: usize,
    pub resolution: String,
    pub confidence: f32,
    pub direction: &'static str,
}

#[derive(Serialize, Clone, Debug)]
pub struct Hit {
    #[serde(flatten)]
    pub location: Location,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    pub snippet: String,
    pub snippet_start: usize,
    pub snippet_end: usize,
    pub calls: Vec<String>,
    pub callers: Vec<Location>,
    pub callees: Vec<Location>,
    pub expanded_from: Option<Expansion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub imported_from: Option<Dependency>,
    /// Reason this implementation was preferred before optional model ranking.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub implementation_basis: Option<&'static str>,
    pub identifier: Option<String>,
    pub lexical_rank: Option<usize>,
    pub similarity: Option<f32>,
    pub references: Vec<Reference>,
}
#[derive(Serialize, Debug)]
pub struct Results {
    pub hits: Vec<Hit>,
    pub literal_only: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dispatches: Vec<Dispatch>,
    pub semantic: bool,
    pub offline: bool,
    pub stale: Vec<String>,
    #[serde(skip)]
    project: String,
    #[serde(skip)]
    pub(super) checked: HashMap<String, Option<String>>,
    #[serde(skip)]
    pub(super) ranked_symbols: Vec<i64>,
}

/// A reference found in a local message, not proof the code is unchanged since that message.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Reference {
    pub line: usize,
    pub occurrence: i64,
}
pub struct Hint {
    pub occurrence: i64,
    pub path: String,
    pub line: usize,
    pub weight: f32,
}

fn han(c: char) -> bool {
    ('\u{3400}'..='\u{9fff}').contains(&c)
}
pub(crate) fn terms(s: &str) -> String {
    let mut out = String::new();
    let mut prev = None;
    for c in s.chars() {
        if han(c) {
            out.push(' ');
            if let Some(p) = prev.filter(|&p| han(p)) {
                out.push(p);
            }
            out.push(c);
            out.push(' ');
        } else if c.is_alphanumeric() {
            if c.is_uppercase() && prev.is_some_and(char::is_lowercase) {
                out.push(' ');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(' ');
        }
        prev = Some(c);
    }
    out
}
fn query(task: &str) -> String {
    terms(task)
        .split_whitespace()
        .filter(|t| {
            t.len() > 1
                && !matches!(
                    *t,
                    "how"
                        | "the"
                        | "does"
                        | "for"
                        | "an"
                        | "to"
                        | "where"
                        | "are"
                        | "from"
                        | "this"
                        | "why"
                        | "in"
                        | "is"
                        | "and"
                        | "of"
                        | "when"
                        | "on"
                        | "with"
                        | "which"
                        | "在哪里"
                        | "哪里"
                        | "如何"
                        | "什么"
                        | "为什么"
                        | "一个"
                        | "没有"
                )
        })
        .take(64)
        .map(|s| format!("\"{s}\""))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(" OR ")
}

#[derive(Default)]
struct Candidate {
    file: Option<i64>,
    focus: f32,
    score: f32,
    link_score: f32,
    route_score: f32,
    endpoint: bool,
    action: Option<f32>,
    /// Semantic similarity of the described test or starting point.
    anchor: Option<f32>,
    via: Option<Expansion>,
    lexical: Option<usize>,
    passage: Option<usize>,
    purpose: f32,
    /// Passage rank of a more specific phrase inside the query.
    anchor_rank: Option<usize>,
    literal: usize,
    named: bool,
    imported_from: Option<Dependency>,
    lexical_chunk: Option<i64>,
    semantic_chunk: Option<i64>,
    similarity: Option<f32>,
    exact: bool,
    site: bool,
    identifier: Option<String>,
    identifier_score: f32,
    boost: f32,
    references: Vec<Reference>,
}

type Scores = HashMap<i64, Candidate>;
#[cfg(feature = "local-model")]
fn merge_score(scores: &mut Scores, symbol: i64, chunk: Option<i64>, sim: f32) {
    let candidate = scores.entry(symbol).or_default();
    if candidate.similarity.is_none_or(|best| {
        sim > best
            || (sim == best
                && chunk.is_some_and(|id| candidate.semantic_chunk.is_none_or(|old| id < old)))
    }) {
        candidate.similarity = Some(sim);
        candidate.semantic_chunk = chunk;
    }
}

#[cfg(feature = "local-model")]
type Pending<'a> = std::thread::ScopedJoinHandle<'a, Result<memora_model::Unit>>;

#[cfg(feature = "local-model")]
fn prompt(task: &str) -> String {
    let compact = focus::Focus::parse(task).map(|f| f.dense());
    let task = compact.as_deref().unwrap_or(task);
    format!(
        "Instruct: Given a programming question, retrieve the source code that implements the requested behavior.\nQuery: {task}"
    )
}

impl CodeIndex<'_> {
    // Pre-migration databases remain searchable until the first refresh.
    fn automatic(&self) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='code_scope')",
            [],
            |r| r.get::<_, bool>(0),
        )? && self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM code_scope WHERE project=?)",
            [self.project],
            |r| r.get::<_, bool>(0),
        )?)
    }

    fn request_bodies(&self, requests: &[i64]) -> Result<()> {
        if !self.db.is_autocommit() || self.db.is_readonly(rusqlite::MAIN_DB)? {
            return Ok(());
        }
        // Use a very short busy timeout without replacing the host connection's
        // foreground busy handler. Never create a database or record the query.
        // Reuse one writer per thread so hybrid queries do not reopen SQLite.
        const SQL: &str = "WITH current AS (SELECT id FROM code_scope WHERE project=?2)
             UPDATE code_ref SET wanted=1
             WHERE id IN (SELECT value FROM json_each(?1)
                LIMIT max(0,256-(SELECT count(*) FROM code_ref
                    WHERE scope=(SELECT id FROM current) AND wanted=1)))
               AND scope=(SELECT id FROM current) AND wanted=0
               AND EXISTS (SELECT 1 FROM code_vector v WHERE v.id=code_ref.input AND v.vector IS NULL)";
        let payload = serde_json::to_string(requests)?;
        if let Some(path) = self.db.path().filter(|p| !p.is_empty()) {
            thread_local! {
                static WRITER: std::cell::RefCell<Option<(String, rusqlite::Connection)>> =
                    const { std::cell::RefCell::new(None) };
            }
            WRITER.with(|slot| {
                let mut slot = slot.borrow_mut();
                if slot.as_ref().is_none_or(|(cached, _)| cached != path) {
                    let writer = rusqlite::Connection::open_with_flags(
                        path,
                        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
                    )?;
                    writer.busy_timeout(std::time::Duration::from_millis(15))?;
                    *slot = Some((path.to_owned(), writer));
                }
                slot.as_ref()
                    .unwrap()
                    .1
                    .execute(SQL, params![payload, self.project])?;
                Ok(())
            })
        } else {
            self.db.execute(SQL, params![payload, self.project])?;
            Ok(())
        }
    }

    #[cfg(feature = "local-model")]
    fn semantic(
        &self,
        task: &str,
        goal: &Goal,
        scores: &mut Scores,
        automatic: bool,
        pending: Option<Pending<'_>>,
    ) -> Result<Option<(memora_model::Unit, f32)>> {
        use memora_model::{self as embedding, Settings};
        let mut timer = crate::IndexTimer::start();
        // Sorting here also sorts the vector BLOBs during the existence probe.
        // Resolve equal scores explicitly so a different query plan is harmless.
        let manual = "SELECT s.id,c.vector,c.id FROM code_chunk c
             JOIN code_symbol s ON s.id=c.symbol JOIN code_file f ON s.file=f.id
             WHERE f.project=?1 AND c.model=?2 AND c.vector IS NOT NULL";
        let brief = "SELECT r.symbol,v.vector,NULL FROM code_ref r
             JOIN code_vector v ON v.id=r.input
             WHERE r.scope=(SELECT id FROM code_scope WHERE project=?1)
               AND r.symbol IS NOT NULL AND v.vector IS NOT NULL";
        let body = "SELECT c.symbol,v.vector,c.id FROM code_ref r
             CROSS JOIN code_vector v ON v.id=r.input CROSS JOIN code_chunk c ON c.id=r.chunk
             WHERE r.scope=(SELECT id FROM code_scope WHERE project=?1)
               AND r.chunk IS NOT NULL AND v.vector IS NOT NULL";
        let sql = if automatic && self.refine {
            format!("{brief} UNION ALL {manual}")
        } else if automatic {
            format!("{brief} UNION ALL {body} UNION ALL {manual}")
        } else {
            manual.into()
        };
        let mut stmt = self.db.prepare(&sql)?;
        let args = params![self.project, embedding::MODEL];
        if memora_storage::sensitive(task) || !stmt.exists(args)? {
            return Ok(None);
        }
        timer.lap("dense.probe", 1);
        let q = if let Some(worker) = pending {
            let unit = worker
                .join()
                .map_err(|_| anyhow::anyhow!("query encoder stopped"))??;
            timer.lap("dense.wait", 1);
            unit
        } else {
            let port = Settings::read(self.db)?.embedding;
            let text = prompt(task);
            let unit = match self.encoder {
                Some(encode) => encode(port, &text)?,
                None => embedding::encode(&embedding::client(5), port, &[&text])?.remove(0),
            };
            timer.lap("dense.encode", 1);
            unit
        };
        let mut briefs = 0;
        let matrix_used = automatic
            && self
                .cache
                .and_then(|cache| cache.scan(self, &q, scores))
                .inspect(|&n| briefs = n)
                .is_some();
        if matrix_used {
            // Explicit full vectors without a content fingerprint stay local
            // to the project and are never put in the shared matrix.
            stmt = self.db.prepare(manual)?;
        }
        let mut rows = stmt.query(args)?;
        while let Some(r) = rows.next()? {
            briefs += usize::from(matches!(r.get_ref(2)?, rusqlite::types::ValueRef::Null));
            if let Some(s) = q.similarity(r.get_ref(1)?.as_blob()?)
                && s >= 0.3
            {
                merge_score(scores, r.get(0)?, r.get(2)?, s);
            }
        }
        drop(rows);
        drop(stmt);
        let has_action = goal.action.is_some();
        let has_anchor = goal.anchor.is_some();
        if has_action || has_anchor {
            let port = Settings::read(self.db)?.embedding;
            let mut prompts = Vec::new();
            if let Some(action) = goal.action {
                prompts.push(prompt(action));
            }
            if let Some(anchor) = goal.anchor {
                prompts.push(prompt(anchor));
            }
            let texts = prompts.iter().map(String::as_str).collect::<Vec<_>>();
            let extras = match self.encoder {
                Some(encode) => texts
                    .iter()
                    .map(|text| encode(port, text))
                    .collect::<Result<Vec<_>>>()?,
                None => embedding::encode(&embedding::client(5), port, &texts)?,
            };
            // Action and anchor similarities stay on the full vector set. When the
            // resident matrix already holds that set, score it in memory and only
            // stream the project-local manual vectors that the matrix excludes.
            let action = has_action.then(|| &extras[0]);
            let anchor = has_anchor.then(|| &extras[usize::from(has_action)]);
            let matrix_scored = matrix_used
                && self
                    .cache
                    .is_some_and(|cache| cache.score_goals(self, action, anchor, scores).is_some());
            let extra_sql = if matrix_scored { manual } else { sql.as_str() };
            let mut extra_stmt = self.db.prepare(extra_sql)?;
            let mut extra_rows = extra_stmt.query(args)?;
            while let Some(r) = extra_rows.next()? {
                let blob = r.get_ref(1)?.as_blob()?;
                let candidate = scores.entry(r.get(0)?).or_default();
                let mut index = 0;
                if has_action {
                    if let Some(score) = extras[index].similarity(blob) {
                        candidate.action = Some(candidate.action.unwrap_or(-1.).max(score));
                    }
                    index += 1;
                }
                if has_anchor && let Some(score) = extras[index].similarity(blob) {
                    candidate.anchor = Some(candidate.anchor.unwrap_or(-1.).max(score));
                }
            }
        }
        timer.lap("dense.scan", scores.len());
        // A nearest neighbour among the first few scheduled files is weak
        // evidence. Let semantic votes grow with coverage while preserving
        // the full-project lexical ranking and graph during the initial build.
        let weight = if automatic {
            let total = self.db.query_row(
                "SELECT count(*) FROM code_file f JOIN code_symbol s ON s.file=f.id
                    WHERE f.project=?1",
                [self.project],
                |row| row.get::<_, i64>(0),
            )? as usize;
            if briefs < total && !self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM code_chunk c JOIN code_symbol s ON s.id=c.symbol
                    JOIN code_file f ON f.id=s.file WHERE f.project=?1 AND c.model=?2 AND c.vector IS NOT NULL)",
                args, |row| row.get::<_,bool>(0))? {
                briefs as f32 / total as f32
            } else { 1. }
        } else {
            1.
        };
        timer.lap("dense.coverage", briefs);
        Ok(Some((q, weight)))
    }

    // Preserve identifier spelling before camel-case segmentation. A module
    // or definition named in a question is stronger evidence than a body mention.
    fn identifiers(&self, task: &str, scores: &mut Scores) -> Result<()> {
        let mixed = task.chars().any(han);
        let tokens = task
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|w| {
                w.len() >= 3
                    && (mixed
                        || w.contains('_')
                        || w.chars().skip(1).any(|c| c.is_ascii_uppercase()))
            })
            .take(12)
            .map(|s| s.to_ascii_lowercase())
            .collect::<BTreeSet<_>>();
        let mut stems = BTreeSet::new();
        if !scores.values().any(|c| c.exact)
            && let Some(focus) = focus::Focus::parse(task)
        {
            focus.retrieve(self, scores)?;
            stems = focus.stems();
        }
        if tokens.is_empty() && stems.is_empty() {
            return Ok(());
        }
        // Tokens are ASCII. Probe a case-insensitive name index rather than
        // transferring and folding every definition in the project.
        let mut stmt = self.db.prepare_cached(
            "SELECT s.id,s.name FROM code_symbol s CROSS JOIN code_file f ON s.file=f.id
             WHERE s.name COLLATE NOCASE IN (SELECT value FROM json_each(?1))
             AND f.project=?2 AND s.kind IN ('function','type','enum','interface','macro')",
        )?;
        let mut rows = stmt.query(params![serde_json::to_string(&tokens)?, self.project])?;
        let mut counts = HashMap::new();
        while let Some(r) = rows.next()? {
            let name = r.get_ref(1)?.as_str()?.to_ascii_lowercase();
            let c = scores.entry(r.get(0)?).or_default();
            *counts.entry(name.clone()).or_insert(0usize) += 1;
            c.identifier = Some(name);
            c.identifier_score = 1.25;
        }
        // Reuse the file scan for heading terms. Include a bounded number
        // of definitions even if the original body drowned out the heading.
        let mut files = self
            .db
            .prepare_cached("SELECT id,path FROM code_file WHERE project=? ORDER BY path")?;
        let mut defs = self.db.prepare_cached("SELECT id FROM code_symbol WHERE file=? AND kind IN ('function','type','enum','interface','macro')")?;
        let mut seeds = self
            .db
            .prepare_cached("SELECT id FROM code_symbol WHERE file=? ORDER BY id LIMIT 8")?;
        let mut rows = files.query([self.project])?;
        let mut budget = 8;
        while let Some(row) = rows.next()? {
            let Some(stem) = Path::new(row.get_ref(1)?.as_str()?)
                .file_stem()
                .and_then(|s| s.to_str())
            else {
                continue;
            };
            let lower = stem.to_ascii_lowercase();
            if budget > 0 && stems.contains(&lower) {
                budget -= 1;
                for id in seeds.query_map([row.get::<_, i64>(0)?], |r| r.get::<_, i64>(0))? {
                    scores.entry(id?).or_default().focus += 1.5;
                }
            }
            if tokens.contains(&lower) {
                for id in defs.query_map([row.get::<_, i64>(0)?], |r| r.get::<_, i64>(0))? {
                    if let Some(c) = scores.get_mut(&id?)
                        && c.identifier_score != 1.25
                    {
                        c.identifier = Some(stem.to_string());
                        c.identifier_score = 0.55;
                    }
                }
            }
        }
        // Repeated names provide weaker module clues than unique identifiers.
        if counts.is_empty() {
            return Ok(());
        }
        for c in scores.values_mut() {
            if c.identifier_score == 1.25
                && let Some(n) = c.identifier.as_ref().and_then(|s| counts.get(s))
            {
                if self.modules {
                    c.identifier_score /= (*n as f32).sqrt();
                } else if *n == 1 {
                    c.identifier_score += 0.5;
                }
            }
        }
        Ok(())
    }

    /// A bare, unambiguous definition already outranks dense candidates.
    /// Never decide visibility here. The ordinary lexical path still checks
    /// Git, digests, imports and neighbors before we accept its first hit.
    #[cfg(feature = "local-model")]
    fn unique_definition(&self, task: &str) -> Result<Option<String>> {
        if !literal::identifier(task) || !self.has_index()? {
            return Ok(None);
        }
        let mut stmt = self.db.prepare_cached(
            "SELECT f.path FROM code_symbol s CROSS JOIN code_file f ON f.id=s.file
             WHERE s.name=?1 AND f.project=?2 LIMIT 2",
        )?;
        let mut rows = stmt.query(params![task, self.project])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let path: String = row.get(0)?;
        Ok((!generated(&path) && rows.next()?.is_none()).then_some(path))
    }

    pub fn search(
        &self,
        task: &str,
        limit: usize,
        semantic: bool,
        hints: &[Hint],
    ) -> Result<Results> {
        let task = task.trim();
        ensure!(
            !task.is_empty() && task.len() <= 4096 && (1..=50).contains(&limit),
            "expected a query (1..4096 bytes) and limit 1..50"
        );
        #[cfg(feature = "local-model")]
        if semantic
            && hints.is_empty()
            && !self.modules
            && !self.refine
            && let Some(path) = self.unique_definition(task)?
        {
            let lexical = self.search_inner(task, limit, false, hints, None, None)?;
            if lexical.hits.first().is_some_and(|hit| {
                hit.location.path == path && hit.location.name.rsplit("::").next() == Some(task)
            }) {
                return Ok(lexical);
            }
        }
        // Overlap only the query embedding with Git and full-text retrieval.
        // SQLite stays on the caller, and all results still pass live checks.
        #[cfg(feature = "local-model")]
        if let Some(encode) = self.encoder
            && semantic
            && !memora_storage::sensitive(task)
            && self.has_index()?
            && self.automatic()?
            && self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM code_ref r JOIN code_vector v ON v.id=r.input
                WHERE r.scope=(SELECT id FROM code_scope WHERE project=?)
                AND r.symbol IS NOT NULL AND v.vector IS NOT NULL)",
                [self.project],
                |r| r.get::<_, bool>(0),
            )?
            && let Ok(config) = memora_model::Settings::read(self.db)
        {
            let root = Path::new(self.project);
            ensure!(
                root.is_absolute() && root.canonicalize()? == root,
                "project directory changed"
            );
            return std::thread::scope(|scope| {
                let pending = std::thread::Builder::new()
                    .name("memora-code-query".into())
                    .spawn_scoped(scope, move || encode(config.embedding, &prompt(task)))
                    .ok();
                self.search_inner(task, limit, semantic, hints, None, pending)
            });
        }
        self.search_inner(
            task,
            limit,
            semantic,
            hints,
            None,
            #[cfg(feature = "local-model")]
            None,
        )
    }

    fn search_inner(
        &self,
        task: &str,
        limit: usize,
        semantic: bool,
        hints: &[Hint],
        original: Option<&Results>,
        #[cfg(feature = "local-model")] pending: Option<Pending<'_>>,
    ) -> Result<Results> {
        let mut timer = crate::IndexTimer::start();
        if !self.has_index()? {
            let paths = visible_sources(self.project, false)?;
            timer.lap("search.visible", paths.len());
            let result = literal::search(Path::new(self.project), &paths, task, limit);
            timer.lap("search.literal", paths.len());
            return result;
        }
        // Let SQLite read the vector pages directly. This hint only affects
        // this connection. Keep the caller's existing mapping if configured.
        #[cfg(all(feature = "local-model", target_pointer_width = "64"))]
        if semantic
            && self.db.is_autocommit()
            && matches!(
                self.db
                    .query_row("PRAGMA main.mmap_size", [], |r| r.get::<_, i64>(0)),
                Ok(0)
            )
        {
            let _ = self
                .db
                .query_row("PRAGMA main.mmap_size=536870912", [], |_| Ok(()));
        }
        // Git visibility and lexical scoring are independent. The database
        // stays on this thread. Do not open a source file or follow an alias
        // until Git has supplied a fresh allowlist for this request.
        let mut scores = Scores::new();
        let project = self.project;
        let (paths, q, precise) = std::thread::scope(|scope| -> Result<_> {
            let paths = std::thread::Builder::new()
                .name("memora-code-visibility".into())
                .spawn_scoped(scope, move || {
                    let mut timer = crate::IndexTimer::start();
                    let paths = visible(project)?;
                    timer.lap("search.visible", paths.len());
                    Ok::<_, anyhow::Error>(paths)
                });
            let mut exact = self.db.prepare(
                "SELECT s.id FROM code_symbol s CROSS JOIN code_file f ON s.file=f.id
             WHERE f.project=?1 AND (s.name=?2 OR s.qualified=?2)",
            )?;
            for id in exact.query_map(params![self.project, task], |r| r.get::<_, i64>(0))? {
                scores.entry(id?).or_default().exact = true;
            }
            timer.lap("search.exact", scores.len());
            let q = query(task);
            let lookup = self.document_lookup()?;
            timer.record("search.lookup", lookup.label(), 1, 0);
            if !q.is_empty() {
                // Full definitions and individual passages have separate rankings.
                for (i, id) in self.definition_ids(lookup, &q)?.into_iter().enumerate() {
                    scores.entry(id).or_default().lexical = Some(i + 1);
                }
            }
            timer.lap("search.definitions", scores.len());
            let precise = self.passages(task, &q, &mut scores)?;
            timer.lap("search.passages", scores.len());
            self.substrings(task, &mut scores)?;
            timer.lap("search.substring", scores.len());
            let paths = match paths {
                Ok(worker) => worker
                    .join()
                    .map_err(|_| anyhow::anyhow!("Git visibility check stopped"))??,
                Err(_) => visible(project)?,
            };
            timer.lap("search.visibility_wait", paths.len());
            Ok((paths, q, precise))
        })?;
        let mut verified = Verified::new(paths);
        if let Some(first) = original {
            // A ticket crosses HTTP requests. Re-read the original evidence
            // against this request's fresh Git allowlist, including neighbors.
            self.validate_branch(first, &mut verified)?;
        }
        // Locate the original definition through an explicitly imported alias.
        // Changed importers must not transfer a match to an unrelated file.
        let mut aliases = self.db.prepare(
            "SELECT DISTINCT c.target,f.path,f.digest FROM code_import i
             JOIN code_file f ON f.id=i.file JOIN code_symbol s ON s.file=i.file
             JOIN code_call c ON c.caller=s.id AND c.name=i.local AND c.receiver=''
             JOIN code_symbol t ON t.id=c.target AND t.file=i.target
             WHERE f.project=? AND i.local=? AND i.original!=i.local",
        )?;
        let mut rows = aliases.query(params![self.project, task])?;
        while let Some(r) = rows.next()? {
            if verify(
                &mut verified,
                Path::new(self.project),
                r.get_ref(1)?.as_str()?,
                r.get(2)?,
            )? {
                let candidate = scores.entry(r.get(0)?).or_default();
                candidate.identifier = Some(task.into());
                candidate.identifier_score = 2.5;
            }
        }
        timer.lap("search.aliases", scores.len());
        let mut locate = self.db.prepare(
            "SELECT s.id FROM code_symbol s JOIN code_file f ON f.id=s.file
            WHERE f.project=?1 AND (f.path=?2 OR (instr(?2,'/')=0 AND f.path=(
              SELECT min(path) FROM code_file WHERE project=?1 AND (path=?2 OR substr(path,-length(?2)-1)='/'||?2)
              HAVING count(*)=1)))
            AND ?3 BETWEEN s.first_line AND s.last_line
            ORDER BY s.last_line-s.first_line LIMIT 1",
        )?;
        for hint in hints {
            for id in locate.query_map(params![self.project, hint.path, hint.line as i64], |r| {
                r.get::<_, i64>(0)
            })? {
                let entry = scores.entry(id?).or_default();
                entry.boost = entry.boost.max(hint.weight.clamp(0., 1.));
                let reference = Reference {
                    occurrence: hint.occurrence,
                    line: hint.line,
                };
                if !entry.references.contains(&reference) {
                    entry.references.push(reference);
                }
            }
        }
        timer.lap("search.hints", hints.len());
        let intent = Intent::detect(task);
        let goal = if self.expand && hints.is_empty() && !scores.values().any(|c| c.exact) {
            Goal::parse(task, intent)
        } else {
            Goal::default()
        };
        let automatic = semantic && self.automatic()?;
        #[cfg(feature = "local-model")]
        let (vector, confidence, offline) = if semantic {
            match self.semantic(task, &goal, &mut scores, automatic, pending) {
                Ok(Some((q, w))) => (Some(q), w, false),
                Ok(None) => (None, 0., false),
                Err(_) => (None, 0., true),
            }
        } else {
            (None, 0., false)
        };
        #[cfg(feature = "local-model")]
        let semantic = vector.is_some();
        #[cfg(not(feature = "local-model"))]
        let (semantic, confidence, offline) = {
            let _ = semantic;
            (false, 0., false)
        };
        timer.lap("search.semantic", scores.len());
        self.identifiers(task, &mut scores)?;
        timer.lap("search.identifiers", scores.len());
        if self.expand {
            self.call_sites(task, &mut scores)?;
        }
        let mut dense = scores
            .iter()
            .filter_map(|(&id, c)| Some((id, c.similarity?)))
            .collect::<Vec<_>>();
        dense.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        #[cfg(feature = "local-model")]
        if automatic
            && !self.modules
            && let Some(q) = vector.as_ref()
        {
            self.diversify_by_module(q, &mut dense, &verified)?;
        }
        let ranks = dense
            .into_iter()
            .enumerate()
            .map(|(i, (id, _))| (id, i + 1))
            .collect::<HashMap<_, _>>();
        let summaries = self.modules && self.has_modules()?;
        if summaries {
            #[cfg(feature = "local-model")]
            let routes = match &vector {
                Some(q) => self.routes(q, &ranks, &mut verified)?,
                None => routing::Routes::default(),
            };
            #[cfg(not(feature = "local-model"))]
            let routes = routing::Routes::default();
            self.purposes(&q, &routes, &ranks, &mut scores)?;
        }
        timer.lap("search.routing", ranks.len());
        self.fuse(task, &mut scores, &ranks, precise, confidence)?;
        let prose = (!literal::identifier(task) || task.chars().any(han))
            && hints.is_empty()
            && !scores.values().any(|c| c.exact);
        if prose {
            self.support_enclosing_functions(&mut scores)?;
        }
        timer.lap("search.fusion", scores.len());
        if self.expand {
            self.expand_calls(&mut scores, &mut verified, intent)?;
        }
        timer.lap("search.expand", scores.len());
        let dispatches = if self.expand {
            self.dispatches(task, &mut scores, &mut verified)?
        } else {
            vec![]
        };
        let mut ranked = scores
            .iter()
            .map(|(&id, c)| (c.score + c.link_score.max(c.route_score), id))
            .collect::<Vec<_>>();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let mut preferred = None;
        let mut behavior = None;
        if self.expand {
            let compare = prose
                && semantic
                && !scores.values().any(|c| c.named)
                && !matches!(intent, Intent::Callers | Intent::Impact)
                && goal.anchor.is_none();
            self.diversify_shortlist(&mut ranked, &scores, &mut verified, compare.then_some(task))?;
            if compare && matches!(intent, Intent::General | Intent::Implementation) {
                behavior = self.prefer_behavior(task, &mut ranked, &mut verified)?;
            }
            if goal.anchor.is_some() {
                if let Some((seed, target)) = self.test_callee(&mut scores, &mut verified)? {
                    preferred = Some((target, "test_callee"));
                    first::promote(&mut ranked, seed);
                    first::promote(&mut ranked, target);
                }
            } else if goal.backend || goal.action.is_some() {
                // Reorder the shortlist only. A server request can override
                // the UI entry, but generic questions need endpoint support.
                let shortlist = ranked.iter().take(8).map(|(_, id)| (*id, &scores[id]));
                let route = shortlist.clone().find(|(_, c)| {
                    c.endpoint
                        && (c.similarity.is_some_and(|s| s >= 0.5) || (!semantic && goal.backend))
                });
                let focused = shortlist
                    .filter(|(_, c)| {
                        c.via
                            .as_ref()
                            .is_some_and(|v| v.direction == "callee" && v.confidence >= 0.6)
                    })
                    .filter(|(_, c)| c.action.unwrap_or(0.) >= 0.55)
                    .max_by(|(_, a), (_, b)| a.action.unwrap().total_cmp(&b.action.unwrap()));
                if let Some((target, _)) = route.or(focused) {
                    preferred = Some((
                        target,
                        if route.is_some() {
                            "dispatch"
                        } else {
                            "action_callee"
                        },
                    ));
                    first::promote(&mut ranked, target);
                }
            }
        }
        // A quoted type or a strong passage can outweigh the soft path bonus.
        // Keep the best definition from the requested file first. The ordinary
        // result loop still rejects hidden and stale definitions.
        if prose
            && preferred.is_none()
            && let Some(&(_, id)) = ranked.iter().find(|(_, id)| scores[id].named)
        {
            first::promote(&mut ranked, id);
        }
        // Keep explicit file requests, hints and promoted call pairs together.
        if prose && preferred.is_none() && !scores.values().any(|c| c.named) {
            if self.expand {
                self.traceback(task, &mut ranked, &mut scores, &mut verified)?;
            }
            if self.expand && !matches!(intent, Intent::Callers | Intent::Impact) {
                self.heading_types(task, &mut ranked, &mut scores, &mut verified)?;
            }
            if self.expand
                && limit > 1
                && matches!(intent, Intent::General | Intent::Implementation)
            {
                self.pair_declaration(&mut ranked, &mut scores, &mut verified)?;
                if limit >= 4 {
                    self.related_implementation(task, &mut ranked, &mut scores, &mut verified)?;
                }
            }
            recall::reserve_files(&mut ranked, &scores, limit);
            if self.expand
                && limit >= 5
                && self.shared_type(task, &mut ranked, &mut scores, &mut verified)?
            {
                recall::reserve_files(&mut ranked, &scores, limit);
            }
        }
        let mut stmt = self.db.prepare(
            "SELECT f.path,s.qualified,s.kind,s.first_line,s.last_line,f.digest,s.calls
            FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=? AND s.id=?",
        )?;
        #[cfg(feature = "local-model")]
        let refine =
            automatic && semantic && self.refine && !ranked.iter().any(|(_, id)| scores[id].exact);
        #[cfg(not(feature = "local-model"))]
        let refine = false;
        let width = if refine { limit.max(48) } else { limit };
        let demand = if refine {
            "(SELECT r.id FROM code_ref r WHERE r.chunk=c.id AND r.input IS NOT NULL AND c.vector IS NULL)"
        } else if automatic && semantic {
            "(SELECT r.id FROM code_ref r JOIN code_vector v ON v.id=r.input
               WHERE r.chunk=c.id AND r.wanted=0 AND v.vector IS NULL AND c.vector IS NULL)"
        } else {
            "NULL"
        };
        let mut passage = self.db.prepare(&format!(
            "SELECT first_line,last_line,body,{demand} FROM code_chunk c WHERE symbol=?1
            ORDER BY (?2 BETWEEN first_line AND last_line) DESC,(id=?3) DESC, id LIMIT 1"
        ))?;
        let mut requests = Vec::new();
        let mut refs = Vec::new();
        let root = Path::new(self.project);
        let mut hits = Vec::new();
        let ranked_symbols = if self.trace_ranks {
            ranked.iter().map(|&(_, id)| id).collect()
        } else {
            Vec::new()
        };
        for (_, id) in ranked {
            let mut rows = stmt.query(params![self.project, id])?;
            let Some(row) = rows.next()? else { continue };
            let location = location(row)?;
            if !verify(&mut verified, root, &location.path, row.get(5)?)? {
                continue;
            }
            // Fusion always retains the original copy of a duplicate.
            // Preserve its position in both file votes without fetching the
            // passage, summary and graph neighborhood a second time.
            if let Some(hit) = original.and_then(|r| {
                r.hits.iter().find(|h| {
                    h.location.path == location.path
                        && h.location.start == location.start
                        && h.location.name == location.name
                })
            }) {
                hits.push(hit.clone());
                if hits.len() == width {
                    break;
                }
                continue;
            }
            let mut incoming = Vec::new();
            let mut outgoing = Vec::new();
            for link in self.neighbors(id, &mut verified, &scores, intent)? {
                let group = if link.incoming {
                    &mut incoming
                } else {
                    &mut outgoing
                };
                if group.len() < 8 {
                    group.push(link.loc);
                }
            }
            let branch_line = dispatches
                .iter()
                .find(|p| {
                    p.dispatcher.path == location.path
                        && p.dispatcher.start == location.start
                        && p.dispatcher.name == location.name
                })
                .map(|p| p.branch_line as i64);
            let c = scores.get_mut(&id).unwrap();
            let focus = c
                .references
                .first()
                .map(|r| r.line as i64)
                .or(branch_line)
                .or_else(|| {
                    c.via
                        .as_ref()
                        .filter(|via| via.direction == "caller" && (c.exact || c.lexical.is_none()))
                        .map(|via| via.call_line as i64)
                });
            let best = if c.exact {
                None
            } else if c.literal > 0
                || c.anchor_rank.is_some()
                || c.lexical <= ranks.get(&id).copied()
            {
                c.lexical_chunk.or(c.semantic_chunk)
            } else {
                c.semantic_chunk.or(c.lexical_chunk)
            };
            let (start, end, snippet, request) =
                passage.query_row(params![id, focus, best], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get(2)?,
                        r.get::<_, Option<i64>>(3)?,
                    ))
                })?;
            if refine {
                refs.push(request);
            } else if hits.len() < 8
                && let Some(id) = request
            {
                requests.push(id);
            }
            hits.push(Hit {
                location,
                purpose: if summaries { self.synopsis(id)? } else { None },
                snippet,
                snippet_start: start as usize,
                snippet_end: end as usize,
                calls: serde_json::from_str(&row.get::<_, String>(6)?)?,
                callers: incoming,
                callees: outgoing,
                expanded_from: c.via.take(),
                imported_from: c.imported_from.take(),
                implementation_basis: preferred
                    .or(behavior.map(|id| (id, "behavior")))
                    .filter(|(target, _)| *target == id)
                    .map(|(_, basis)| basis),
                identifier: c.identifier.take(),
                lexical_rank: c.lexical,
                similarity: c.similarity,
                references: std::mem::take(&mut c.references),
            });
            if hits.len() == width {
                break;
            }
        }
        timer.lap("search.results", hits.len());
        #[cfg(feature = "local-model")]
        if refine && let Some(q) = &vector {
            let _ = self.refine_hits(&mut hits, &refs, q);
            hits.truncate(limit);
            let allowed = visible(self.project)?
                .into_iter()
                .collect::<std::collections::HashSet<_>>();
            for (path, hash) in &verified.checked {
                if let Some(hash) = hash {
                    ensure!(
                        allowed.contains(path)
                            && read(root, path)?.is_some_and(|src| digest(&src) == *hash),
                        "source changed during refinement"
                    );
                }
            }
        }
        if !requests.is_empty() {
            // Inference and its scheduling must never block the foreground.
            let _ = self.request_bodies(&requests);
        }
        timer.lap("search.request", requests.len());
        if !scores.values().any(|c| c.exact) {
            self.add_documents(task, limit, &mut verified, &mut hits)?;
        }
        if self.expand
            && prose
            && preferred.is_none()
            && !scores.values().any(|c| c.named)
            && matches!(intent, Intent::General | Intent::Implementation)
            && let Some(hit) = self.default_assignment(task, &mut verified)?
        {
            hits.insert(0, hit);
            hits.truncate(limit);
        }
        let mut stale = verified
            .checked
            .iter()
            .filter(|(_, valid)| valid.is_none())
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>();
        stale.sort();
        Ok(Results {
            hits,
            literal_only: false,
            dispatches,
            semantic,
            offline,
            stale,
            project: self.project.to_owned(),
            checked: verified.checked,
            ranked_symbols,
        })
    }
}

fn location(r: &rusqlite::Row) -> rusqlite::Result<Location> {
    Ok(Location {
        path: r.get(0)?,
        name: r.get(1)?,
        kind: r.get(2)?,
        start: r.get::<_, i64>(3)? as usize,
        end: r.get::<_, i64>(4)? as usize,
        call_line: None,
        resolution: None,
        confidence: None,
    })
}

fn generated(path: &str) -> bool {
    path.split('/')
        .any(|p| matches!(p, "generated" | "__generated__"))
}

// Include tracked manifest paths as graph evidence only. Read and verify
// a manifest on demand, never return it as a literal search result.
fn visible(project: &str) -> Result<Vec<String>> {
    visible_sources(project, true)
}

fn visible_sources(project: &str, manifests: bool) -> Result<Vec<String>> {
    let root = Path::new(project);
    ensure!(
        root.is_absolute() && root.canonicalize()? == root,
        "project directory changed"
    );
    Ok(crate::tree::visible(root, manifests)?
        .map(|(paths, _)| paths)
        .unwrap_or_default())
}

struct Verified {
    allowed: std::collections::HashSet<String>,
    checked: HashMap<String, Option<String>>,
}

impl Verified {
    fn new(paths: Vec<String>) -> Self {
        Self {
            allowed: paths.into_iter().collect(),
            checked: HashMap::new(),
        }
    }
}

// Check the working tree once per file. Stale rows must not supply coordinates,
// previews or incoming calls. The index itself is refreshed explicitly.
fn verify(cache: &mut Verified, root: &Path, path: &str, hash: String) -> Result<bool> {
    if !cache.allowed.contains(path) {
        return Ok(false);
    }
    if let Some(src) = cache.checked.get(path) {
        return Ok(src.as_ref() == Some(&hash));
    }
    Ok(verified_source(cache, root, path, hash)?.is_some())
}

fn verified_source(
    cache: &mut Verified,
    root: &Path,
    path: &str,
    hash: String,
) -> Result<Option<String>> {
    if !cache.allowed.contains(path) {
        return Ok(None);
    }
    let src = read(root, path)?.filter(|s| digest(s) == hash);
    cache
        .checked
        .insert(path.into(), src.as_ref().map(|_| hash));
    Ok(src)
}

#[derive(Serialize, Clone, Debug)]
pub struct Dependency {
    pub source: String,
    pub line: usize,
    pub local: String,
    pub original: String,
    pub target: String,
}

#[derive(Serialize, Debug)]
pub struct Dependencies {
    pub imports: Vec<Dependency>,
    pub imported_by: Vec<Dependency>,
    pub stale: Vec<String>,
}

impl CodeIndex<'_> {
    fn has_index(&self) -> Result<bool> {
        let table = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='code_chunk')",
            [],
            |r| r.get::<_, bool>(0),
        )?;
        if !table {
            return Ok(false);
        }
        let current = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM code_file WHERE project=? AND digest LIKE 'v8:%')",
            [self.project],
            |r| r.get::<_, bool>(0),
        )?;
        if current {
            return Ok(true);
        }
        // A previous parser generation must be refreshed before its rows are
        // searched. An empty project still falls through to literal search.
        let legacy = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM code_file WHERE project=?)",
            [self.project],
            |r| r.get::<_, bool>(0),
        )?;
        if legacy {
            anyhow::bail!("run code-index in this Git project first");
        }
        Ok(false)
    }

    /// Only resolved local bindings. Check both endpoints before exposing
    /// line numbers, including unchanged files with obsolete dependencies.
    pub fn dependencies(&self, path: &str) -> Result<Dependencies> {
        ensure!(
            self.has_index()?,
            "run code-index in this Git project first"
        );
        let mut cache = Verified::new(visible(self.project)?);
        let root = Path::new(self.project);
        let mut result = Dependencies {
            imports: vec![],
            imported_by: vec![],
            stale: vec![],
        };
        let mut current = self
            .db
            .prepare("SELECT id,digest FROM code_file WHERE project=? AND path=?")?;
        let mut rows = current.query(params![self.project, path])?;
        let Some(row) = rows.next()? else {
            anyhow::bail!("file not indexed in this project")
        };
        let file: i64 = row.get(0)?;
        if !verify(&mut cache, root, path, row.get(1)?)? {
            result.stale.push(path.into());
            return Ok(result);
        }
        // A Go import is a package, not a file. Report only files with a
        // resolved call and require the matching module manifest to be live.
        let mut stmt = self.db.prepare(if path.ends_with(".go") {
            "SELECT DISTINCT f.path,f.digest,i.line,i.local,c.name,t.path,t.digest,m.path,m.digest
             FROM code_import i JOIN code_file f ON f.id=i.file
             JOIN code_symbol s ON s.file=i.file JOIN code_call c ON c.caller=s.id AND c.receiver=i.local
             JOIN code_symbol d ON d.id=c.target JOIN code_file t ON t.id=d.file
             LEFT JOIN code_file m ON m.id=c.declared
             WHERE ((c.resolution='go_import' AND m.project=?1)
                OR (c.resolution='explicit_import' AND c.declared IS NULL AND i.target=t.id))
             AND f.project=?1 AND t.project=?1
             AND (i.file=?2 OR t.id=?2) ORDER BY f.path,i.line,i.local,c.name"
        } else {
            "SELECT f.path,f.digest,i.line,i.local,i.original,t.path,t.digest,NULL,NULL
             FROM code_import i JOIN code_file f ON f.id=i.file JOIN code_file t ON t.id=i.target
             WHERE f.project=?1 AND t.project=?1 AND (i.file=?2 OR i.target=?2)
             ORDER BY f.path,i.line,i.local,t.path"
        })?;
        let mut rows = stmt.query(params![self.project, file])?;
        while let Some(r) = rows.next()? {
            let edge = Dependency {
                source: r.get(0)?,
                line: r.get::<_, i64>(2)? as usize,
                local: r.get(3)?,
                original: r.get(4)?,
                target: r.get(5)?,
            };
            if !verify(&mut cache, root, &edge.source, r.get(1)?)?
                || !verify(&mut cache, root, &edge.target, r.get(6)?)?
            {
                continue;
            }
            if let Some(manifest) = r.get_ref(7)?.as_str_or_null()?
                && !verify(&mut cache, root, manifest, r.get(8)?)?
            {
                continue;
            }
            if edge.source == path {
                result.imports.push(edge)
            } else {
                result.imported_by.push(edge)
            }
        }
        result.stale = cache
            .checked
            .into_iter()
            .filter_map(|(path, valid)| valid.is_none().then_some(path))
            .collect();
        result.stale.sort();
        Ok(result)
    }
}
