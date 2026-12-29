//! Project-bound Git working tree index, search and call graph. Independent of memory.
pub mod architecture;
#[cfg(feature = "local-model")]
mod automatic;
mod blob;
mod chunk;
mod compact;
pub mod contracts;
mod dictionary;
pub use compact::{CompactSnapshotMatches, CompactSnapshotQuery, query_compact_snapshot};
mod diff;
mod drift;
mod fast;
mod functions;
mod git;
mod go;
mod graph;
mod history;
mod identity;
mod impact;
mod imports;
pub mod invariants;
mod lang;
pub use lang::highlight_rules;
mod lineage;
pub use lineage::{ChangeSummary, Lineage};
mod modules;
mod navigation;
mod scip;
mod sidecar;
pub use navigation::{
    Budget, Compact, Navigation, NavigationOptions, NavigationSession, SourceSlice, TaskPlan,
    fingerprint, historical_source_read_guard, token_count,
};
mod parse;
mod postings;
mod profile;
mod provenance;
mod query;
mod refresh;
mod relations;
mod resolve;
mod resources;
mod revcache;
mod revision;
mod revision_cache;
mod revision_navigation;
mod revision_paths;
mod revision_reuse;
pub mod schedule;
mod search;
#[cfg(feature = "partial-bench")]
pub use search::PartialBench;
mod similarity;
mod tree;
mod trigram;
pub use diff::{
    ChangeSet, EntityChange, FileChange, ProvenanceBreakdown, RiskScore, diff_root, diff_sources,
};
pub use drift::{DriftHint, DriftKind, LocusRef, detect as detect_drift};
pub use git::{ChangedFile, CommitInfo, GitRepo};
pub use history::{HistoryEvent, HistoryReport};
pub use identity::STABLE_ID_VERSION;
pub use impact::{CochangeHit, ImpactReport, RouteHit};
pub use parse::legacy_body_hashes;
pub use profile::{IndexProfile, IndexTimer};
pub use provenance::{Provenance, from_resolution as relation_provenance};
pub use query::{
    Capabilities, DefResult, ExplainResult, HealthDiagnostic, HealthReport, Neighbor,
    NeighborResult, SymbolCard,
};
pub use relations::external_descriptor;
pub use revision::{FilePair, RelationGroups, RevRelation, RevSymbol, RevisionGraph, SymbolPair};
pub use revision_paths::RevisionPathRules;
pub use tree::{FileChecks, MARKDOWN_EXTENSIONS, TrackedTree, text_file as is_markdown};
#[cfg(feature = "local-model")]
mod vectors;
use anyhow::{Result, ensure};
#[cfg(feature = "local-model")]
pub use automatic::{AutoQueue, Batch, embedding_namespace, llama_namespace};
use rusqlite::{Connection, params};
#[cfg(feature = "local-model")]
pub use search::VectorCache;
pub use search::{
    CodeContext, ContextExcerpt, Dependencies, Dependency, Dispatch, Expansion, Hint, Hit,
    Location, Reference, Results,
};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct CallSite {
    pub line: usize,
    pub col: usize,
    pub resolution: Option<String>,
    pub confidence: Option<f64>,
}

fn single_site(sites: &[CallSite]) -> bool {
    sites.len() <= 1
}

use std::{
    collections::BTreeMap,
    path::{Component, Path},
};
#[cfg(feature = "local-model")]
pub use vectors::{Priority, VectorProgress, VectorQueue};

#[derive(Debug, Serialize, Default)]
pub struct Report {
    pub updated: usize,
    pub reused: usize,
    pub parsed: usize,
    pub blob_hits: usize,
    pub removed: usize,
    pub skipped: usize,
    pub symbols: usize,
    pub embedded: usize,
    /// Vectors retained when replacing changed files (excludes unchanged files).
    pub reused_vectors: usize,
    pub cache_hits: usize,
    #[serde(skip)]
    pub changed_paths: Vec<String>,
    pub modules: usize,
    pub chunks: usize,
    pub linked_calls: usize,
    pub linked_imports: usize,
    /// Call sites whose resolution was rewritten on this refresh.
    pub relinked_calls: usize,
    /// True when this refresh reused a previous project index.
    pub incremental: bool,
}
#[cfg(feature = "local-model")]
type QueryEncoder<'a> = dyn Fn(u16, &str) -> Result<memora_model::Unit> + Sync + 'a;

/// Offline benchmark seam for an immutable, single-project snapshot.
#[cfg(feature = "lexical-bench")]
pub trait LexicalBench {
    /// Return ranked SQLite row IDs from the matching definition or passage corpus.
    fn rank(&self, passages: bool, expression: &str, limit: usize) -> Result<Vec<i64>>;
}

#[cfg(feature = "lexical-bench")]
pub fn benchmark_expression(text: &str) -> String {
    search::query(text)
}

#[cfg(feature = "maxscore")]
pub use memora_maxscore::Cache as MaxScoreCache;
#[cfg(feature = "maxscore")]
static MAXSCORE_DISABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub struct CodeIndex<'a> {
    #[cfg(feature = "maxscore")]
    maxscore: Option<&'a MaxScoreCache>,
    #[cfg(feature = "lexical-bench")]
    lexical_bench: Option<&'a dyn LexicalBench>,
    db: &'a Connection,
    project: &'a str,
    expand: bool,
    trace_ranks: bool,
    #[cfg(feature = "partial-bench")]
    partial: PartialBench,
    evidence_pool: bool,
    modules: bool,
    revision_paths: RevisionPathRules,
    #[cfg(feature = "local-model")]
    cache: Option<&'a VectorCache>,
    #[cfg(feature = "local-model")]
    refine: bool,
    #[cfg(feature = "local-model")]
    encoder: Option<&'a QueryEncoder<'a>>,
}

pub(crate) fn vendored(path: &str) -> bool {
    Path::new(path)
        .components()
        .any(|part| part.as_os_str() == "vendor")
}

