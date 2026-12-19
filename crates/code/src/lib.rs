//! Project-bound Git working tree index, search and call graph. Independent of memory.
#[cfg(feature = "local-model")]
mod automatic;
mod blob;
mod chunk;
mod diff;
mod drift;
mod git;
mod go;
mod graph;
mod history;
mod identity;
mod impact;
mod imports;
mod lang;
mod modules;
mod navigation;
pub use navigation::{Navigation, NavigationOptions, NavigationSession, SourceSlice};
mod parse;
mod postings;
mod profile;
mod provenance;
mod query;
mod relations;
mod resolve;
mod resources;
mod revcache;
mod revision;
mod search;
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
pub use profile::{IndexProfile, IndexTimer};
pub use provenance::Provenance;
pub use query::{
    Capabilities, DefResult, ExplainResult, HealthDiagnostic, HealthReport, Neighbor,
    NeighborResult, SymbolCard,
};
pub use revision::{RevRelation, RevSymbol, RevisionGraph};
pub use tree::{FileChecks, TrackedTree};
#[cfg(feature = "local-model")]
mod vectors;
use anyhow::{Result, ensure};
#[cfg(feature = "local-model")]
pub use automatic::{AutoQueue, Batch};
use rusqlite::{Connection, params};
#[cfg(feature = "local-model")]
pub use search::VectorCache;
pub use search::{
    Dependencies, Dependency, Dispatch, Expansion, Hint, Hit, Location, Reference, Results,
};
use serde::Serialize;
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

pub struct CodeIndex<'a> {
    db: &'a Connection,
    project: &'a str,
    expand: bool,
    trace_ranks: bool,
    modules: bool,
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
        .filter(|s| !s.contains('\0')))
}
fn digest(src: &str) -> String {
    // v8 indexes Rust operation facts alongside the call graph.
    format!("v8:{}", blake3::hash(src.as_bytes()).to_hex())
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
        ("code_call", "inference", "TEXT"),
        ("code_call", "inferred_type", "TEXT"),
        ("code_call", "col", "INTEGER NOT NULL DEFAULT 0"),
        ("code_call", "resolution", "TEXT"),
        ("code_call", "confidence", "REAL"),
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
                forwarded INTEGER REFERENCES code_file ON DELETE SET NULL,
                declared INTEGER REFERENCES code_file ON DELETE SET NULL,
                PRIMARY KEY(caller,name,receiver,line,col));
             INSERT OR IGNORE INTO code_call_new(
                caller,name,receiver,line,col,target,inference,inferred_type,resolution,confidence,forwarded,declared)
             SELECT caller,name,receiver,line,COALESCE(col,0),target,inference,inferred_type,resolution,confidence,forwarded,declared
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
         CREATE INDEX IF NOT EXISTS code_forwarded_file ON code_call(forwarded) WHERE forwarded IS NOT NULL;
         CREATE INDEX IF NOT EXISTS code_declared_file ON code_call(declared) WHERE declared IS NOT NULL;"
    )?;
    Ok(())
}

impl<'a> CodeIndex<'a> {
    pub fn new(db: &'a Connection, project: &'a str) -> Self {
        Self {
            db,
            project,
            expand: true,
            trace_ranks: false,
            modules: false,
            #[cfg(feature = "local-model")]
            cache: None,
            #[cfg(feature = "local-model")]
            refine: false,
            #[cfg(feature = "local-model")]
            encoder: None,
        }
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
        self.refresh_inner(tree, checks, progress, false)
    }

    /// Explicit maintenance also compacts existing and shared FTS indexes.
    pub fn refresh_and_optimize(&self) -> Result<Report> {
        self.refresh_inner(&TrackedTree::read(self.project)?, None, |_, _| Ok(()), true)
    }

