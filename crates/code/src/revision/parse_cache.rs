//! Bounded in-memory parse cache and parallel blob parsing batches for revision graphs.

use super::RevSymbol;
use crate::{
    graph, identity,
    parse::{self, ExtractMode},
    revcache::{self, CachedParse},
};
use anyhow::Result;
use rusqlite::Connection;
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    path::Path,
    sync::{Arc, Mutex, OnceLock},
};

pub(super) const PARSE_CACHE_LIMIT: usize = 2048;
// A count limit alone allows a few large files to retain hundreds of MiB
// of parser products after their revision has been exported. Bound the
// approximate heap footprint independently of the number of cached files.
pub(super) const PARSE_CACHE_BYTES: usize = 64 * 1024 * 1024;

pub(crate) type ParsedUnit = parse::Extracted;

pub(super) struct CachedUnit {
    pub(super) unit: Arc<ParsedUnit>,
    pub(super) bytes: usize,
}

#[derive(Default)]
pub(super) struct ParseCache {
    pub(super) entries: HashMap<(String, String), CachedUnit>,
    pub(super) order: VecDeque<(String, String)>,
    pub(super) bytes: usize,
}

impl From<CachedParse> for ParsedUnit {
    fn from(value: CachedParse) -> Self {
        Self {
            symbols: value.symbols,
            imports: value.imports,
            impls: value.impls,
            package: value.package,
        }
    }
}

impl From<crate::tree::ParsedFile> for ParsedUnit {
    fn from(value: crate::tree::ParsedFile) -> Self {
        let mut symbols = value.symbols;
        // Graph and Index extraction build the same deep symbols, imports and
        // relations. Index alone captures searchable chunks and Rust operation
        // evidence. Keep only the fields produced by Graph extraction.
        for symbol in &mut symbols {
            symbol.chunks = Vec::new();
            symbol.behavior = String::new();
            symbol.facts = Vec::new();
            symbol.flow = Default::default();
        }
        Self {
            symbols,
            imports: value.imports,
            impls: value.impls,
            package: value.package,
        }
    }
}

pub(super) fn parse_cache() -> &'static Mutex<ParseCache> {
    static CACHE: OnceLock<Mutex<ParseCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(ParseCache::default()))
}

pub(super) fn cache_grammar(path: &str) -> String {
    if let Some(kind) = crate::resources::cache_kind(Path::new(path)) {
        return kind.into();
    }
    if crate::lang::Family::shell(Path::new(path)).is_some() {
        return crate::identity::language(path).into();
    }
    match Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("tsx") => "tsx".into(),
        Some("ts" | "mts" | "cts") => "ts".into(),
        Some("sql" | "ddl" | "dml") => "sql".into(),
        Some("cob" | "cbl" | "cpy" | "cobol") => "cobol".into(),
        Some("graphql" | "gql") => "graphql".into(),
        Some(ext) => ext.into(),
        None => "unknown".into(),
    }
}

/// A conservative estimate of parser heap storage. Each nonempty BTreeSet
/// has node storage even for a single site; count that capacity as well as
/// the site strings. The transient graph's Arc references are independent of
/// this process-wide retention budget.
pub(super) fn estimated_unit_bytes(unit: &ParsedUnit) -> usize {
    use std::mem::size_of;
    fn vec_bytes<T>(values: &Vec<T>) -> usize {
        values.capacity() * size_of::<T>()
    }
    let mut bytes = unit.symbols.capacity() * size_of::<parse::Symbol>()
        + unit.imports.capacity() * size_of::<crate::imports::Import>()
        + unit.impls.capacity() * size_of::<parse::TraitImpl>()
        + unit.package.as_ref().map_or(0, String::capacity);
    for binding in &unit.imports {
        bytes += binding.local.capacity() + binding.module.capacity() + binding.original.capacity();
    }
    for implementation in &unit.impls {
        bytes += implementation.trait_name.capacity() + implementation.type_name.capacity();
    }
    for symbol in &unit.symbols {
        bytes += symbol.name.capacity()
            + symbol.qualified.capacity()
            + symbol.kind.capacity()
            + symbol.signature.capacity()
            + symbol.body_hash.capacity()
            + symbol.behavior.capacity();
        for sites in std::iter::once(&symbol.calls).chain(
            parse::relation_sites(symbol)
                .into_iter()
                .map(|(_, sites)| sites),
        ) {
            // Conservative occupancy allowance for sparse tree nodes.
            bytes += sites.len().div_ceil(6) * (12 * size_of::<graph::Site>() + 64);
            for site in sites {
                bytes += site.name.capacity()
                    + site.receiver.capacity()
                    + site.inference.as_ref().map_or(0, String::capacity)
                    + site.inferred_type.as_ref().map_or(0, String::capacity);
            }
        }
        bytes += symbol.http.requests.capacity() * size_of::<(String, usize, String)>()
            + symbol.http.endpoints.capacity() * size_of::<(String, String)>()
            + vec_bytes(&symbol.http.branches);
        for (route, _, payload) in &symbol.http.requests {
            bytes += route.capacity() + payload.capacity();
        }
        for (route, tag) in &symbol.http.endpoints {
            bytes += route.capacity() + tag.capacity();
        }
        for branch in &symbol.http.branches {
            bytes += branch.route.capacity() + branch.tag.capacity() + branch.operation.capacity();
        }
    }
    bytes
}