fn read(root: &Path, path: &str) -> Result<Option<String>> {
    let rel = Path::new(path);
    ensure!(
        rel.components().all(|c| matches!(c, Component::Normal(_))),
        "invalid relative path"
    );
    let file = root.join(rel);
    let meta = match file.symlink_metadata() {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !meta.is_file() || meta.len() > 1_048_576 || file.canonicalize()? != file {
        return Ok(None);
    }
    Ok(String::from_utf8(std::fs::read(file)?)
        .ok()
        .filter(|s| !s.contains('\0') && navigation::safe_mapping(path, s)))
}
fn digest(src: &str) -> String {
    // v8 indexes Rust operation facts alongside the call graph.
    format!("v8:{}", blake3::hash(src.as_bytes()).to_hex())
}

/// Read an indexed document only if it still matches the selected tree snapshot.
/// Callers obtain the relative path and digest from this project's code_file rows.
pub fn indexed_markdown(project: &Path, path: &str, expected: &str) -> Result<Option<String>> {
    ensure!(tree::text_file(Path::new(path)), "expected a Markdown file");
    Ok(read(project, path)?.filter(|src| digest(src) == expected))
}

/// Recheck the current access scope before serving code-backed rules.
/// Edits are allowed here; each locus still undergoes symbol drift detection.
pub fn anchors_visible<'a>(project: &Path, paths: impl Iterator<Item = &'a str>) -> Result<bool> {
    // Manual anchors can be arbitrary tracked inputs, e.g. config.json.
    // Apply Git and safety rules without restricting them to parser formats.
    let requested = paths.collect::<std::collections::HashSet<_>>();
    let Some((visible, _)) = tree::list_visible(project, |path| {
        path.to_str().is_some_and(|name| requested.contains(name))
    })?
    else {
        return Ok(false);
    };
    if visible.len() != requested.len() {
        return Ok(false);
    }
    for path in visible {
        if read(project, &path)?.is_none_or(|s| memora_storage::sensitive(&s)) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Explicit offline previews only. Check visibility again and require the
/// exact indexed bytes. Do not return a whole file or a sensitive source.
pub fn indexed_source_lines<'a>(
    project: &Path,
    sites: impl Iterator<Item = (&'a str, &'a str, usize)>,
) -> Result<BTreeMap<String, BTreeMap<usize, String>>> {
    use std::collections::BTreeSet;
    let mut files = BTreeMap::new();
    for (path, digest, line) in sites.take(2048) {
        files
            .entry((path, digest))
            .or_insert_with(BTreeSet::new)
            .insert(line);
    }
    let mut result = BTreeMap::new();
    let Some((tracked, _)) = tree::visible(project, true)? else {
        return Ok(result);
    };
    let visible = tracked.into_iter().collect::<BTreeSet<_>>();
    for ((path, expected), lines) in files {
        if !visible.contains(path) {
            continue;
        }
        let Some(src) = read(project, path)? else {
            continue;
        };
        if digest(&src) != expected || memora_storage::sensitive(&src) {
            continue;
        }
        let preview = src
            .lines()
            .enumerate()
            .filter(|(i, s)| lines.contains(&(i + 1)) && s.len() <= 1024)
            .map(|(i, s)| (i + 1, s.trim().to_owned()))
            .collect();
        result.insert(path.to_owned(), preview);
    }
    Ok(result)
}

fn migrate(db: &Connection) -> Result<()> {
    // CREATE TABLE IF NOT EXISTS cannot add columns to an index written by an
    // earlier parser. Other projects stay readable until their own refresh.
    for (table, column, ty) in [
        ("code_symbol", "facts", "TEXT NOT NULL DEFAULT '[]'"),
        ("code_symbol", "flow", "TEXT NOT NULL DEFAULT '{}'"),
        ("code_symbol", "is_test", "INTEGER NOT NULL DEFAULT 0"),
        ("code_symbol", "stable_id", "TEXT NOT NULL DEFAULT ''"),
        ("code_symbol", "signature", "TEXT NOT NULL DEFAULT ''"),
        ("code_symbol", "body_hash", "TEXT NOT NULL DEFAULT ''"),
        ("code_symbol", "similarity_sketch", "BLOB"),
        ("code_scope", "backend", "TEXT NOT NULL DEFAULT 'llama.cpp'"),
        ("code_vector", "namespace", "BLOB"),
        ("code_call", "inference", "TEXT"),
        ("code_call", "inferred_type", "TEXT"),
        ("code_call", "col", "INTEGER NOT NULL DEFAULT 0"),
        ("code_call", "resolution", "TEXT"),
        ("code_call", "confidence", "REAL"),
        ("code_call", "returned", "INTEGER NOT NULL DEFAULT 0"),
        ("code_rel", "inference", "TEXT"),
        ("code_rel", "inferred_type", "TEXT"),
        ("code_rel", "returned", "INTEGER NOT NULL DEFAULT 0"),
        (
            "code_call",
            "forwarded",
            "INTEGER REFERENCES code_file ON DELETE SET NULL",
        ),
        (
            "code_call",
            "declared",
            "INTEGER REFERENCES code_file ON DELETE SET NULL",
        ),
    ] {
        memora_storage::add_column_if_missing(db, table, column, ty)?;
    }
    // Replacing a file triggers both SET NULL checks. Install only after
    // older graph schemas have acquired the two evidence columns.
    let call_sql: String = db
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type='table' AND name='code_call'",
            [],
            |r| r.get(0),
        )
        .unwrap_or_default();
    if !call_sql.is_empty() && !call_sql.contains("line,col") {
        db.execute_batch(
            "CREATE TABLE code_call_new(
                caller INTEGER NOT NULL REFERENCES code_symbol ON DELETE CASCADE,
                name TEXT NOT NULL, receiver TEXT NOT NULL, line INTEGER NOT NULL,
                col INTEGER NOT NULL DEFAULT 0,
                target INTEGER REFERENCES code_symbol ON DELETE SET NULL,
                inference TEXT, inferred_type TEXT, resolution TEXT, confidence REAL,
                returned INTEGER NOT NULL DEFAULT 0,
                forwarded INTEGER REFERENCES code_file ON DELETE SET NULL,
                declared INTEGER REFERENCES code_file ON DELETE SET NULL,
                PRIMARY KEY(caller,name,receiver,line,col));
             INSERT OR IGNORE INTO code_call_new(
                caller,name,receiver,line,col,target,inference,inferred_type,resolution,confidence,forwarded,declared,returned)
             SELECT caller,name,receiver,line,COALESCE(col,0),target,inference,inferred_type,resolution,confidence,forwarded,declared,returned
             FROM code_call;
             DROP TABLE code_call;
             ALTER TABLE code_call_new RENAME TO code_call;
             CREATE INDEX IF NOT EXISTS code_call_by_name ON code_call(name,caller);
             CREATE INDEX IF NOT EXISTS code_incoming ON code_call(target);",
        )?;
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS code_impl(
            file INTEGER NOT NULL REFERENCES code_file ON DELETE CASCADE,
            trait_name TEXT NOT NULL, type_name TEXT NOT NULL, line INTEGER NOT NULL,
            PRIMARY KEY(file,trait_name,type_name,line));
         CREATE INDEX IF NOT EXISTS code_impl_by_trait ON code_impl(trait_name);
         CREATE INDEX IF NOT EXISTS code_by_stable_id ON code_symbol(stable_id);
         CREATE INDEX IF NOT EXISTS code_forwarded_file ON code_call(forwarded) WHERE forwarded IS NOT NULL;
         CREATE INDEX IF NOT EXISTS code_declared_file ON code_call(declared) WHERE declared IS NOT NULL;"
    )?;
    Ok(())
}

struct BulkWritePragmas<'a> {
    db: &'a Connection,
    synchronous: i64,
    temp_store: i64,
    cache_size: i64,
    wal_autocheckpoint: i64,
}

impl<'a> BulkWritePragmas<'a> {
    fn apply(db: &'a Connection) -> Result<Self> {
        let synchronous = db.query_row("PRAGMA synchronous", [], |r| r.get(0))?;
        let temp_store = db.query_row("PRAGMA temp_store", [], |r| r.get(0))?;
        let cache_size = db.query_row("PRAGMA cache_size", [], |r| r.get(0))?;
        let wal_autocheckpoint = db.query_row("PRAGMA wal_autocheckpoint", [], |r| r.get(0))?;
        let journal: String = db.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
        let guard = Self {
            db,
            synchronous,
            temp_store,
            cache_size,
            wal_autocheckpoint,
        };
        // NORMAL is only safe with WAL. Leave rollback journals at the caller's
        // durability, and leave temp_store unchanged: switching it drops TEMP tables.
        if journal.eq_ignore_ascii_case("wal") {
            db.pragma_update(None, "synchronous", "NORMAL")?;
        }
        db.execute_batch(
            "PRAGMA cache_size=-65536;
             PRAGMA wal_autocheckpoint=0;",
        )?;
        Ok(guard)
    }
}

impl Drop for BulkWritePragmas<'_> {
    fn drop(&mut self) {
        let _ = self.db.pragma_update(None, "synchronous", self.synchronous);
        let _ = self.db.pragma_update(None, "temp_store", self.temp_store);
        let _ = self.db.pragma_update(None, "cache_size", self.cache_size);
        let _ = self
            .db
            .pragma_update(None, "wal_autocheckpoint", self.wal_autocheckpoint);
    }
}

