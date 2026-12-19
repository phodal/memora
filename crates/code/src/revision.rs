//! In-memory graph for one Git revision. Historical `commit` / `diff` analysis
//! parses blobs at that ref and never mutates the working-tree index.
use crate::{
    git::{self, GitRepo},
    graph,
    identity::{self, assign_ids},
    parse,
    provenance::{self, Provenance},
    relations,
    resolve::PathDeps,
    revcache::{self, CachedParse},
    revision_cache,
};
use anyhow::Result;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

const PARSE_CACHE_LIMIT: usize = 2048;

#[derive(Clone, Debug)]
pub(crate) struct ParsedUnit {
    symbols: Vec<parse::Symbol>,
    imports: Vec<crate::imports::Import>,
    impls: Vec<parse::TraitImpl>,
}

struct ParseCache {
    entries: HashMap<(String, String), Arc<ParsedUnit>>,
    order: VecDeque<(String, String)>,
}

impl From<CachedParse> for ParsedUnit {
    fn from(value: CachedParse) -> Self {
        Self {
            symbols: value.symbols,
            imports: value.imports,
            impls: value.impls,
        }
    }
}

impl From<&ParsedUnit> for CachedParse {
    fn from(value: &ParsedUnit) -> Self {
        Self {
            symbols: value.symbols.clone(),
            imports: value.imports.clone(),
            impls: value.impls.clone(),
        }
    }
}

fn parse_cache() -> &'static Mutex<ParseCache> {
    static CACHE: OnceLock<Mutex<ParseCache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(ParseCache {
            entries: HashMap::new(),
            order: VecDeque::new(),
        })
    })
}

fn cache_grammar(path: &str) -> String {
    if let Some(kind) = crate::resources::cache_kind(Path::new(path)) {
        return kind.into();
    }
    match Path::new(path).extension().and_then(|ext| ext.to_str()) {
        Some("tsx") => "tsx".into(),
        Some("ts" | "mts" | "cts") => "ts".into(),
        Some(ext) => ext.into(),
        None => "unknown".into(),
    }
}

fn remember(cache: &mut ParseCache, key: (String, String), unit: Arc<ParsedUnit>) {
    if !cache.entries.contains_key(&key) {
        cache.order.push_back(key.clone());
    }
    cache.entries.insert(key, unit);
    while cache.entries.len() > PARSE_CACHE_LIMIT {
        let Some(oldest) = cache.order.pop_front() else {
            break;
        };
        cache.entries.remove(&oldest);
    }
}

fn parse_one(path: &str, src: &str) -> Result<ParsedUnit> {
    if parse::grammar(Path::new(path)).is_none() {
        let (symbols, imports, impls) = parse::extract_path(Path::new(path), src)?;
        return Ok(ParsedUnit {
            symbols,
            imports,
            impls,
        });
    }
    let Some(language) = parse::grammar(Path::new(path)) else {
        anyhow::bail!("unsupported grammar");
    };
    let Some(family) = crate::lang::Family::of(Path::new(path)) else {
        anyhow::bail!("unsupported grammar");
    };
    let (symbols, imports, impls) = parse::extract_graph(language, family, src)?;
    Ok(ParsedUnit {
        symbols,
        imports,
        impls,
    })
}