impl ParseCache {
    pub(super) fn insert(
        &mut self,
        key: (String, String),
        unit: Arc<ParsedUnit>,
        bytes: usize,
        budget: usize,
    ) {
        if bytes > budget {
            return;
        }
        if !self.entries.contains_key(&key) {
            self.order.push_back(key.clone());
        }
        if let Some(old) = self.entries.insert(key, CachedUnit { unit, bytes }) {
            self.bytes -= old.bytes;
        }
        self.bytes += bytes;
        while self.bytes > budget || self.entries.len() > PARSE_CACHE_LIMIT {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(old) = self.entries.remove(&oldest) {
                self.bytes -= old.bytes;
            }
        }
    }
}

pub(super) fn remember(cache: &mut ParseCache, key: (String, String), unit: Arc<ParsedUnit>) {
    let bytes = estimated_unit_bytes(&unit) + 2 * (key.0.capacity() + key.1.capacity()) + 128;
    cache.insert(key, unit, bytes, PARSE_CACHE_BYTES);
}

pub(super) fn parse_one(path: &str, src: &str, mode: ExtractMode) -> Result<ParsedUnit> {
    parse::extract_path_with(Path::new(path), src, mode)
}

pub(super) fn cache_key(path: &str, src: &str, mode: ExtractMode) -> (String, String) {
    let grammar = cache_grammar(path);
    // Some resource names incorporate their repository-relative path.
    let grammar = if crate::resources::supports(Path::new(path)) {
        format!("{grammar}:{path}")
    } else {
        grammar
    };
    let grammar = match mode {
        ExtractMode::Syntax => format!("syntax:{grammar}"),
        ExtractMode::Fast => format!("fast:{grammar}"),
        _ => grammar,
    };
    (grammar, revcache::digest(src))
}

/// Controls which facts are built and reused in a committed export.
type ParseInput<'a> = (&'a String, &'a String, (String, String));

#[derive(Default)]
pub(super) struct IndexedParseBatch<'a> {
    tasks: Vec<(ParseInput<'a>, crate::blob::ExactPayload)>,
    keys: HashSet<(String, String)>,
    bytes: usize,
}

impl<'a> IndexedParseBatch<'a> {
    fn push(&mut self, input: ParseInput<'a>, payload: crate::blob::ExactPayload) {
        self.keys.insert(input.2.clone());
        self.bytes += payload.len();
        self.tasks.push((input, payload));
    }

    fn is_full(&self) -> bool {
        // A large individual blob is still allowed, but don't accumulate an
        // entire repository's serialization alongside its graph.
        self.tasks.len() >= 64 || self.bytes >= 32 * 1024 * 1024
    }

    fn flush(
        &mut self,
        parsed: &mut BTreeMap<String, Arc<ParsedUnit>>,
        misses: &mut Vec<ParseInput<'a>>,
        retain: bool,
    ) -> usize {
        if self.tasks.is_empty() {
            return 0;
        }
        let mut clock = crate::IndexTimer::start();
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .clamp(1, 8);
        let decode = |(_, payload): &(ParseInput<'a>, crate::blob::ExactPayload)| {
            payload.decode().ok().map(ParsedUnit::from)
        };
        let decoded = if workers == 1 || self.tasks.len() == 1 {
            self.tasks.iter().map(decode).collect::<Vec<_>>()
        } else {
            std::thread::scope(|scope| {
                let chunk = self.tasks.len().div_ceil(workers);
                let joins = self
                    .tasks
                    .chunks(chunk)
                    .map(|group| scope.spawn(move || group.iter().map(decode).collect::<Vec<_>>()))
                    .collect::<Vec<_>>();
                joins
                    .into_iter()
                    .flat_map(|join| join.join().unwrap())
                    .collect::<Vec<_>>()
            })
        };
        clock.record(
            "revision.parse.index_decode",
            "blob_payloads",
            self.tasks.len(),
            self.bytes,
        );
        let mut hits = 0;
        for ((input, _), decoded) in self.tasks.drain(..).zip(decoded) {
            let (path, src, key) = input;
            if let Some(unit) = decoded {
                let unit = Arc::new(unit);
                if retain {
                    remember(&mut parse_cache().lock().unwrap(), key, unit.clone());
                }
                parsed.insert(path.clone(), unit);
                hits += 1;
            } else {
                // A bad indexed payload was an ordinary cache miss before
                // batching. Reparse the actual Git content just as before.
                misses.push((path, src, key));
            }
        }
        self.keys.clear();
        self.bytes = 0;
        hits
    }
}