    fn refresh_inner(
        &self,
        tree: &TrackedTree,
        checks: Option<&mut FileChecks>,
        mut progress: impl FnMut(usize, usize) -> Result<()>,
        optimize: bool,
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
        let mut changes = incremental.then(graph::Changes::default);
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
                        tree::Change::Updated(key, parsed) => {
                            report.parsed += 1;
                            (
                                blob::Cache::store(&tx, &tree.repository, key, &parsed)?,
                                parsed,
                            )
                        }
                        _ => unreachable!(),
                    };
                    if checks.is_some() {
                        hashes.insert(path.to_owned(), parsed.digest.clone());
                    }
                    let replace = remaining.remove(path);
                    if let Some(delta) = &mut changes
                        && (!replace || !delta.replacing(&tx, self.project, path, &parsed)?)
                    {
                        changes = None;
                    }
                    let mut write = IndexTimer::start();
                    report.reused_vectors += self.replace_file(path, parsed, replace, blob)?;
                    write.lap("file.insert", 1);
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
            if incremental {
                report.changed_paths.push(path.to_owned());
            }
            report.removed += tx.execute(
                "DELETE FROM code_file WHERE project=? AND path=?",
                params![self.project, path],
            )?;
        }
        timer.lap("refresh.files", total);
        let local = changes.is_some();
        let changed = report.updated > 0 || report.removed > 0;
        if changed && (!local || !report.changed_paths.is_empty()) {
            tx.execute("DELETE FROM code_blob WHERE NOT EXISTS (SELECT 1 FROM code_blob_ref WHERE blob=code_blob.id)",[])?;
            // Collect only after the new blobs have linked unchanged segments.
            tx.execute("DELETE FROM code_trigram WHERE NOT EXISTS (SELECT 1 FROM code_trigram_ref WHERE segment=code_trigram.id)",[])?;
            let mut paths = resolve::PathDeps::default();
            for (manifest, src) in &manifests {
                paths.collect(manifest, src);
            }
            report.relinked_calls = graph::link_scope(&tx, self.project, &paths, changes)?;
            relations::link(&tx, self.project)?;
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
                 INSERT INTO code_passages(code_passages) VALUES('optimize');",
            )?;
            timer.lap("refresh.fts_optimize", report.chunks);
            progress(total, total)?;
        }
        tx.commit()?;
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
    ) -> Result<usize> {
        let mut reused = 0;
        let mut docs = self.documents(blob, path, &parsed)?;
        let tree::ParsedFile {
            digest,
            symbols,
            imports,
            impls,
        } = parsed;
        #[cfg(feature = "local-model")]
        let retained = if replace {
            self.file_vectors(path)?
        } else {
            Default::default()
        };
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
                .execute(params![
                    file,
                    item.trait_name,
                    item.type_name,
                    item.line as i64
                ])?;
        }
        let assigned = identity::assign_ids(path, &symbols);
        for (sym, stable) in symbols.into_iter().zip(assigned) {
            let doc = docs.symbols.next();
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
                "INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls,is_test,stable_id,signature,body_hash,fts,project,facts,flow)
                 VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            )?.execute(params![
                file, sym.name, sym.qualified, sym.kind, sym.start as i64, sym.end as i64,
                snippet, serde_json::to_string(&calls)?, sym.is_test, stable, sym.signature, sym.body_hash, doc, self.project, serde_json::to_string(&sym.facts)?, serde_json::to_string(&sym.flow)?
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
                // Keep FTS writes out of nested trigger savepoints.
                self.db
                    .prepare_cached("INSERT INTO code_names3(rowid,qualified) VALUES(?,?)")?
                    .execute(params![id, sym.qualified])?;
            }
            for site in &sym.calls {
                self.db
                    .prepare_cached(
                        "INSERT INTO code_call(caller,name,receiver,line,col,inference,inferred_type) VALUES(?,?,?,?,?,?,?) ON CONFLICT(caller,name,receiver,line,col) DO NOTHING",
                    )?
                    .execute(params![
                        id,
                        site.name,
                        site.receiver,
                        site.line as i64,
                        site.col as i64,
                        site.inference,
                        site.inferred_type
                    ])?;
            }
            for (kind, sites) in parse::relation_sites(&sym) {
                for site in sites {
                    self.db
                        .prepare_cached(
                            "INSERT INTO code_rel(src,kind,name,receiver,line) VALUES(?,?,?,?,?)
                             ON CONFLICT(src,kind,name,receiver,line) DO NOTHING",
                        )?
                        .execute(params![
                            id,
                            kind,
                            site.name,
                            site.receiver,
                            site.line as i64
                        ])?;
                }
            }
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

        Ok(reused)
    }

    pub fn commit_change(&self, rev: &str) -> Result<(CommitInfo, ChangeSet)> {
        revcache::ensure(self.db)?;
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
        revcache::ensure(self.db)?;
        let repo = GitRepo::open(self.project)?;
        diff::diff_refs(Some(self.db), &repo, base, head)
    }
}