fn cache_key(path: &str, src: &str) -> (String, String) {
    (cache_grammar(path), revcache::digest(src))
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RevSymbol {
    pub id: String,
    pub path: String,
    pub name: String,
    pub qualified: String,
    pub kind: String,
    pub start: usize,
    pub end: usize,
    pub signature: String,
    pub body_hash: String,
    pub is_test: bool,
    pub language: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RevRelation {
    pub from_id: String,
    pub to_id: String,
    pub kind: String,
    pub line: usize,
    pub resolution: String,
    pub confidence: f64,
    pub provenance: Provenance,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub call_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub call_receiver: String,
}

#[derive(Clone, Debug, Default)]
pub struct RevisionGraph {
    pub rev: String,
    pub tree: String,
    pub files: BTreeMap<String, String>,
    pub symbols: Vec<RevSymbol>,
    pub relations: Vec<RevRelation>,
    pub externals: BTreeSet<String>,
    pub manifests: Vec<(PathBuf, String)>,
    pub(crate) parsed: BTreeMap<String, Arc<ParsedUnit>>,
}

impl RevisionGraph {
    pub fn load(repo: &GitRepo, rev: &str) -> Result<Self> {
        Self::load_cached(repo, rev, None)
    }

    pub fn load_cached(repo: &GitRepo, rev: &str, db: Option<&Connection>) -> Result<Self> {
        let revision = repo.resolve(rev)?;
        let paths = repo.source_files(&revision)?;
        let key = db
            .map(|_| revision_cache::Key::new(repo, &revision, "graph", "full", &paths, b"", b""))
            .transpose()?;
        if let (Some(db), Some(key)) = (db, key.as_ref())
            && let Some(graph) = revision_cache::load_graph(db, key)?
        {
            return Ok(graph);
        }
        let mut graph = Self::load_unresolved_cached(repo, &revision, db, Some(&paths))?;
        graph.resolve_links()?;
        graph.tree = repo.tree(&revision)?;
        if let (Some(db), Some(key)) = (db, key.as_ref()) {
            revision_cache::store_graph(db, key, &graph)?;
        }
        Ok(graph)
    }

    pub fn load_unresolved(repo: &GitRepo, rev: &str) -> Result<Self> {
        Self::load_unresolved_cached(repo, rev, None, None)
    }

    pub fn load_unresolved_cached(
        repo: &GitRepo,
        rev: &str,
        db: Option<&Connection>,
        paths: Option<&[String]>,
    ) -> Result<Self> {
        let rev = repo.resolve(rev)?;
        let mut graph = Self {
            rev: rev.clone(),
            tree: repo.tree(&rev)?,
            manifests: repo.manifests(&rev)?,
            ..Self::default()
        };
        let paths = match paths {
            Some(paths) => paths
                .iter()
                .filter(|path| !git::skip_revision_path(path))
                .filter(|path| parse::supports(Path::new(path)))
                .cloned()
                .collect::<Vec<_>>(),
            None => repo.source_files(&rev)?,
        };
        let blobs = repo.blobs(&rev, &paths)?;
        let parsed = parse_many(&blobs, db)?;
        for (path, src) in blobs {
            if let Some(unit) = parsed.get(&path) {
                graph.add_parsed(&path, &src, unit)?;
            }
        }
        Ok(graph)
    }

    /// Rebuild `head` by reusing parse products for paths whose blobs did not
    /// change. Only added or modified files are read from Git again.
    pub fn load_reusing(
        repo: &GitRepo,
        rev: &str,
        db: Option<&Connection>,
        previous: &Self,
        changed: &BTreeSet<String>,
    ) -> Result<Self> {
        let rev = repo.resolve(rev)?;
        let mut graph = Self {
            rev: rev.clone(),
            tree: repo.tree(&rev)?,
            manifests: repo.manifests(&rev)?,
            ..Self::default()
        };
        let paths = repo.source_files(&rev)?;
        let mut reuse = Vec::new();
        let mut reload = Vec::new();
        for path in paths {
            if !changed.contains(&path)
                && previous.parsed.contains_key(&path)
                && previous.files.contains_key(&path)
            {
                reuse.push(path);
            } else {
                reload.push(path);
            }
        }
        for path in reuse {
            if let Some(unit) = previous.parsed.get(&path) {
                let digest = previous.files.get(&path).cloned().unwrap_or_default();
                graph.add_parsed_digest(&path, &digest, unit)?;
            }
        }
        if !reload.is_empty() {
            let blobs = repo.blobs(&rev, &reload)?;
            let parsed = parse_many(&blobs, db)?;
            for (path, src) in blobs {
                if let Some(unit) = parsed.get(&path) {
                    graph.add_parsed(&path, &src, unit)?;
                }
            }
        }
        Ok(graph)
    }

    pub fn from_sources(rev: &str, files: &[(&str, &str)]) -> Result<Self> {
        let mut graph = Self {
            rev: rev.into(),
            ..Self::default()
        };
        let mut blobs = BTreeMap::new();
        for (path, src) in files {
            blobs.insert((*path).to_owned(), (*src).to_owned());
        }
        let parsed = parse_many(&blobs, None)?;
        for (path, src) in blobs {
            if let Some(unit) = parsed.get(&path) {
                graph.add_parsed(&path, &src, unit)?;
            }
        }
        graph.resolve_links()?;
        Ok(graph)
    }

    fn add_parsed(&mut self, path: &str, src: &str, unit: &Arc<ParsedUnit>) -> Result<()> {
        self.add_parsed_digest(path, &revcache::digest(src), unit)
    }

    fn add_parsed_digest(
        &mut self,
        path: &str,
        digest: &str,
        unit: &Arc<ParsedUnit>,
    ) -> Result<()> {
        self.parsed.insert(path.to_owned(), unit.clone());
        self.files.insert(path.to_owned(), digest.to_owned());
        for import in &unit.imports {
            self.externals.insert(import.module.clone());
            self.relations.push(RevRelation {
                from_id: format!("file:{path}"),
                to_id: format!("external:import:{}", import.module),
                kind: "IMPORTS".into(),
                line: import.line,
                resolution: "import".into(),
                confidence: 1.0,
                provenance: Provenance::Extracted,
                call_name: String::new(),
                call_receiver: String::new(),
            });
        }
        let ids = assign_ids(path, &unit.symbols);
        for (symbol, id) in unit.symbols.iter().zip(ids) {
            for call in &symbol.calls {
                self.relations.push(RevRelation {
                    from_id: id.clone(),
                    to_id: format!("unresolved:{}:{}", call.receiver, call.name),
                    kind: "CALLS".into(),
                    line: call.line,
                    resolution: call
                        .inference
                        .clone()
                        .unwrap_or_else(|| "unresolved".into()),
                    confidence: 0.0,
                    provenance: Provenance::Ambiguous,
                    call_name: call.name.clone(),
                    call_receiver: call.receiver.clone(),
                });
            }
            for (kind, sites) in parse::relation_sites(symbol) {
                for site in sites {
                    let (to_id, resolution, confidence, provenance) = if let Some((to_id, _, _)) =
                        relations::external_descriptor(kind, &site.name)
                    {
                        (to_id, "pattern".into(), 0.7, Provenance::Inferred)
                    } else {
                        (
                            format!("unresolved:{}", site.name),
                            "unresolved".into(),
                            0.0,
                            Provenance::Ambiguous,
                        )
                    };
                    self.relations.push(RevRelation {
                        from_id: id.clone(),
                        to_id,
                        kind: kind.into(),
                        line: site.line,
                        resolution,
                        confidence,
                        provenance,
                        call_name: site.name.clone(),
                        call_receiver: site.receiver.clone(),
                    });
                    if let Some((_, external_kind, value)) =
                        relations::external_descriptor(kind, &site.name)
                    {
                        self.externals.insert(format!("{external_kind}:{value}"));
                    }
                }
            }
            if let [(route, _)] = symbol.http.endpoints.as_slice() {
                self.relations.push(RevRelation {
                    from_id: id.clone(),
                    to_id: format!("external:route:{route}"),
                    kind: "HANDLES_ROUTE".into(),
                    line: symbol.start,
                    resolution: "pattern".into(),
                    confidence: 0.7,
                    provenance: provenance::http_route(),
                    call_name: String::new(),
                    call_receiver: String::new(),
                });
                self.externals.insert(format!("route:{route}"));
            }
            self.symbols.push(RevSymbol {
                id,
                path: path.to_owned(),
                name: symbol.name.clone(),
                qualified: symbol.qualified.clone(),
                kind: symbol.kind.clone(),
                start: symbol.start,
                end: symbol.end,
                signature: symbol.signature.clone(),
                body_hash: symbol.body_hash.clone(),
                is_test: symbol.is_test,
                language: identity::language(path).into(),
            });
        }
        Ok(())
    }

    /// Resolve CALLS with the same import / receiver / path linker used by the
    /// working-tree index.
    pub fn resolve_links(&mut self) -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        memora_storage::apply_sql(&db, include_str!("schema.sql"))?;
        let tx = db.transaction()?;
        self.resolve_links_in(&tx)?;
        tx.commit()?;
        Ok(())
    }

    fn resolve_links_in(&mut self, db: &Connection) -> Result<()> {
        let project = "revision";
        let mut file_ids = BTreeMap::new();
        for (path, digest) in &self.files {
            db.prepare_cached("INSERT INTO code_file(project,path,digest) VALUES(?,?,?)")?
                .execute(params![project, path, digest])?;
            file_ids.insert(path.clone(), db.last_insert_rowid());
        }
        for (manifest, src) in &self.manifests {
            let Some(path) = manifest.to_str() else {
                continue;
            };
            if file_ids.contains_key(path) {
                continue;
            }
            db.prepare_cached("INSERT INTO code_file(project,path,digest) VALUES(?,?,?)")?
                .execute(params![project, path, src.len().to_string()])?;
            let file = db.last_insert_rowid();
            file_ids.insert(path.to_owned(), file);
            crate::go::record_module(db, file, manifest, src)?;
        }
        let mut symbol_ids = BTreeMap::new();
        for path in self.files.keys() {
            let Some(unit) = self.parsed.get(path) else {
                continue;
            };
            let file = file_ids[path];
            db.execute_batch(
                "CREATE TABLE IF NOT EXISTS code_impl(
                    file INTEGER NOT NULL REFERENCES code_file ON DELETE CASCADE,
                    trait_name TEXT NOT NULL, type_name TEXT NOT NULL, line INTEGER NOT NULL,
                    PRIMARY KEY(file,trait_name,type_name,line));",
            )?;
            for item in &unit.impls {
                db.prepare_cached(
                    "INSERT OR IGNORE INTO code_impl(file,trait_name,type_name,line) VALUES(?,?,?,?)",
                )?
                .execute(params![
                    file,
                    item.trait_name,
                    item.type_name,
                    item.line as i64
                ])?;
            }
            for binding in &unit.imports {
                db.prepare_cached(
                    "INSERT OR IGNORE INTO code_import(file,local,module,original,line) VALUES(?,?,?,?,?)",
                )?
                .execute(params![
                    file,
                    binding.local,
                    binding.module,
                    binding.original,
                    binding.line as i64
                ])?;
            }
            let ids = assign_ids(path, &unit.symbols);
            for (symbol, stable) in unit.symbols.iter().zip(ids) {
                db.prepare_cached(
                    "INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls,is_test,stable_id,signature,body_hash)
                     VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
                )?
                .execute(params![
                        file,
                        symbol.name,
                        symbol.qualified,
                        symbol.kind,
                        symbol.start as i64,
                        symbol.end as i64,
                        "",
                        "[]",
                        symbol.is_test,
                        stable,
                        symbol.signature,
                        symbol.body_hash
                    ],
                )?;
                let id = db.last_insert_rowid();
                symbol_ids.insert(stable, id);
                for site in &symbol.calls {
                    db.prepare_cached(
                        "INSERT INTO code_call(caller,name,receiver,line,col,inference,inferred_type) VALUES(?,?,?,?,?,?,?)
                         ON CONFLICT(caller,name,receiver,line,col) DO NOTHING",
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
                for (kind, sites) in parse::relation_sites(symbol) {
                    for site in sites {
                        db.prepare_cached(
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
            }
        }
        let mut paths = PathDeps::default();
        for (manifest, src) in &self.manifests {
            paths.collect(manifest, src);
        }
        graph::link(db, project, &paths)?;
        crate::relations::link(db, project)?;
        let mut similar = db.prepare(
            "SELECT s.stable_id,s.name,t.stable_id,t.name,c.resolution,c.confidence
             FROM code_rel c
             JOIN code_symbol s ON s.id=c.src
             JOIN code_symbol t ON t.id=c.target
             WHERE c.kind='SIMILAR_TO'",
        )?;
        let mut similar_rows = similar.query([])?;
        while let Some(row) = similar_rows.next()? {
            let resolution = row
                .get::<_, Option<String>>(4)?
                .unwrap_or_else(|| "body_hash".into());
            let confidence = row.get::<_, Option<f64>>(5)?.unwrap_or(0.95);
            self.relations.push(RevRelation {
                from_id: row.get(0)?,
                to_id: row.get(2)?,
                kind: "SIMILAR_TO".into(),
                line: 0,
                resolution: resolution.clone(),
                confidence,
                provenance: provenance::from_resolution(Some(&resolution), Some(confidence)),
                call_name: row.get(1)?,
                call_receiver: "body_hash".into(),
            });
        }
        let mut resolved_rel = BTreeMap::new();
        let mut stmt = db.prepare(
            "SELECT s.stable_id,c.kind,c.line,c.name,c.receiver,t.stable_id,c.resolution,c.confidence
             FROM code_rel c
             JOIN code_symbol s ON s.id=c.src
             LEFT JOIN code_symbol t ON t.id=c.target",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            resolved_rel.insert(
                (
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)? as usize,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ),
                (
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<f64>>(7)?,
                ),
            );
        }
        for relation in &mut self.relations {
            if !matches!(
                relation.kind.as_str(),
                "USES_TYPE"
                    | "PARAM_TYPE"
                    | "RETURNS_TYPE"
                    | "IMPLEMENTS"
                    | "EXTENDS"
                    | "INHERITS"
                    | "READS_FIELD"
                    | "WRITES_FIELD"
                    | "ACCESSES"
                    | "CONSTRUCTS"
                    | "ASYNC_CALLS"
                    | "DATA_FLOWS"
                    | "RESOURCE_DEPENDS_ON"
                    | "TESTS"
            ) {
                continue;
            }
            let Some((target, resolution, confidence)) = resolved_rel.get(&(
                relation.from_id.clone(),
                relation.kind.clone(),
                relation.line,
                relation.call_name.clone(),
                relation.call_receiver.clone(),
            )) else {
                continue;
            };
            if let Some(target) = target {
                relation.to_id = target.clone();
                relation.resolution = resolution.clone().unwrap_or_else(|| "resolved".into());
                relation.confidence = confidence.unwrap_or(0.0);
                relation.provenance = provenance::from_resolution(
                    Some(relation.resolution.as_str()),
                    Some(relation.confidence),
                );
            }
        }
        let mut overrides = db.prepare(
            "SELECT s.stable_id,c.line,c.name,c.receiver,t.stable_id,c.resolution,c.confidence
             FROM code_rel c
             JOIN code_symbol s ON s.id=c.src
             JOIN code_symbol t ON t.id=c.target
             WHERE c.kind='OVERRIDES'",
        )?;
        let mut override_rows = overrides.query([])?;
        while let Some(row) = override_rows.next()? {
            let Some(target) = row.get::<_, Option<String>>(4)? else {
                continue;
            };
            let resolution = row
                .get::<_, Option<String>>(5)?
                .unwrap_or_else(|| "derived".into());
            let confidence = row.get::<_, Option<f64>>(6)?.unwrap_or(0.85);
            self.relations.push(RevRelation {
                from_id: row.get(0)?,
                to_id: target,
                kind: "OVERRIDES".into(),
                line: row.get::<_, i64>(1)? as usize,
                resolution: resolution.clone(),
                confidence,
                provenance: provenance::from_resolution(Some(&resolution), Some(confidence)),
                call_name: row.get(2)?,
                call_receiver: row.get(3)?,
            });
        }
        let mut resolved = BTreeMap::new();
        let mut stmt = db.prepare(
            "SELECT s.stable_id,c.line,c.name,c.receiver,t.stable_id,c.resolution,c.confidence
             FROM code_call c
             JOIN code_symbol s ON s.id=c.caller
             LEFT JOIN code_symbol t ON t.id=c.target",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            resolved.insert(
                (
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)? as usize,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ),
                (
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<f64>>(6)?,
                ),
            );
        }
        for relation in &mut self.relations {
            if relation.kind != "CALLS" {
                continue;
            }
            let Some((target, resolution, confidence)) = resolved.get(&(
                relation.from_id.clone(),
                relation.line,
                relation.call_name.clone(),
                relation.call_receiver.clone(),
            )) else {
                continue;
            };
            if let Some(target) = target {
                relation.to_id = target.clone();
                relation.resolution = resolution.clone().unwrap_or_else(|| "resolved".into());
                relation.confidence = confidence.unwrap_or(0.0);
                relation.provenance = provenance::from_resolution(
                    Some(relation.resolution.as_str()),
                    Some(relation.confidence),
                );
            }
        }
        self.relations.retain(|relation| {
            relation.kind != "CALLS" || !relation.to_id.starts_with("unresolved:")
        });
        let mut imports = db.prepare(
            "SELECT f.path,i.line,t.path FROM code_import i
             JOIN code_file f ON f.id=i.file
             LEFT JOIN code_file t ON t.id=i.target",
        )?;
        let mut rows = imports.query([])?;
        let mut linked = BTreeMap::new();
        while let Some(row) = rows.next()? {
            linked.insert(
                (row.get::<_, String>(0)?, row.get::<_, i64>(1)? as usize),
                row.get::<_, Option<String>>(2)?,
            );
        }
        for relation in &mut self.relations {
            if relation.kind != "IMPORTS" {
                continue;
            }
            let path = relation.from_id.trim_start_matches("file:");
            if let Some(Some(target)) = linked.get(&(path.to_owned(), relation.line)) {
                relation.to_id = format!("file:{target}");
                relation.resolution = "import_resolved".into();
                relation.confidence = 1.0;
                relation.provenance = Provenance::Extracted;
            }
        }
        Ok(())
    }
}

fn parse_many(
    blobs: &BTreeMap<String, String>,
    db: Option<&Connection>,
) -> Result<BTreeMap<String, Arc<ParsedUnit>>> {
    if let Some(db) = db {
        revcache::ensure(db)?;
    }
    let mut parsed = BTreeMap::new();
    let mut misses = Vec::new();
    for (path, src) in blobs {
        if !parse::supports(Path::new(path)) {
            continue;
        }
        let key = cache_key(path, src);
        if let Some(hit) = parse_cache().lock().unwrap().entries.get(&key).cloned() {
            parsed.insert(path.clone(), hit);
            continue;
        }
        if let Some(db) = db
            && let Some(cached) = revcache::load(db, &key.0, &key.1)?
        {
            let unit = Arc::new(ParsedUnit::from(cached));
            remember(&mut parse_cache().lock().unwrap(), key, unit.clone());
            parsed.insert(path.clone(), unit);
            continue;
        }
        misses.push((path.clone(), src.clone(), key));
    }
    if !misses.is_empty() {
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .clamp(1, 8);
        let chunk = misses.len().div_ceil(workers).max(1);
        let mut fresh = Vec::new();
        std::thread::scope(|scope| {
            let mut joins = Vec::new();
            for group in misses.chunks(chunk) {
                joins.push(scope.spawn(move || {
                    let mut local = Vec::new();
                    for (path, src, key) in group {
                        local.push((path.clone(), key.clone(), parse_one(path, src)?));
                    }
                    Ok::<_, anyhow::Error>(local)
                }));
            }
            for join in joins {
                fresh.extend(join.join().unwrap()?);
            }
            Ok::<_, anyhow::Error>(())
        })?;
        if let Some(db) = db {
            let tx = db.unchecked_transaction()?;
            for (_, key, unit) in &fresh {
                revcache::store(&tx, &key.0, &key.1, &CachedParse::from(unit))?;
            }
            revcache::prune(&tx)?;
            tx.commit()?;
        }
        for (path, key, unit) in fresh {
            let unit = Arc::new(unit);
            remember(&mut parse_cache().lock().unwrap(), key, unit.clone());
            parsed.insert(path, unit);
        }
    }
    Ok(parsed)
}

impl RevisionGraph {
    pub fn symbol(&self, id: &str) -> Option<&RevSymbol> {
        self.symbols.iter().find(|s| s.id == id)
    }

    pub fn dependents(&self, id: &str) -> Vec<&RevRelation> {
        self.relations
            .iter()
            .filter(|r| r.to_id == id && r.kind == "CALLS")
            .collect()
    }
}
