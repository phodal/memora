mod behavior;
mod bilingual;
mod companions;
mod context;
mod context_concepts;
mod context_files;
mod context_focus;
mod lexical_views;
pub use context::{CodeContext, ContextExcerpt};
mod aggregate;
#[cfg(feature = "local-model")]
mod ann;
#[cfg(feature = "local-model")]
mod dense;
mod dispatch;
mod documents;
mod expand;
mod file_rank;
mod first;
mod focus;
mod frames;
#[cfg(feature = "local-model")]
mod frontier;
mod fusion;
mod graph_rank;
mod heading;
mod importers;
mod intent;
#[cfg(feature = "local-model")]
mod quant;
pub(crate) use first::{UpperClass, upper_class};
pub(crate) use intent::{
    CallPosition, affirmative_prose, compound_identifier, explicit_test_scope, history_keys,
    task_head,
};
mod language;
mod literal;
#[cfg(feature = "local-model")]
mod matrix;
#[cfg(feature = "local-model")]
pub use matrix::VectorCache;
#[cfg(feature = "partial-bench")]
mod partial;
#[cfg(feature = "partial-bench")]
pub use partial::PartialBench;
pub(crate) mod offline;
mod pipeline;
mod quantity;
mod recall;
#[cfg(feature = "local-model")]
mod refine;
mod related;
mod rerank;
mod routing;
mod scope;
mod source;
mod substring;
mod test_passages;
use super::{CodeIndex, digest, read, tree::visibility::Visibility};
use anyhow::{Result, ensure};
pub use dispatch::Dispatch;
use first::Goal;
use intent::{Intent, Query};
use rusqlite::params;
use serde::Serialize;
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};
pub(crate) use test_passages::TestPassage;

#[derive(Serialize, Clone, Debug)]
pub struct Location {
    /// Complete working-tree sites for a repeated call, including the primary site.
    #[serde(skip_serializing_if = "crate::single_site")]
    pub call_sites: Vec<crate::CallSite>,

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
    /// Lines from the definition at location.start when the match is deeper in the body.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub opening_lines: Vec<String>,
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
    pub(super) full_semantic_weight: bool,
    #[serde(skip)]
    pub(super) checked: HashMap<String, Option<String>>,
    /// Query-local FTS shortlist, rechecked against source before use.
    #[serde(skip)]
    quantity_chunks: Vec<quantity::Passage>,
    #[serde(skip)]
    pub(super) scored_symbols: Vec<i64>,
    #[serde(skip)]
    pub(super) ranked_symbols: Vec<i64>,
    #[cfg(feature = "partial-bench")]
    #[serde(skip)]
    dense_ranks: HashMap<i64, usize>,
}

#[cfg(feature = "lexical-bench")]
impl Results {
    /// Include both internal rank sequences, which are skipped by JSON output.
    pub fn benchmark_digest(&self) -> Result<String> {
        let data = serde_json::to_vec(&(self, &self.scored_symbols, &self.ranked_symbols))?;
        Ok(blake3::hash(&data).to_hex().to_string())
    }
}
#[cfg(feature = "lexical-bench")]
impl CodeIndex<'_> {
    pub fn with_benchmark_ranks(mut self) -> Self {
        self.trace_ranks = true;
        self
    }
}

/// Keep explicitly requested qualified names alongside the unmasked
/// identifiers, while respecting the same exclusions as normal search.
pub(crate) fn task_identifiers(raw: &str) -> (std::collections::BTreeSet<String>, String) {
    let query = Query::parse_with_identifiers(raw, true);
    (query.requested, query.prose)
}

/// Preserve identifier boundaries until tokenization, including inline
/// code names, while omitting negated spans and Markdown examples.
pub(crate) fn requested_terms(raw: &str) -> String {
    let query = Query::parse_with_identifiers(raw, true);
    let expanded = crate::dictionary::translate(&query.prose, false);
    terms(&expanded.prompt(&query.prose))
}

