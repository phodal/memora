//! Project-bound Git working tree index, search and call graph. Independent of memory.
#[cfg(feature = "local-model")]
mod automatic;
mod blob;
mod chunk;
mod diff;
mod git;
mod graph;
mod identity;
mod impact;
mod imports;
mod lang;
mod modules;
mod parse;
mod postings;
mod profile;
mod provenance;
mod query;
mod resolve;
mod revision;
mod search;
mod surface;
mod tree;
mod trigram;
mod vendored;
pub use diff::{
    ChangeSet, EntityChange, FileChange, ProvenanceBreakdown, RiskScore, diff_root, diff_sources,
};
pub use git::{ChangedFile, CommitInfo, GitRepo};
pub use identity::STABLE_ID_VERSION;
pub use impact::{CochangeHit, ImpactReport, RouteHit};
pub use profile::IndexTimer;
pub use provenance::Provenance;
pub use query::{DefResult, ExplainResult, Neighbor, NeighborResult, SymbolCard};
pub use revision::{RevRelation, RevSymbol, RevisionGraph};
pub use surface::{Capabilities, HealthReport};
pub use tree::TrackedTree;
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
    // v5 stores receiver inference, call confidence and HTTP command evidence.
    format!("v5:{}", blake3::hash(src.as_bytes()).to_hex())
}