impl<'a> CodeIndex<'a> {
    pub fn new(db: &'a Connection, project: &'a str) -> Self {
        Self {
            db,
            project,
            #[cfg(feature = "lexical-bench")]
            lexical_bench: None,
            #[cfg(feature = "maxscore")]
            maxscore: None,
            expand: true,
            trace_ranks: false,
            #[cfg(feature = "partial-bench")]
            partial: PartialBench::default(),
            evidence_pool: false,
            modules: false,
            revision_paths: RevisionPathRules::default(),
            #[cfg(feature = "local-model")]
            cache: None,
            #[cfg(feature = "local-model")]
            refine: false,
            #[cfg(feature = "local-model")]
            encoder: None,
        }
    }
    #[cfg(feature = "lexical-bench")]
    pub fn with_lexical_bench(mut self, ranking: &'a dyn LexicalBench) -> Self {
        self.lexical_bench = Some(ranking);
        self
    }

    #[cfg(feature = "maxscore")]
    pub fn with_maxscore(mut self, cache: Option<&'a MaxScoreCache>) -> Self {
        self.maxscore = cache;
        self
    }

    /// Default lexical accelerator. Hosts may attach a process-local cache;
    /// otherwise a shared cache is used unless `MEMORA_MAXSCORE=0`.
    #[cfg(feature = "maxscore")]
    pub fn disable_maxscore() {
        MAXSCORE_DISABLED.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    #[cfg(feature = "maxscore")]
    pub(crate) fn lexical_accelerator(&self) -> Option<&MaxScoreCache> {
        if MAXSCORE_DISABLED.load(std::sync::atomic::Ordering::Relaxed)
            || matches!(
                std::env::var("MEMORA_MAXSCORE").ok().as_deref(),
                Some("0" | "off" | "false" | "no")
            )
        {
            return None;
        }
        if let Some(cache) = self.maxscore {
            return Some(cache);
        }
        static CACHE: std::sync::OnceLock<MaxScoreCache> = std::sync::OnceLock::new();
        Some(CACHE.get_or_init(MaxScoreCache::default))
    }

    pub fn with_revision_path_rules(mut self, rules: RevisionPathRules) -> Self {
        self.revision_paths = rules;
        self
    }
    /// A workbench or a persistent code-search server can amortize loading
    /// the matrix. A one-shot CLI keeps the bounded streaming path.
    #[cfg(feature = "local-model")]
    pub fn with_cache(mut self, cache: &'a VectorCache) -> Self {
        self.cache = Some(cache);
        self
    }
    #[cfg(feature = "local-model")]
    pub fn with_query_encoder(mut self, encoder: &'a QueryEncoder<'a>) -> Self {
        self.encoder = Some(encoder);
        self
    }
    #[cfg(feature = "local-model")]
    pub fn with_refinement(mut self, enabled: bool) -> Self {
        self.refine = enabled;
        self
    }
    pub fn with_expansion(mut self, enabled: bool) -> Self {
        self.expand = enabled;
        self
    }
    /// Opt into purpose retrieval and module vocabulary feedback.
    pub fn with_modules(mut self, enabled: bool) -> Self {
        self.modules = enabled;
        self
    }
    pub fn refresh(&self) -> Result<Report> {
        self.refresh_tree(&TrackedTree::read(self.project)?, |_, _| Ok(()))
    }

    /// A failing progress callback cancels this refresh and rolls it back.
    pub fn refresh_tree(
        &self,
        tree: &TrackedTree,
        progress: impl FnMut(usize, usize) -> Result<()>,
    ) -> Result<Report> {
        self.refresh_watched(tree, None, progress)
    }

    /// Only a continuous watcher may reuse unchanged file stamps. Explicit
    /// refreshes always hash the working bytes.
    pub fn refresh_watched(
        &self,
        tree: &TrackedTree,
        checks: Option<&mut FileChecks>,
        progress: impl FnMut(usize, usize) -> Result<()>,
    ) -> Result<Report> {
        self.refresh_inner(tree, checks, progress, false, true)
    }

    /// Explicit maintenance also compacts existing and shared FTS indexes.
    pub fn refresh_and_optimize(&self) -> Result<Report> {
        self.refresh_inner(
            &TrackedTree::read(self.project)?,
            None,
            |_, _| Ok(()),
            true,
            true,
        )
    }

    fn refresh_inner(
        &self,
        tree: &TrackedTree,
        checks: Option<&mut FileChecks>,
        mut progress: impl FnMut(usize, usize) -> Result<()>,
        optimize: bool,
        count_rows: bool,
    ) -> Result<Report> {
        let mut timer = IndexTimer::start();
        let root = Path::new(self.project);
        ensure!(
            root == tree.root && root.canonicalize()? == root,
            "project directory changed"
        );
        let total = tree.file_count();
        progress(0, total)?;
        memora_storage::apply_sql(self.db, include_str!("schema.sql"))?;
        // First-ready writes thousands of FTS and graph rows in one commit.
        // Raise the page cache and defer WAL checkpoints for that bulk path.
        // Restore the caller's connection settings afterwards: this
        // connection also serves later authoritative writes.
        let _bulk = BulkWritePragmas::apply(self.db)?;
        let projection_active =
            revision::projection::is_active(self.db, self.project).unwrap_or(false);
        let tx = rusqlite::Transaction::new_unchecked(
            self.db,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        migrate(&tx)?;
        postings::migrate(&tx)?;
        let cache = blob::Cache::open(&tx, &tree.repository)?;
        // A legacy row or changed parser is re-extracted and re-bound.
        let mut previous = tx
            .prepare(
                "SELECT f.path,CASE WHEN r.file IS NULL OR (b.version=?2 AND b.repository=?3) THEN f.digest ELSE '' END
              FROM code_file f LEFT JOIN code_blob_ref r ON r.file=f.id
              LEFT JOIN code_blob b ON b.id=r.blob WHERE f.project=?1",
            )?
            .query_map(
                params![self.project, blob::version(), tree.repository],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )?
            .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
        // Reparse supported source files without a blob reference, including
        // former SQL documents and legacy symbols missing behavior summaries.
        let document_rows = tx
            .prepare(
                "SELECT f.path FROM code_file f
                 LEFT JOIN code_blob_ref r ON r.file=f.id
                 WHERE f.project=? AND r.file IS NULL",
            )?
            .query_map([self.project], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for path in document_rows {
            if parse::supports(Path::new(&path)) && !tree::text_file(Path::new(&path)) {
                previous.insert(path, String::new());
            }
        }
        let incremental = !previous.is_empty();
        // Snapshot the proof before the first mutation fires the certificate
        // invalidation triggers. A trusted proof attests that unchanged rows
        // still correspond to their parse products, so only changed source
        // fragments need to be hashed again.
        let certificate = if incremental {
            revision_reuse::index_certificate(&tx, self.project, &tree.repository)?
        } else {
            None
        };
        let trusted_relation_inputs =
            !incremental || certificate.as_ref().is_some_and(|proof| proof.trusted);
        let maintain_projection = trusted_relation_inputs && projection_active;
        let mut projections = revision::projection::Updates::default();
        let mut lsh_candidates = certificate.as_ref().and_then(|proof| proof.lsh_candidates);
        let mut relation_inputs = if incremental {
            certificate.map(|proof| proof.inputs)
        } else {
            Some(revision_reuse::Inputs::default())
        };
        let mut changes = incremental.then(graph::Changes::default);
        let mut strict_local_relink = true;
        let mut replaced_source = false;
        let mut report = Report {
            skipped: tree.skipped,
            ..Report::default()
        };
        let mut remaining = previous
            .keys()
            .map(String::as_str)
            .collect::<std::collections::BTreeSet<_>>();
        let mut done = 0;
        let mut hashes = BTreeMap::new();
        timer.lap("refresh.setup", previous.len());
        tree.parse_files(&cache, &previous, checks.as_deref(), |path, change| {
            progress(done, total)?;
            done += 1;
            match change {
                tree::Change::Skipped => report.skipped += 1,
                tree::Change::Unchanged => {
                    if checks.is_some() {
                        hashes.insert(path.to_owned(), previous[path].clone());
                    }
                    remaining.remove(path);
                    report.reused += 1;
                }
                tree::Change::Document { digest, src } => {
                    if checks.is_some() {
                        hashes.insert(path.to_owned(), digest.clone());
                    }
                    if remaining.remove(path) {
                        tx.execute(
                            "DELETE FROM code_file WHERE project=? AND path=?",
                            params![self.project, path],
                        )?;
                    }
                    tx.execute(
                        "INSERT INTO code_file(project,path,digest) VALUES(?,?,?)",
                        params![self.project, path, digest],
                    )?;
                    let file = tx.last_insert_rowid();
                    let text = src
                        .lines()
                        .filter(|line| !memora_storage::sensitive(line))
                        .map(search::terms)
                        .collect::<Vec<_>>()
                        .join("\n");
                    tx.execute(
                        "INSERT INTO code_text(rowid,path,body) VALUES(?,?,?)",
                        params![file, search::terms(path), text],
                    )?;
                    report.updated += 1;
                }
                entry => {
                    let (blob, parsed) = match entry {
                        tree::Change::Cached(id) => {
                            report.blob_hits += 1;
                            (id, blob::Cache::load(&tx, id)?)
                        }
                        tree::Change::Updated(key, parsed, payload, segments) => {
                            report.parsed += 1;
                            (
                                blob::Cache::store_prepared(
                                    &tx,
                                    &tree.repository,
                                    key,
                                    payload,
                                    &segments,
                                )?,
                                parsed,
                            )
                        }
                        _ => unreachable!(),
                    };
                    if checks.is_some() {
                        hashes.insert(path.to_owned(), parsed.digest.clone());
                    }
                    let projection = if let Some(inputs) = &mut relation_inputs {
                        let fragment = inputs.add_source(
                            path,
                            &parsed.symbols,
                            &parsed.imports,
                            &parsed.impls,
                            parsed.package.as_deref(),
                        )?;
                        if maintain_projection {
                            revision::projection::PreparedSource::build(
                                path,
                                &parsed.digest,
                                fragment,
                                &parsed.symbols,
                                &parsed.imports,
                            )
                            .ok()
                            .flatten()
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    let replace = remaining.remove(path);
                    if !(replace
                        && blob::Cache::rebind_equivalent(
                            &tx,
                            self.project,
                            path,
                            blob,
                            &parsed.digest,
                        )?)
                    {
                        if let Some(delta) = &mut changes
                            && (!replace || !delta.replacing(&tx, self.project, path, &parsed)?)
                        {
                            changes = None;
                        }
                        let mut write = IndexTimer::start();
                        let (reused, declarations_unchanged) =
                            self.replace_file(path, parsed, replace, blob, changes.as_mut())?;
                        report.reused_vectors += reused;
                        strict_local_relink &= declarations_unchanged;
                        write.lap("file.insert", 1);
                        replaced_source = true;
                    }
                    if let Some(projection) = projection {
                        projections.push(path, projection);
                    }
                    if incremental {
                        report.changed_paths.push(path.to_owned());
                    }
                    report.updated += 1;
                }
            }
            Ok(())
        })?;
        progress(total, total)?;
        // Manifests are digest-only rows. They are not parsed or embedded, but
        // path-dependency edges must be able to prove the tracked file is current.
        let manifests = tree.manifests()?;
        for (manifest, src) in &manifests {
            let Some(path) = manifest.to_str() else {
                continue;
            };
            let hash = digest(src);
            let known = remaining.remove(path);
            if previous.get(path) == Some(&hash) {
                report.reused += 1;
                continue;
            }
            changes = None;
            if known {
                tx.execute(
                    "DELETE FROM code_file WHERE project=? AND path=?",
                    params![self.project, path],
                )?;
            }
            tx.execute(
                "INSERT INTO code_file(project,path,digest) VALUES(?,?,?)",
                params![self.project, path, hash],
            )?;
            go::record_module(&tx, tx.last_insert_rowid(), manifest, src)?;
            report.updated += 1;
        }
        for path in remaining {
            changes = None;
            if let Some(inputs) = &mut relation_inputs {
                inputs.remove_source(path);
            }
            if incremental {
                report.changed_paths.push(path.to_owned());
            }
            report.removed += tx.execute(
                "DELETE FROM code_file WHERE project=? AND path=?",
                params![self.project, path],
            )?;
        }
        timer.lap("refresh.files", total);
        if let Some(delta) = changes.as_mut() {
            delta.trust_derived(
                trusted_relation_inputs && strict_local_relink,
                lsh_candidates,
            );
        }
        let local = changes.is_some();
        let changed = report.updated > 0 || report.removed > 0;
        if changed && (!local || !report.changed_paths.is_empty()) {
            tx.execute("DELETE FROM code_blob WHERE NOT EXISTS (SELECT 1 FROM code_blob_ref WHERE blob=code_blob.id)",[])?;
            // Collect only after the new blobs have linked unchanged segments.
            tx.execute("DELETE FROM code_trigram WHERE NOT EXISTS (SELECT 1 FROM code_trigram_ref WHERE segment=code_trigram.id)",[])?;
        }
        let relinked = changed && (!local || replaced_source);
        if relinked {
            let mut paths = resolve::PathDeps::default();
            for (manifest, src) in &manifests {
                paths.collect(manifest, src);
            }
            (report.relinked_calls, lsh_candidates) =
                graph::link_scope(&tx, self.project, &paths, changes)?;
        }
        if changed {
            // A full link over trusted raw rows establishes fresh evidence.
            // A local link does so only when all replaced symbols preserved
            // their declarations, imports and ids (the dependency-filtered
            // path). The wider name-filtered heuristic is not a proof.
            // A snapshot-only certificate may survive an equivalent rebind
            // or inert documentation edit, but not changes requiring linking.
            let certified_relink = trusted_relation_inputs && (!local || strict_local_relink);
            if let Some(inputs) = relation_inputs
                && (!relinked || certified_relink)
            {
                revision_reuse::certify_index(
                    &tx,
                    self.project,
                    &tree.repository,
                    inputs,
                    &manifests,
                    trusted_relation_inputs,
                    lsh_candidates,
                )?;
            } else {
                revision_reuse::revoke(&tx, self.project)?;
            }
        }
        report.incremental = incremental;
        timer.lap("refresh.graph", report.updated);
        progress(total, total)?;
        report.modules = self.refresh_modules(changed, local.then_some(&report.changed_paths))?;
        timer.lap("refresh.modules", report.modules);
        #[cfg(feature = "local-model")]
        {
            report.cache_hits = self.refresh_bindings(tree, changed, || progress(total, total))?;
        }
        timer.lap("refresh.rebind", report.cache_hits);
        if count_rows {
            report.linked_imports = tx.query_row(
                "SELECT count(*) FROM code_import i JOIN code_file f ON f.id=i.file
             WHERE f.project=? AND i.target IS NOT NULL",
                [self.project],
                |r| r.get::<_, i64>(0),
            )? as usize;
            report.linked_calls = tx.query_row(
                "SELECT count(*) FROM code_call c JOIN code_symbol s ON s.id=c.caller
             JOIN code_file f ON f.id=s.file WHERE f.project=? AND c.target IS NOT NULL",
                [self.project],
                |r| r.get::<_, i64>(0),
            )? as usize;
            report.symbols = tx.query_row(
            "SELECT count(*) FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=?",
            [self.project],
            |r| r.get::<_, i64>(0),
        )? as usize;
            report.chunks = tx.query_row(
                "SELECT count(*) FROM code_chunk c JOIN code_symbol s ON s.id=c.symbol
             JOIN code_file f ON f.id=s.file WHERE f.project=?",
                [self.project],
                |r| r.get::<_, i64>(0),
            )? as usize;
            progress(total, total)?;
            timer.lap("refresh.count", report.symbols);
        }
        // A parser upgrade replaces the old postings with deletes + inserts.
        // Merge once at the end, never on ordinary saves or watcher polls.
        // FTS tables span projects, so shared databases require explicit opt-in.
        // The workbench watcher must yield to foreground writes. SQLite
        // cannot call its progress callback inside a full segment merge.
        let bulk_reparse = checks.is_none()
            && report.updated > 32
            && previous.len() > 32
            && previous.values().filter(|digest| digest.is_empty()).count() > previous.len() / 2;
        // A first build writes every posting in parser order and leaves the
        // same fragmented segments as a bulk reparse. Compact those two tables
        // once, still skipping ordinary saves and shared databases.
        let first_build = checks.is_none() && previous.is_empty() && report.updated > 32;
        if optimize
            || ((bulk_reparse || first_build)
                && !tx
                    .prepare("SELECT 1 FROM code_file WHERE project<>? LIMIT 1")?
                    .exists([self.project])?)
        {
            tx.execute_batch(
                "INSERT INTO code_terms(code_terms) VALUES('optimize');
                 INSERT INTO code_passages(code_passages) VALUES('optimize');
                 INSERT INTO code_functions(code_functions) VALUES('optimize');",
            )?;
            timer.lap("refresh.fts_optimize", report.chunks);
            progress(total, total)?;
        }
        if changed {
            let sidecar = sidecar::enrich(&tx, self.project, root);
            timer.lap("refresh.sidecar", sidecar.linked);
            let _ = sidecar.source;
            if count_rows {
                report.linked_calls = tx.query_row(
                    "SELECT count(*) FROM code_call c JOIN code_symbol s ON s.id=c.caller
                     JOIN code_file f ON f.id=s.file WHERE f.project=? AND c.target IS NOT NULL",
                    [self.project],
                    |r| r.get::<_, i64>(0),
                )? as usize;
            }
        }
        #[cfg(feature = "maxscore")]
        if self.lexical_accelerator().is_some()
            && self.document_lookup()? == postings::Lookup::Single
        {
            // Ranked IDs scatter across large rows with snippets and bodies.
            // Keep their ownership checks on small pages even on a cold DB.
            tx.execute_batch(
                "CREATE INDEX IF NOT EXISTS code_max_owners ON code_symbol(id,file);
                CREATE INDEX IF NOT EXISTS code_max_chunks ON code_chunk(id,symbol);",
            )?;
            let built = memora_maxscore::refresh(&tx)?;
            timer.lap("refresh.maxscore", built.documents);
            timer.lap("refresh.maxscore_shards", built.shards);
        }
        if search::offline::enabled() {
            let added = search::offline::refresh(&tx, self.project)?;
            timer.lap("refresh.gloss", added);
        }
        tx.commit()?;
        // A cache write may implicitly roll back a SQLite transaction. Keep
        // optional projections out of the authoritative index commit.
        let _ = projections.store(self.db, self.project);
        if let Some(checks) = checks {
            *checks = FileChecks::record(tree, &hashes);
        }
        timer.lap("refresh.commit", report.updated);
        Ok(report)
    }

    fn replace_file(
        &self,
        path: &str,
        parsed: tree::ParsedFile,
        replace: bool,
        blob: i64,
        changes: Option<&mut graph::Changes>,
    ) -> Result<(usize, bool)> {
        let mut reused = 0;
        let mut docs = self.documents(blob, path, &parsed)?;
        let assigned = identity::assign_ids(path, &parsed.symbols);
        let plan = if replace {
            refresh::Plan::load(self.db, self.project, path, blob, &parsed, &assigned)?
        } else {
            None
        };
        let declarations_unchanged = plan
            .as_ref()
            .is_some_and(|plan| plan.declarations_unchanged);
        if let Some(changes) = changes {
            changes.capture_dependencies(self.db, plan.as_ref())?;
        }
        let tree::ParsedFile {
            digest,
            symbols,
            imports,
            impls,
            package,
        } = parsed;
        #[cfg(feature = "local-model")]
        let retained = if replace {
            self.file_vectors(path)?
        } else {
            Default::default()
        };
        let (file, mut edits) = if let Some(plan) = plan {
            blob::Cache::rebind(self.db, plan.file, blob, &digest)?;
            (plan.file, plan.edits.into_iter())
        } else {
            if replace {
                self.db.execute(
                    "DELETE FROM code_file WHERE project=? AND path=?",
                    params![self.project, path],
                )?;
            }
            self.db
                .prepare_cached("INSERT INTO code_file(project,path,digest) VALUES(?,?,?)")?
                .execute(params![self.project, path, digest])?;
            let file = self.db.last_insert_rowid();
            tree::record_package(self.db, file, package.as_deref())?;
            self.db
                .prepare_cached("INSERT INTO code_blob_ref(file,blob) VALUES(?,?)")?
                .execute(params![file, blob])?;
            for binding in imports {
                self.db.prepare_cached(
                    "INSERT OR IGNORE INTO code_import(file,local,module,original,line) VALUES(?,?,?,?,?)",
                )?.execute(params![file, binding.local, binding.module, binding.original, binding.line as i64])?;
            }
            for item in impls {
                self.db
                    .prepare_cached(
                        "INSERT OR IGNORE INTO code_impl(file,trait_name,type_name,line) VALUES(?,?,?,?)",
                    )?
                    .execute(params![file, item.trait_name, item.type_name, item.line as i64])?;
            }
            (file, Vec::new().into_iter())
        };
        for (sym, stable) in symbols.into_iter().zip(assigned) {
            let doc = docs.symbols.next();
            let id = match edits.next() {
                Some(refresh::Edit::Keep) => {
                    // The donor's documents still follow the full extraction order.
                    if !sym.chunks.is_empty() {
                        docs.chunks.nth(sym.chunks.len() - 1);
                    }
                    continue;
                }
                Some(refresh::Edit::Replace(id)) => {
                    self.db
                        .prepare_cached("DELETE FROM code_symbol WHERE id=?")?
                        .execute([id])?;
                    Some(id)
                }
                None => None,
            };
            let snippet = sym
                .chunks
                .first()
                .and_then(|c| c.body.lines().find(|line| !line.trim().is_empty()))
                .unwrap_or("")
                .chars()
                .take(160)
                .collect::<String>();
            let calls = sym
                .calls
                .iter()
                .map(|c| &c.name)
                .collect::<std::collections::BTreeSet<_>>();
            self.db.prepare_cached(
                "INSERT INTO code_symbol(id,file,name,qualified,kind,first_line,last_line,snippet,calls,is_test,stable_id,signature,body_hash,fts,project,facts,flow,similarity_sketch)
                 VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            )?.execute(params![
                id, file, sym.name, sym.qualified, sym.kind, sym.start as i64, sym.end as i64,
                snippet, serde_json::to_string(&calls)?, sym.is_test, stable, sym.signature, sym.body_hash, doc, self.project, serde_json::to_string(&sym.facts)?, serde_json::to_string(&sym.flow)?,
                sym.similarity_sketch.as_ref().map(similarity::Sketch::encode)
            ])?;
            let id = self.db.last_insert_rowid();
            if !sym.behavior.is_empty() {
                self.db
                    .prepare_cached("INSERT INTO code_behavior(symbol,summary) VALUES(?,?)")?
                    .execute(params![id, sym.behavior])?;
            }
            if let [(route, tag)] = sym.http.endpoints.as_slice() {
                self.db
                    .prepare_cached("INSERT INTO code_endpoint VALUES(?,?,?)")?
                    .execute(params![id, route, tag])?;
            }
            for (name, line, op) in &sym.http.requests {
                self.db
                    .prepare_cached("INSERT OR IGNORE INTO code_request VALUES(?,?,?,?)")?
                    .execute(params![
                        id,
                        name,
                        *line as i64,
                        blake3::hash(op.as_bytes()).as_bytes()
                    ])?;
            }
            for arm in &sym.http.branches {
                self.db
                    .prepare_cached("INSERT OR IGNORE INTO code_arm VALUES(?,?,?,?,?,?,?,?,?)")?
                    .execute(params![
                        id,
                        arm.route,
                        arm.tag,
                        arm.operation,
                        blake3::hash(arm.operation.as_bytes()).as_bytes(),
                        arm.line as i64,
                        arm.site as i64,
                        arm.name,
                        arm.receiver
                    ])?;
            }
            if doc.is_none() {
                functions::insert(self.db, id, &sym)?;
                // Keep FTS writes out of nested trigger savepoints.
                self.db
                    .prepare_cached("INSERT INTO code_names3(rowid,qualified) VALUES(?,?)")?
                    .execute(params![id, sym.qualified])?;
            }
            for site in &sym.calls {
                self.db
                    .prepare_cached(
                        "INSERT INTO code_call(caller,name,receiver,line,col,inference,inferred_type,returned) VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(caller,name,receiver,line,col) DO NOTHING",
                    )?
                    .execute(params![
                        id,
                        site.name,
                        site.receiver,
                        site.line as i64,
                        site.col as i64,
                        site.inference,
                        site.inferred_type,
                        site.returned
                    ])?;
            }
            relations::insert_sites(self.db, id, &sym)?;
            let mut body = String::new();
            if doc.is_none()
                && let Some(c) = sym.chunks.first()
            {
                body.push_str(&c.prefix);
            }
            for chunk in sym.chunks {
                let passage = docs.chunks.next();
                if passage.is_none() {
                    body.push(' ');
                    body.push_str(&chunk.body);
                }
                #[cfg(feature = "local-model")]
                let (vector, model) = retained.lookup(path, &sym.qualified, &chunk);
                #[cfg(not(feature = "local-model"))]
                let (vector, model): (Option<&[u8]>, Option<&str>) = (None, None);
                reused += usize::from(vector.is_some());
                self.db.prepare_cached(
                    "INSERT INTO code_chunk(symbol,first_line,last_line,body,prefix,vector,model,fts,project)
                     VALUES(?,?,?,?,?,?,?,?,?)",
                )?.execute(params![
                    id, chunk.first as i64, chunk.last as i64, chunk.body, chunk.prefix, vector, model, passage, self.project
                ])?;
                if passage.is_some() {
                    continue;
                }
                self.db
                    .prepare_cached(
                        "INSERT INTO code_passages(rowid,symbol,path,body) VALUES(?,?,?,?)",
                    )?
                    .execute(params![
                        self.db.last_insert_rowid(),
                        search::terms(&sym.qualified),
                        search::terms(path),
                        search::terms(&format!("{} {}", chunk.prefix, chunk.body))
                    ])?;
            }
            if doc.is_some() {
                continue;
            }
            self.db
                .prepare_cached("INSERT INTO code_terms(rowid,symbol,path,body) VALUES(?,?,?,?)")?
                .execute(params![
                    id,
                    search::terms(&sym.qualified),
                    search::terms(path),
                    search::terms(&body)
                ])?;
        }

        Ok((reused, declarations_unchanged))
    }

    pub fn commit_change(&self, rev: &str) -> Result<(CommitInfo, ChangeSet)> {
        let repo = GitRepo::open(self.project)?;
        let info = repo.commit(rev)?;
        let parent = info
            .parents
            .first()
            .cloned()
            .unwrap_or_else(|| info.id.clone());
        let set = if info.parents.is_empty() {
            diff::diff_root(Some(self.db), &repo, &info.id)?
        } else {
            diff::diff_refs(Some(self.db), &repo, &parent, &info.id)?
        };
        Ok((info, set))
    }

    pub fn diff_change(&self, base: &str, head: &str) -> Result<ChangeSet> {
        let repo = GitRepo::open(self.project)?;
        diff::diff_refs(Some(self.db), &repo, base, head)
    }
}

#[cfg(test)]
mod incremental_certificate_tests {
    use super::*;
    use crate::revision::RevisionDepth;
    use std::{fs, process::Command};

    fn git(root: &Path, args: &[&str]) -> Result<()> {
        ensure!(
            Command::new("git")
                .current_dir(root)
                .args(args)
                .status()?
                .success(),
            "git {args:?}"
        );
        Ok(())
    }

    fn commit(root: &Path) -> Result<()> {
        git(root, &["add", "."])?;
        git(
            root,
            &["-c", "commit.gpgsign=false", "commit", "-qm", "edit"],
        )
    }

    fn project(files: &[(&str, &str)]) -> Result<tempfile::TempDir> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        git(root, &["init", "-q"])?;
        git(root, &["config", "user.email", "test@example.invalid"])?;
        git(root, &["config", "user.name", "Test"])?;
        for (path, source) in files {
            fs::write(root.join(path), source)?;
        }
        commit(root)?;
        Ok(dir)
    }

    fn assert_certified_snapshot(db: &Connection, repo: &GitRepo) -> Result<()> {
        let rev = repo.resolve("HEAD")?;
        let selected = RevisionPathRules::default().select(repo, &rev)?;
        let expected =
            RevisionGraph::load_selected(repo, &rev, None, &selected, RevisionDepth::Resolved)?;
        assert!(revision_reuse::can_reuse(db, repo, &expected, &selected)?);
        let actual =
            RevisionGraph::load_selected(repo, &rev, Some(db), &selected, RevisionDepth::Resolved)?;
        assert_eq!(actual.files, expected.files);
        assert_eq!(actual.externals, expected.externals);
        assert_eq!(actual.manifests, expected.manifests);
        assert_eq!(
            serde_json::to_value(&actual.symbols)?,
            serde_json::to_value(&expected.symbols)?
        );
        assert_eq!(
            serde_json::to_value(&actual.relations)?,
            serde_json::to_value(&expected.relations)?
        );
        Ok(())
    }

    #[test]
    fn certified_source_projection_preserves_order_and_repairs_cache() -> Result<()> {
        let source = "from helper import run as one, run as two\ndef entry():\n    return one() + one() + two()\n";
        let updated = "from helper import run as one, run as two\ndef entry():\n    return two() + two() + one()\n";
        let dir = project(&[
            ("main.py", source),
            ("helper.py", "def run():\n    return 1\n"),
            ("README.md", "Docs\n"),
        ])?;
        let root = dir.path().canonicalize()?;
        let project = root.to_str().unwrap();
        let repo = GitRepo::open(project)?;
        let store = tempfile::tempdir()?;
        let path = store.path().join("projection.sqlite3");
        {
            let db = Connection::open(&path)?;
            CodeIndex::new(&db, project).refresh()?;
        }
        // Use a new DB connection, rather than relying on in-memory parse state.
        let db = Connection::open(&path)?;
        let check = |expect_projection: bool| -> Result<()> {
            let rev = repo.resolve("HEAD")?;
            let selected = RevisionPathRules::default().select(&repo, &rev)?;
            let expected = RevisionGraph::load_selected(
                &repo,
                &rev,
                None,
                &selected,
                RevisionDepth::Resolved,
            )?;
            let blobs = repo.tree_blobs(&rev, &selected.source)?;
            let manifests = repo
                .tree_blobs(&rev, &selected.manifests)?
                .into_iter()
                .map(|(path, src)| (std::path::PathBuf::from(path), src))
                .collect::<Vec<_>>();
            assert_eq!(
                RevisionGraph::try_project(&db, &repo, &blobs, &manifests)
                    .ok()
                    .flatten()
                    .is_some(),
                expect_projection,
                "unexpected projection path"
            );
            let actual = RevisionGraph::load_selected_for_cache(
                &repo,
                &rev,
                Some(&db),
                &selected,
                RevisionDepth::Resolved,
            )?;
            assert!(actual.parsed.is_empty());
            assert_eq!(
                serde_json::to_vec(&actual.unresolved_calls)?,
                serde_json::to_vec(&expected.unresolved_calls)?
            );
            assert_eq!(actual.files, expected.files);
            assert_eq!(actual.externals, expected.externals);
            assert_eq!(actual.manifests, expected.manifests);
            assert_eq!(
                serde_json::to_vec(&actual.symbols)?,
                serde_json::to_vec(&expected.symbols)?
            );
            assert_eq!(
                serde_json::to_vec(&actual.relations)?,
                serde_json::to_vec(&expected.relations)?
            );
            // Same-line call sites are distinct in the immutable graph even
            // though the resolution lookup deliberately coalesces columns.
            let matching = actual
                .relations
                .iter()
                .filter(|r| {
                    r.kind == "CALLS" && r.from_id.contains(":entry") && r.call_name == "one"
                })
                .count();
            assert!(matching > 0);
            Ok(())
        };
        check(false)?;
        check(true)?;
        // A prior writer's projection and relation certificate versions must
        // be treated as misses, then renewed from the same Code Graph index.
        db.execute(
            "UPDATE code_graph_projection SET version=zeroblob(32) WHERE file IN
             (SELECT id FROM code_file WHERE project=?)",
            [project],
        )?;
        db.execute(
            "UPDATE code_relation_certificate SET version=zeroblob(32) WHERE project=?",
            [project],
        )?;
        check(false)?;
        check(true)?;
        let projection_checksums = || -> Result<BTreeMap<String, Vec<u8>>> {
            Ok(db
                .prepare(
                    "SELECT f.path,p.checksum FROM code_graph_projection p
                          JOIN code_file f ON f.id=p.file WHERE f.project=?",
                )?
                .query_map([project], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?)
        };
        let original_checksums = projection_checksums()?;
        assert_eq!(original_checksums.len(), 2);
        fs::write(root.join("main.py"), updated)?;
        let tree = TrackedTree::read(project)?;
        let mut completed = 0;
        let cancelled = CodeIndex::new(&db, project).refresh_tree(&tree, |done, total| {
            if done == total {
                completed += 1;
            }
            // Cancel after the new projection is prepared and the certificate written.
            ensure!(completed < 2, "cancelled");
            Ok(())
        });
        assert!(cancelled.is_err());
        assert_eq!(completed, 2);
        assert_eq!(projection_checksums()?, original_checksums);
        check(true)?;
        let old_helper: Vec<u8> = db.query_row(
            "SELECT p.checksum FROM code_graph_projection p JOIN code_file f ON f.id=p.file
             WHERE f.project=? AND f.path='helper.py'",
            [project],
            |r| r.get(0),
        )?;
        fs::write(root.join("main.py"), updated)?;
        commit(&root)?;
        assert_eq!(CodeIndex::new(&db, project).refresh()?.parsed, 1);
        check(true)?;
        let helper: Vec<u8> = db.query_row(
            "SELECT p.checksum FROM code_graph_projection p JOIN code_file f ON f.id=p.file
             WHERE f.project=? AND f.path='helper.py'",
            [project],
            |r| r.get(0),
        )?;
        assert_eq!(helper, old_helper);

        // SQLite can end an entire transaction on a cache write failure.
        // An optional projection must never roll back or partly apply the
        // authoritative index update, including its new trusted certificate.
        db.execute_batch(
            "CREATE TRIGGER fail_projection BEFORE INSERT ON code_graph_projection
             BEGIN SELECT RAISE(ROLLBACK,'projection write failed'); END;",
        )?;
        fs::write(root.join("main.py"), source)?;
        commit(&root)?;
        assert_eq!(CodeIndex::new(&db, project).refresh()?.updated, 1);
        assert_certified_snapshot(&db, &repo)?;
        check(false)?;
        assert!(db.query_row(
            "SELECT trusted FROM code_relation_certificate WHERE project=?",
            [project],
            |r| r.get::<_, bool>(0),
        )?);
        db.execute_batch("DROP TRIGGER fail_projection")?;
        check(false)?;
        check(true)?;
        fs::write(root.join("main.py"), updated)?;
        commit(&root)?;
        CodeIndex::new(&db, project).refresh()?;
        check(true)?;

        // A damaged or missing optional projection cannot silently omit
        // parser sites. The full certified path repairs it for future reads.
        db.execute(
            "UPDATE code_graph_projection SET payload=x'00' WHERE file IN
             (SELECT id FROM code_file WHERE project=? AND path='main.py')",
            [project],
        )?;
        check(false)?;
        check(true)?;
        db.execute_batch("DROP TABLE code_graph_projection")?;
        check(false)?;
        check(true)?;

        // A valid payload with an obsolete proof binding is also a miss.
        db.execute(
            "UPDATE code_graph_projection SET fragment=zeroblob(32) WHERE file IN
             (SELECT id FROM code_file WHERE project=? AND path='main.py')",
            [project],
        )?;
        check(false)?;
        check(true)?;

        // A rename removes the old file and its projection and establishes
        // new path-bound evidence. It must not disturb the unchanged source.
        fs::rename(root.join("main.py"), root.join("renamed.py"))?;
        commit(&root)?;
        assert_eq!(CodeIndex::new(&db, project).refresh()?.removed, 1);
        check(true)?;
        let renamed = projection_checksums()?;
        assert_eq!(renamed.len(), 2);
        assert!(!renamed.contains_key("main.py"));
        assert_eq!(renamed.get("helper.py"), Some(&old_helper));
        assert!(renamed.contains_key("renamed.py"));
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM code_graph_projection p LEFT JOIN code_file f
                 ON f.id=p.file WHERE f.id IS NULL",
                [],
                |r| r.get::<_, i64>(0),
            )?,
            0
        );
        fs::rename(root.join("renamed.py"), root.join("main.py"))?;
        commit(&root)?;
        assert_eq!(CodeIndex::new(&db, project).refresh()?.removed, 1);
        check(true)?;

        // An output-only certificate is insufficient to skip input validation.
        db.execute(
            "UPDATE code_relation_certificate SET trusted=0 WHERE project=?",
            [project],
        )?;
        check(false)?;

        // A working-tree edit whose digest differs from HEAD is not a committed
        // projection, even if the live index has been refreshed.
        fs::write(root.join("main.py"), source)?;
        CodeIndex::new(&db, project).refresh()?;
        check(false)?;
        Ok(())
    }

    #[test]
    fn declaration_stable_edits_keep_the_relation_certificate() -> Result<()> {
        let dir = project(&[
            (
                "lib.rs",
                "mod worker;\nuse worker::work;\npub fn caller() -> i32 { work() }\n",
            ),
            (
                "worker.rs",
                "pub fn work() -> i32 { first() }\nfn first() -> i32 { 1 }\nfn other() -> i32 { 2 }\n",
            ),
            ("README.md", "Documentation\n"),
        ])?;
        let root = dir.path().canonicalize()?;
        let db = Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        let repo = GitRepo::open(root.to_str().unwrap())?;
        index.refresh()?;
        assert_certified_snapshot(&db, &repo)?;

        // Change the call and return flow without changing the declaration
        // index. The locality proof must cover both ends of the new edge.
        fs::write(
            root.join("worker.rs"),
            "pub fn work() -> i32 { other() }\nfn first() -> i32 { 1 }\nfn other() -> i32 { 2 }\n",
        )?;
        commit(&root)?;
        let report = index.refresh()?;
        assert!(report.incremental);
        assert_eq!(report.parsed, 1);
        assert_certified_snapshot(&db, &repo)?;

        fs::write(root.join("README.md"), "Updated documentation\n")?;
        commit(&root)?;
        assert_eq!(index.refresh()?.relinked_calls, 0);
        assert_certified_snapshot(&db, &repo)?;

        // The older certificate survives rollback even if the refresh
        // reaches writes and its SQL invalidation triggers have fired.
        fs::write(
            root.join("worker.rs"),
            "pub fn work() -> i32 { first() }\nfn first() -> i32 { 1 }\nfn other() -> i32 { 2 }\n",
        )?;
        let tree = TrackedTree::read(root.to_str().unwrap())?;
        let result = index.refresh_tree(&tree, |done, total| {
            ensure!(done != total, "cancelled");
            Ok(())
        });
        assert!(result.is_err());
        assert_certified_snapshot(&db, &repo)?;

        // A changed declaration requires the wider name-filter path. The
        // prior proof cannot be extended by that heuristic.
        fs::write(
            root.join("worker.rs"),
            "pub fn work(x: i32) -> i32 { x }\nfn first() -> i32 { 1 }\nfn other() -> i32 { 2 }\n",
        )?;
        commit(&root)?;
        index.refresh()?;
        let rev = repo.resolve("HEAD")?;
        let selected = RevisionPathRules::default().select(&repo, &rev)?;
        let expected =
            RevisionGraph::load_selected(&repo, &rev, None, &selected, RevisionDepth::Resolved)?;
        assert!(!revision_reuse::can_reuse(
            &db, &repo, &expected, &selected
        )?);
        Ok(())
    }

    #[test]
    fn lsh_index_and_candidate_proof_survive_reopen_and_rollback() -> Result<()> {
        let original =
            "def convert(value):\n    result = normalize(value)\n    return finalize(result)\n";
        let updated =
            "def convert(value):\n    result = transform(value + 1)\n    return finalize(result)\n";
        let other =
            "def other(value):\n    result = normalize(value)\n    return finalize(result)\n";
        let dir = project(&[("source.py", original), ("other.py", other)])?;
        let root = dir.path().canonicalize()?;
        let project = root.to_str().unwrap();
        let repo = GitRepo::open(project)?;
        let repository = crate::git::repository_key(&root)?;
        let store = tempfile::tempdir()?;
        let path = store.path().join("index.sqlite3");

        let check_count = |db: &Connection| -> Result<usize> {
            let proof = revision_reuse::index_certificate(db, project, &repository)?
                .expect("trusted index proof");
            assert!(proof.trusted);
            let count = similarity::index::count_project(db, project)?;
            assert_eq!(proof.lsh_candidates, Some(count));
            let indexes: i64 = db.query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='index' AND name GLOB 'code_lsh_v1_band_*'",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(indexes, 16);
            Ok(count)
        };
        {
            let db = Connection::open(&path)?;
            CodeIndex::new(&db, project).refresh()?;
            assert_eq!(check_count(&db)?, 1);
            assert_certified_snapshot(&db, &repo)?;
        }

        let db = Connection::open(&path)?;
        assert_eq!(check_count(&db)?, 1);
        let index = CodeIndex::new(&db, project);
        fs::write(root.join("source.py"), updated)?;
        let tree = TrackedTree::read(project)?;
        assert!(
            index
                .refresh_tree(&tree, |done, total| {
                    ensure!(done != total, "cancelled");
                    Ok(())
                })
                .is_err()
        );
        assert_eq!(check_count(&db)?, 1);
        assert_certified_snapshot(&db, &repo)?;
        commit(&root)?;
        assert_eq!(index.refresh()?.parsed, 1);
        let updated_count = check_count(&db)?;
        assert_certified_snapshot(&db, &repo)?;

        // A missing or altered count must not justify a local candidate proof.
        // Leave the source proof intact and exercise the full clone fallback.
        db.execute(
            "UPDATE code_relation_certificate SET fragments=CAST(json_set(CAST(fragments AS TEXT),'$.lsh_candidates',99999) AS BLOB) WHERE project=?",
            [project],
        )?;
        let proof = revision_reuse::index_certificate(&db, project, &repository)?
            .expect("source proof still valid");
        assert!(proof.trusted);
        assert!(proof.lsh_candidates.is_none());

        fs::write(root.join("source.py"), original)?;
        commit(&root)?;
        assert_eq!(index.refresh()?.parsed, 1);
        assert_eq!(check_count(&db)?, 1);
        assert_ne!(updated_count, 1);
        assert_certified_snapshot(&db, &repo)?;
        Ok(())
    }

    #[test]
    fn trusted_relink_recovers_certificate_after_source_inventory_change() -> Result<()> {
        let dir = project(&[("lib.rs", "pub fn entry() -> i32 { 1 }\n")])?;
        let root = dir.path().canonicalize()?;
        let db = Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        let repo = GitRepo::open(root.to_str().unwrap())?;
        index.refresh()?;

        // Appending a source file and removing it both require a full refresh
        // link. That link can certify the existing trusted rows in-place.
        fs::write(root.join("z.rs"), "pub fn added() -> i32 { 2 }\n")?;
        commit(&root)?;
        assert_eq!(index.refresh()?.parsed, 1);
        assert_certified_snapshot(&db, &repo)?;
        fs::remove_file(root.join("z.rs"))?;
        commit(&root)?;
        assert_eq!(index.refresh()?.removed, 1);
        assert_certified_snapshot(&db, &repo)?;
        Ok(())
    }

    #[test]
    fn snapshot_only_proof_survives_inert_edits_but_not_relinking() -> Result<()> {
        let dir = project(&[
            (
                "app.py",
                "from worker import run\ndef main():\n    return run()\n",
            ),
            ("worker.py", "def run():\n    return 1\n"),
            ("README.md", "Documentation\n"),
        ])?;
        let root = dir.path().canonicalize()?;
        let project = root.to_str().unwrap();
        let db = Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, project);
        let repo = GitRepo::open(project)?;
        index.refresh()?;
        assert_certified_snapshot(&db, &repo)?;
        db.execute(
            "UPDATE code_relation_certificate SET trusted=0 WHERE project=?",
            [project],
        )?;

        fs::write(root.join("README.md"), "Updated documentation\n")?;
        commit(&root)?;
        assert_eq!(index.refresh()?.relinked_calls, 0);
        assert_certified_snapshot(&db, &repo)?;
        assert!(!db.query_row(
            "SELECT trusted FROM code_relation_certificate WHERE project=?",
            [project],
            |row| row.get::<_, bool>(0),
        )?);

        fs::write(root.join("worker.py"), "def run():\n    return 2\n")?;
        commit(&root)?;
        assert_eq!(index.refresh()?.parsed, 1);
        let rev = repo.resolve("HEAD")?;
        let selected = RevisionPathRules::default().select(&repo, &rev)?;
        let expected =
            RevisionGraph::load_selected(&repo, &rev, None, &selected, RevisionDepth::Resolved)?;
        assert!(!revision_reuse::can_reuse(
            &db, &repo, &expected, &selected
        )?);
        Ok(())
    }
}