// Normalize only conventional type-qualified names. A path, extension or
// arbitrary receiver expression should still go through ordinary retrieval.
fn qualified_method(token: &str) -> Option<String> {
    let token = token.strip_suffix("()").unwrap_or(token);
    if token.contains("::") && token.split("::").all(literal::identifier) {
        return Some(token.to_owned());
    }
    let (owner, member) = token.split_once('.')?;
    (owner.starts_with(char::is_uppercase)
        && literal::identifier(owner)
        && literal::identifier(member))
    .then(|| format!("{owner}::{member}"))
}

impl Results {
    /// For a single qualified method, keep its definition, direct neighbors
    /// and explicit expansions. Other lexical matches remain available by location.
    pub fn defer_secondary_matches(&mut self, query: &str) -> Vec<Location> {
        let Some(name) = qualified_method(query.trim()) else {
            return Vec::new();
        };
        let Some((root, rest)) = self.hits.split_first_mut() else {
            return Vec::new();
        };
        if root.location.name != name
            || root.location.kind != "function"
            || rest.iter().any(|h| h.location.name == name)
        {
            return Vec::new();
        }
        let defer = |hit: &Hit| {
            hit.expanded_from.is_none()
                && hit.imported_from.is_none()
                && hit.references.is_empty()
                && !root
                    .callers
                    .iter()
                    .chain(&root.callees)
                    .any(|loc| loc.name == hit.location.name && loc.path == hit.location.path)
        };
        rest.sort_by_key(defer);
        let count = rest.iter().rev().take_while(|h| defer(h)).count();
        self.hits
            .drain(self.hits.len() - count..)
            .map(|h| h.location)
            .collect()
    }

    /// Restore short definitions, nearby constants and guards preceding partial
    /// matches. Recheck each source once before showing any unindexed lines.
    pub fn complete_functions(&mut self) -> Result<()> {
        let mut sources = HashMap::new();
        for (rank, hit) in self.hits.iter_mut().take(8).enumerate() {
            let loc = &hit.location;
            if loc.start == 0 || loc.end < loc.start || hit.snippet_end < hit.snippet_start {
                continue;
            }
            let (start, end) = match loc.kind.as_str() {
                "constant" if loc.start == loc.end => (
                    loc.start.saturating_sub(2).max(1),
                    loc.end.saturating_add(2),
                ),
                "function" if rank < 3 && loc.end - loc.start < 64 => (loc.start, loc.end),
                "function" if hit.snippet_start > loc.start => (
                    hit.snippet_start.saturating_sub(8).max(loc.start),
                    hit.snippet_end,
                ),
                _ => continue,
            };
            if start == hit.snippet_start && end == hit.snippet_end {
                continue;
            }
            let Some(Some(hash)) = self.checked.get(&loc.path) else {
                continue;
            };
            let entry = sources.entry(&loc.path);
            let src = match entry {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => e.insert(
                    read(Path::new(&self.project), &loc.path)?.filter(|s| digest(s) == *hash),
                ),
            };
            let Some(src) = src else { continue };
            let body = src
                .lines()
                .skip(start - 1)
                .take(end - start + 1)
                .collect::<Vec<_>>()
                .join("\n");
            if !body.is_empty()
                && body.len() <= 2048
                && !body.lines().any(memora_storage::sensitive)
                && !memora_storage::sensitive(&body)
            {
                hit.snippet_start = start;
                hit.snippet_end = start + body.split('\n').count() - 1;
                hit.snippet = body;
                if start <= loc.start {
                    hit.opening_lines.clear();
                }
            }
        }
        Ok(())
    }