pub(super) fn revision_symbol(path: &str, symbol: &crate::parse::Symbol, id: String) -> RevSymbol {
    RevSymbol {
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
    }
}

pub(super) fn parse_many(
    blobs: &BTreeMap<String, String>,
    db: Option<&Connection>,
    repository: Option<&[u8; 32]>,
    mode: ExtractMode,
) -> Result<BTreeMap<String, Arc<ParsedUnit>>> {
    parse_batch(blobs, db, repository, mode, true)
}

pub(super) fn parse_batch(
    blobs: &BTreeMap<String, String>,
    db: Option<&Connection>,
    repository: Option<&[u8; 32]>,
    mode: ExtractMode,
    retain: bool,
) -> Result<BTreeMap<String, Arc<ParsedUnit>>> {
    if let Some(db) = db {
        revcache::ensure(db)?;
    }
    let mut parsed = BTreeMap::new();
    let mut misses = Vec::new();
    let mut indexed = IndexedParseBatch::default();
    let mut blob_hits = 0;
    let mut timer = crate::IndexTimer::start();
    for (path, src) in blobs {
        if !parse::supports(Path::new(path)) {
            continue;
        }
        let key = cache_key(path, src, mode);
        if indexed.keys.contains(&key) {
            // Same grammar and content: finish the earlier lookup so this
            // path can still use the in-process cache before SQLite.
            blob_hits += indexed.flush(&mut parsed, &mut misses, retain);
        }
        if let Some(hit) = parse_cache()
            .lock()
            .unwrap()
            .entries
            .get(&key)
            .map(|entry| entry.unit.clone())
        {
            parsed.insert(path.clone(), hit);
            continue;
        }
        if let Some(db) = db
            && let Some(cached) = revcache::load(db, &key.0, &key.1)?
        {
            let unit = Arc::new(ParsedUnit::from(cached));
            if retain {
                remember(&mut parse_cache().lock().unwrap(), key, unit.clone());
            }
            parsed.insert(path.clone(), unit);
            continue;
        }
        // Worktree parse products can supply Graph facts only for exact Git
        // bytes from the selected tree. Resource definitions may include the
        // repository-relative path and have their own revision cache keys.
        if mode == ExtractMode::Graph
            && !crate::resources::supports(Path::new(path))
            && let (Some(db), Some(repository)) = (db, repository)
            && let Ok(Some(payload)) = crate::blob::load_exact_payload(db, repository, path, src)
        {
            indexed.push((path, src, key), payload);
            if indexed.is_full() {
                blob_hits += indexed.flush(&mut parsed, &mut misses, retain);
            }
            continue;
        }
        misses.push((path, src, key));
    }
    blob_hits += indexed.flush(&mut parsed, &mut misses, retain);
    timer.record(
        "revision.parse.cache_lookup",
        "worktree_blob_hits",
        blob_hits,
        0,
    );
    if !misses.is_empty() {
        // Failed indexed payloads are found after the preceding direct
        // misses. Keep parse and cache insertion in repository path order.
        misses.sort_by(|a, b| a.0.cmp(b.0));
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
                        local.push(((*path).clone(), key.clone(), parse_one(path, src, mode)?));
                    }
                    Ok::<_, anyhow::Error>(local)
                }));
            }
            for join in joins {
                fresh.extend(join.join().unwrap()?);
            }
            Ok::<_, anyhow::Error>(())
        })?;
        timer.lap("revision.parse", fresh.len());
        if let Some(db) = db {
            let tx = db.unchecked_transaction()?;
            for (_, key, unit) in &fresh {
                revcache::store(&tx, &key.0, &key.1, unit)?;
            }
            revcache::prune(&tx)?;
            tx.commit()?;
            timer.lap("revision.parse_cache_write", fresh.len());
        }
        for (path, key, unit) in fresh {
            let unit = Arc::new(unit);
            if retain {
                remember(&mut parse_cache().lock().unwrap(), key, unit.clone());
            }
            parsed.insert(path, unit);
        }
    }
    Ok(parsed)
}