fn migrate(db: &Connection) -> Result<()> {
    // CREATE TABLE IF NOT EXISTS cannot add columns to an index written by an
    // earlier parser. Other projects stay readable until their own refresh.
    for (table, column, ty) in [
        ("code_symbol", "is_test", "INTEGER NOT NULL DEFAULT 0"),
        ("code_symbol", "stable_id", "TEXT NOT NULL DEFAULT ''"),
        ("code_symbol", "signature", "TEXT NOT NULL DEFAULT ''"),
        ("code_symbol", "body_hash", "TEXT NOT NULL DEFAULT ''"),
        ("code_call", "inference", "TEXT"),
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
    db.execute_batch(
        "CREATE INDEX IF NOT EXISTS code_forwarded_file ON code_call(forwarded) WHERE forwarded IS NOT NULL;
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
        mut progress: impl FnMut(usize, usize) -> Result<()>,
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
        let previous = tx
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
        let incremental = !previous.is_empty();
        let mut body_only = incremental;
        let mut manifest_changed = false;
        let mut affected_names = std::collections::BTreeSet::new();
        let mut report = Report {
            skipped: tree.skipped,
            ..Report::default()
        };
        let mut remaining = previous
            .keys()
            .map(String::as_str)
            .collect::<std::collections::BTreeSet<_>>();
        let mut done = 0;
        timer.lap("refresh.setup", previous.len());
        tree.parse_files(&cache, &previous, |path, change| {
            progress(done, total)?;
            done += 1;
            match change {
                tree::Change::Skipped => report.skipped += 1,
                tree::Change::Unchanged => {
                    remaining.remove(path);
                    report.reused += 1;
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
                    let replace = remaining.remove(path);
                    if replace {
                        let old_ids = self.file_stable_ids(path)?;
                        let old_imports = self.file_import_keys(path)?;
                        let new_ids = identity::assign_ids(path, &parsed.symbols)
                            .into_iter()
                            .collect::<std::collections::BTreeSet<_>>();
                        let new_imports = parsed
                            .imports
                            .iter()
                            .map(|binding| {
                                format!(
                                    "{}:{}:{}:{}",
                                    binding.local, binding.module, binding.original, binding.line
                                )
                            })
                            .collect::<std::collections::BTreeSet<_>>();
                        if old_ids != new_ids || old_imports != new_imports {
                            body_only = false;
                        }
                        for name in self.file_symbol_names(path)? {
                            affected_names.insert(name);
                        }
                    } else {
                        body_only = false;
                    }
                    for symbol in &parsed.symbols {
                        affected_names.insert(symbol.name.clone());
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
        for (manifest, src) in tree::cargo_manifests(root)? {
            let Some(path) = manifest.to_str() else {
                continue;
            };
            let hash = digest(&src);
            let known = remaining.remove(path);
            if previous.get(path) == Some(&hash) {
                report.reused += 1;
                continue;
            }
            body_only = false;
            manifest_changed = true;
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
            report.updated += 1;
        }
        for path in remaining {
            body_only = false;
            for name in self.file_symbol_names(path)? {
                affected_names.insert(name);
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
        if report.updated > 0 || report.removed > 0 {
            tx.execute("DELETE FROM code_blob WHERE NOT EXISTS (SELECT 1 FROM code_blob_ref WHERE blob=code_blob.id)",[])?;
            // Collect only after the new blobs have linked unchanged segments.
            tx.execute("DELETE FROM code_trigram WHERE NOT EXISTS (SELECT 1 FROM code_trigram_ref WHERE segment=code_trigram.id)",[])?;
            let mut paths = resolve::PathDeps::default();
            for (manifest, src) in tree::cargo_manifests(root)? {
                paths.collect(&manifest, &src);
            }
            tx.execute(
                "UPDATE code_edge SET target=NULL
                 WHERE src IN (SELECT s.id FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=?1)",
                [self.project],
            )?;
            tx.execute(
                "UPDATE code_edge SET target=(
                    SELECT s.id FROM code_symbol s
                    JOIN code_file f ON f.id=s.file
                    WHERE f.project=?1 AND s.name=code_edge.name
                    LIMIT 1
                 )
                 WHERE src IN (SELECT s.id FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=?1)
                   AND (SELECT count(*) FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=?1 AND s.name=code_edge.name)=1",
                [self.project],
            )?;
            report.relinked_calls = if incremental && !manifest_changed {
                graph::link_changed(
                    &tx,
                    self.project,
                    &paths,
                    &report.changed_paths,
                    &affected_names,
                    body_only,
                )?
            } else {
                graph::link(&tx, self.project, &paths)?;
                tx.query_row(
                    "SELECT count(*) FROM code_call c JOIN code_symbol s ON s.id=c.caller
                     JOIN code_file f ON f.id=s.file WHERE f.project=?",
                    [self.project],
                    |r| r.get::<_, i64>(0),
                )? as usize
            };
        }
        report.incremental = incremental;
        timer.lap("refresh.graph", report.updated);
        progress(total, total)?;
        report.modules = self.refresh_modules(report.updated > 0 || report.removed > 0)?;
        timer.lap("refresh.modules", report.modules);
        #[cfg(feature = "local-model")]
        {
            report.cache_hits =
                self.refresh_bindings(tree, report.updated > 0 || report.removed > 0, || {
                    progress(total, total)
                })?;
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
        tx.commit()?;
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
                "INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls,is_test,stable_id,signature,body_hash,fts)
                 VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)",
            )?.execute(params![
                file, sym.name, sym.qualified, sym.kind, sym.start as i64, sym.end as i64,
                snippet, serde_json::to_string(&calls)?, sym.is_test, stable, sym.signature, sym.body_hash, doc
            ])?;
            let id = self.db.last_insert_rowid();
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
            for site in &sym.refs {
                self.db
                    .prepare_cached(
                        "INSERT OR IGNORE INTO code_edge(src,name,kind,line) VALUES(?,?,?,?)",
                    )?
                    .execute(params![id, site.name, site.kind, site.line as i64])?;
            }
            for site in sym.calls {
                self.db
                    .prepare_cached(
                        "INSERT INTO code_call(caller,name,receiver,line,inference) VALUES(?,?,?,?,?) ON CONFLICT(caller,name,receiver,line) DO NOTHING",
                    )?
                    .execute(params![
                        id,
                        site.name,
                        site.receiver,
                        site.line as i64,
                        site.inference
                    ])?;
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
                    "INSERT INTO code_chunk(symbol,first_line,last_line,body,prefix,vector,model,fts)
                     VALUES(?,?,?,?,?,?,?,?)",
                )?.execute(params![
                    id, chunk.first as i64, chunk.last as i64, chunk.body, chunk.prefix, vector, model, passage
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

    fn file_stable_ids(&self, path: &str) -> Result<std::collections::BTreeSet<String>> {
        let mut stmt = self.db.prepare(
            "SELECT COALESCE(NULLIF(s.stable_id,''), s.kind || ':' || s.qualified)
             FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=? AND f.path=?",
        )?;
        let ids = stmt
            .query_map(params![self.project, path], |r| r.get(0))?
            .collect::<rusqlite::Result<std::collections::BTreeSet<_>>>()?;
        Ok(ids)
    }

    fn file_import_keys(&self, path: &str) -> Result<std::collections::BTreeSet<String>> {
        let mut stmt = self.db.prepare(
            "SELECT i.local,i.module,i.original,i.line FROM code_import i
             JOIN code_file f ON f.id=i.file WHERE f.project=? AND f.path=?",
        )?;
        let keys = stmt
            .query_map(params![self.project, path], |r| {
                Ok(format!(
                    "{}:{}:{}:{}",
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?
                ))
            })?
            .collect::<rusqlite::Result<std::collections::BTreeSet<_>>>()?;
        Ok(keys)
    }

    fn file_symbol_names(&self, path: &str) -> Result<Vec<String>> {
        let mut stmt = self.db.prepare(
            "SELECT s.name FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=? AND f.path=?",
        )?;
        let names = stmt
            .query_map(params![self.project, path], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(names)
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
            diff::diff_root(&repo, &info.id)?
        } else {
            diff::diff_refs(&repo, &parent, &info.id)?
        };
        Ok((info, set))
    }

    pub fn diff_change(&self, base: &str, head: &str) -> Result<ChangeSet> {
        let repo = GitRepo::open(self.project)?;
        diff::diff_refs(&repo, base, head)
    }
}