    /// Prefer source over generated copies in interactive code retrieval.
    /// Preserve a generated-only match, explicit paths and requests for bundles.
    pub fn prefer_source(&mut self, query: &str) -> usize {
        let preference = source::SourcePreference::new(query);
        let artifact = |h: &Hit| preference.deprioritize(&h.location.path);
        let names = self
            .hits
            .iter()
            .filter(|h| !artifact(h))
            .map(|h| (h.location.name.clone(), h.location.kind.clone()))
            .collect::<BTreeSet<_>>();
        let duplicate = |h: &Hit| {
            artifact(h) && names.contains(&(h.location.name.clone(), h.location.kind.clone()))
        };
        self.hits.sort_by_key(duplicate);
        self.hits.iter().rev().take_while(|h| duplicate(h)).count()
    }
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

pub(crate) fn han(c: char) -> bool {
    ('\u{3400}'..='\u{9fff}').contains(&c)
}
pub(crate) fn stem(word: &str) -> &str {
    if word.len() > 4 && !word.ends_with("ss") {
        word.strip_suffix('s').unwrap_or(word)
    } else {
        word
    }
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
fn function_word(word: &str) -> bool {
    static WORDS: std::sync::LazyLock<std::collections::HashSet<&str>> =
        std::sync::LazyLock::new(|| include_str!("../data/function-words.txt").lines().collect());
    WORDS.contains(word)
}

pub(super) fn query_terms(normalized: &str) -> impl Iterator<Item = &str> {
    normalized
        .split_whitespace()
        .filter(|t| t.len() > 1 && !function_word(t))
}

pub(super) fn query(task: &str) -> String {
    // Parts of identifiers, calls and inline code can be function words
    // in prose. Keep their lexical evidence even in mixed questions.
    let mut protected = BTreeSet::new();
    for token in
        task.split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.' | ':' | '(' | '`'))
    {
        let token = token.trim_end_matches(['.', ':']);
        if intent::compound_identifier(token)
            || token.contains(['.', '(', '`'])
            || token.contains("::")
        {
            protected.extend(
                terms(token)
                    .split_whitespace()
                    .filter(|w| function_word(w))
                    .map(str::to_owned),
            );
        }
    }
    let normalized = terms(task);
    let mut words = normalized
        .split_whitespace()
        .filter(|t| t.len() > 1 && (!function_word(t) || protected.contains(*t)))
        .collect::<BTreeSet<_>>();
    if words.is_empty() {
        // A bare name can also be a grammatical word.
        words.extend(normalized.split_whitespace().filter(|t| t.len() > 1));
    }
    words
        .into_iter()
        .map(|s| format!("\"{s}\""))
        .collect::<Vec<_>>()
        .join(" OR ")
}

#[derive(Default)]
struct Candidate {
    file: Option<i64>,
    test: bool,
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
    gloss: Option<usize>,
    passage: Option<usize>,
    fields: rerank::Fields,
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
        if !self.live_backend_matches_scope()? {
            return Ok(None);
        }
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
        let mut dense = dense::Dense::default();
        let matrix_used = automatic
            && self
                .cache
                .and_then(|cache| cache.scan(self, &q, &mut dense))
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
            if let Some(s) = q.similarity(r.get_ref(1)?.as_blob()?) {
                dense.push(r.get(0)?, r.get(2)?, s);
            }
        }
        drop(rows);
        drop(stmt);
        dense.merge(
            scores,
            if self.modules
                || self.refine
                || (matrix_used
                    && self
                        .cache
                        .is_some_and(|cache| cache.exceeds_shortlist_rows()))
            {
                usize::MAX
            } else {
                1536
            },
        );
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
        // A heading stem can corroborate a retrieved definition. Its
        // contribution is shared across files with the same basename.
        let mut files = self
            .db
            .prepare_cached("SELECT id,path FROM code_file WHERE project=? ORDER BY path")?;
        let mut defs = self.db.prepare_cached("SELECT id FROM code_symbol WHERE file=? AND kind IN ('function','type','enum','interface','macro')")?;
        let mut heading_files = HashMap::<String, Vec<i64>>::new();
        let mut rows = files.query([self.project])?;
        while let Some(row) = rows.next()? {
            let Some(stem) = Path::new(row.get_ref(1)?.as_str()?)
                .file_stem()
                .and_then(|s| s.to_str())
            else {
                continue;
            };
            let lower = stem.to_ascii_lowercase();
            if stems.contains(&lower) {
                heading_files
                    .entry(lower.clone())
                    .or_default()
                    .push(row.get(0)?);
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
        for files in heading_files.values() {
            let vote = 1. / files.len() as f32;
            for file in files {
                for id in defs.query_map([file], |r| r.get::<_, i64>(0))? {
                    if let Some(c) = scores.get_mut(&id?) {
                        c.focus += vote;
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

    /// Small, project-local starting points for the workbench. Do not expose raw
    /// index rows: only the normal search path checks current Git visibility and
    /// file contents. Clicking an example runs the same lexical search again.
    pub fn search_examples(&self) -> Result<Vec<Location>> {
        // Walk files in index order and rank only a bounded sample, including
        // definitions from single-file projects. Prefer distinctive identifiers.
        let mut stmt = self.db.prepare(
            "SELECT s.name, f.path, s.is_test FROM code_file f
             CROSS JOIN code_symbol s ON s.file=f.id
             WHERE f.project=? AND s.kind IN ('function','type','enum','interface','macro')
               AND length(s.name) BETWEEN 2 AND 64
             ORDER BY f.path LIMIT 192",
        )?;
        let mut candidates = stmt
            .query_map([self.project], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, bool>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        candidates.retain(|(name, path, _)| {
            !generated(path) && !memora_storage::sensitive(name) && literal::identifier(name)
        });
        candidates.sort_by_key(|(name, _, test)| (*test, name.len() < 6, name.len().abs_diff(16)));
        let mut files = BTreeSet::new();
        let mut names = BTreeSet::new();
        let mut ranked = Vec::new();
        for (name, path, _) in candidates {
            if names.insert(name.clone()) {
                ranked.push((!files.insert(path), name));
            }
        }
        ranked.sort_by_key(|(repeated, _)| *repeated);
        let mut examples = Vec::new();
        for (_, name) in ranked.into_iter().take(5) {
            let Ok(results) = self.search(&name, 12, false, &[]) else {
                // An unusable candidate must not suppress the other examples.
                continue;
            };
            if let Some(hit) = results.hits.into_iter().next()
                && hit.location.kind != "text"
                && !generated(&hit.location.path)
                && hit.location.name.rsplit("::").next() == Some(&name)
                && !hit.snippet.trim().is_empty()
            {
                let mut location = hit.location;
                location.name = name;
                examples.push(location);
                if examples.len() == 3 {
                    break;
                }
            }
        }
        Ok(examples)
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
            && self.live_backend_matches_scope().unwrap_or(false)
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
                    .spawn_scoped(scope, move || {
                        encode(
                            config.embedding,
                            &prompt(Query::parse(task).retrieval.trim()),
                        )
                    })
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
        branch: Option<bilingual::Branch<'_>>,
        #[cfg(feature = "local-model")] pending: Option<Pending<'_>>,
    ) -> Result<Results> {
        self.run_search_pipeline(
            task,
            limit,
            semantic,
            hints,
            branch,
            #[cfg(feature = "local-model")]
            pending,
        )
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
        call_sites: Vec::new(),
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
    allowed: Visibility,
    checked: HashMap<String, Option<String>>,
}

impl Verified {
    fn new(paths: Vec<String>) -> Self {
        Self::from_visibility(Visibility::checked(paths))
    }
    fn from_visibility(allowed: Visibility) -> Self {
        Self {
            allowed,
            checked: HashMap::new(),
        }
    }
}

struct ObservedFile {
    stamp: crate::tree::Stamp,
    digest: Option<String>,
}

fn live_files() -> &'static Mutex<HashMap<(PathBuf, String), ObservedFile>> {
    static LIVE: OnceLock<Mutex<HashMap<(PathBuf, String), ObservedFile>>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn confined_path(root: &Path, path: &str) -> Result<bool> {
    let rel = Path::new(path);
    if !rel
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return Ok(false);
    }
    let file = root.join(rel);
    let meta = match file.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    Ok(meta.is_file() && meta.len() <= 1_048_576 && file.canonicalize()? == file)
}

fn cached_digest(root: &Path, path: &str) -> Result<Option<Option<String>>> {
    if !confined_path(root, path)? {
        return Ok(Some(None));
    }
    let Some(stamp) = crate::tree::Stamp::of(&root.join(path))? else {
        return Ok(Some(None));
    };
    if !stamp.reusable() {
        return Ok(None);
    }
    let live = live_files()
        .lock()
        .map_err(|_| anyhow::anyhow!("file verification cache unavailable"))?;
    Ok(live
        .get(&(root.to_path_buf(), path.to_owned()))
        .filter(|seen| seen.stamp == stamp)
        .map(|seen| seen.digest.clone()))
}

fn remember_digest(
    root: &Path,
    path: &str,
    stamp: crate::tree::Stamp,
    digest: Option<String>,
) -> Result<()> {
    if !stamp.reusable() {
        return Ok(());
    }
    let mut live = live_files()
        .lock()
        .map_err(|_| anyhow::anyhow!("file verification cache unavailable"))?;
    if live.len() >= 8192 {
        live.clear();
    }
    live.insert(
        (root.to_path_buf(), path.to_owned()),
        ObservedFile { stamp, digest },
    );
    Ok(())
}

// Check the working tree once per file. Stale rows must not supply coordinates,
// previews or incoming calls. The index itself is refreshed explicitly.
fn verify(cache: &mut Verified, root: &Path, path: &str, hash: String) -> Result<bool> {
    if !cache.allowed.contains(path)? {
        return Ok(false);
    }
    if let Some(src) = cache.checked.get(path) {
        return Ok(src.as_ref() == Some(&hash));
    }
    if let Some(observed) = cached_digest(root, path)? {
        let matched = observed.as_ref() == Some(&hash);
        cache
            .checked
            .insert(path.into(), observed.filter(|_| matched));
        return Ok(matched);
    }
    Ok(read_uncached(cache, root, path, hash)?.is_some())
}

fn verified_source(
    cache: &mut Verified,
    root: &Path,
    path: &str,
    hash: String,
) -> Result<Option<String>> {
    if !cache.allowed.contains(path)? {
        return Ok(None);
    }
    if let Some(observed) = cached_digest(root, path)? {
        let matched = observed.as_ref() == Some(&hash);
        if !matched {
            cache.checked.insert(path.into(), None);
            return Ok(None);
        }
        let mut timer = crate::IndexTimer::start();
        let src = read(root, path)?.filter(|s| digest(s) == hash);
        timer.lap("verify.read", 1);
        cache
            .checked
            .insert(path.into(), src.as_ref().map(|_| hash.clone()));
        return Ok(src);
    }
    read_uncached(cache, root, path, hash)
}

// Both entry points have already checked visibility and the stamp cache.
// read() still checks confinement before reading from the working tree.
fn read_uncached(
    cache: &mut Verified,
    root: &Path,
    path: &str,
    hash: String,
) -> Result<Option<String>> {
    let mut timer = crate::IndexTimer::start();
    let before = crate::tree::Stamp::of(&root.join(path))?;
    let src = read(root, path)?;
    let after = crate::tree::Stamp::of(&root.join(path))?;
    let observed = src.as_ref().map(|s| digest(s));
    if before == after
        && let Some(stamp) = before
    {
        remember_digest(root, path, stamp, observed.clone())?;
    }
    let src = src.filter(|_| observed.as_ref() == Some(&hash));
    timer.lap("verify.read", 1);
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
