//! In-memory graph for one Git revision. Historical `commit` / `diff` analysis
//! parses blobs at that ref without modifying working-tree index facts.
use crate::{
    git::{self, GitRepo},
    graph,
    identity::assign_ids,
    parse::{self, ExtractMode},
    profile::IndexProfile,
    provenance::{self, Provenance},
    relations,
    resolve::PathDeps,
    revcache,
    revision_paths::{PathSelectionSummary, RevisionPaths},
};
use anyhow::Result;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
#[cfg(test)]
use std::collections::HashMap;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

mod batched;
pub(crate) use batched::ResolvedSites;
mod groups;
pub(crate) mod projection;
mod raw_audit;
mod links;
mod parse_cache;
mod resolved;
#[cfg(test)]
mod tests;

pub(crate) use links::{ResolvedLinks, ResolvedSiteTarget, keep_site};
use links::{LinkStrings, keep_relation, same_link_inputs, transient_schema};
#[cfg(test)]
use links::LinkSymbol;
pub(crate) use parse_cache::ParsedUnit;
use parse_cache::{parse_batch, parse_many, revision_symbol};
#[cfg(test)]
use parse_cache::{ParseCache, parse_one};
pub use groups::{FilePair, RelationGroups, SymbolPair};


#[derive(Clone, Copy)]
pub(crate) enum RevisionDepth {
    Syntax,
    Fast,
    Resolved,
}

impl RevisionDepth {
    pub(crate) fn for_profile(profile: IndexProfile) -> Self {
        match profile {
            IndexProfile::SyntaxOnly => Self::Syntax,
            IndexProfile::Fast => Self::Fast,
            IndexProfile::Full => Self::Resolved,
        }
    }

    pub(crate) fn cache_tag(self) -> &'static [u8] {
        match self {
            Self::Syntax => b"syntax",
            Self::Fast => b"fast",
            Self::Resolved => b"resolved",
        }
    }

    pub(crate) fn extract_mode(self) -> ExtractMode {
        match self {
            Self::Syntax => ExtractMode::Syntax,
            Self::Fast => ExtractMode::Fast,
            Self::Resolved => ExtractMode::Graph,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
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

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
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

/// A parser call site without a graph target. Reuse the linker's interned
/// strings instead of keeping a second raw relation graph in memory.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct UnresolvedCall {
    pub from_id: Arc<str>,
    pub line: usize,
    pub name: Arc<str>,
    pub receiver: Arc<str>,
    pub resolution: Arc<str>,
}

impl UnresolvedCall {
    pub(crate) fn relation(&self) -> RevRelation {
        RevRelation {
            from_id: self.from_id.to_string(),
            to_id: format!("unresolved:{}:{}", self.receiver, self.name),
            kind: "CALLS".into(),
            line: self.line,
            resolution: self.resolution.to_string(),
            confidence: 0.0,
            provenance: Provenance::Ambiguous,
            call_name: self.name.to_string(),
            call_receiver: self.receiver.to_string(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct RevisionGraph {
    pub rev: String,
    pub(crate) tree: String,
    pub(crate) path_selection: PathSelectionSummary,
    pub(crate) unreadable_sources: Vec<String>,
    pub files: BTreeMap<String, String>,
    pub symbols: Vec<RevSymbol>,
    pub relations: Vec<RevRelation>,
    /// Parser call sites without a resolved target, retained for caller coverage.
    pub(crate) unresolved_calls: Vec<UnresolvedCall>,
    pub externals: BTreeSet<String>,
    pub manifests: Vec<(PathBuf, String)>,
    pub(crate) parsed: BTreeMap<String, Arc<ParsedUnit>>,
    pub(crate) groups: Vec<RelationGroups>,
    pub(crate) cache_segments: Vec<crate::revision_cache::CacheSegment>,
    pub(crate) cache_logical_bytes: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Projection {
    Complete,
    DiffCalls,
}

impl RevisionGraph {
    /// Cached per-source contributions in revision relation order. Numeric
    /// endpoints and site offsets are valid for this immutable graph snapshot.
    pub fn relation_groups(&self) -> Option<&[RelationGroups]> {
        (!self.groups.is_empty()).then_some(&self.groups)
    }

    pub fn take_relation_groups(&mut self) -> Vec<RelationGroups> {
        std::mem::take(&mut self.groups)
    }

    #[cfg(test)]
    pub(crate) fn load_selected(
        repo: &GitRepo,
        rev: &str,
        db: Option<&Connection>,
        selected: &RevisionPaths,
        depth: RevisionDepth,
    ) -> Result<Self> {
        Self::load_selected_inner(repo, rev, db, selected, depth, true).map(|(graph, _)| graph)
    }

    // Committed exports and navigation retain the final graph facts only.
    // Parser products are needed to prove/link the revision, not to serve it.
    #[cfg(test)]
    pub(crate) fn load_selected_for_cache(
        repo: &GitRepo,
        rev: &str,
        db: Option<&Connection>,
        selected: &RevisionPaths,
        depth: RevisionDepth,
    ) -> Result<Self> {
        let (mut graph, sites) = Self::prepare_selected(repo, rev, db, selected, depth)?;
        if let Some(sites) = sites {
            sites.materialize(&mut graph);
        }
        Ok(graph)
    }

    pub(crate) fn prepare_selected(
        repo: &GitRepo,
        rev: &str,
        db: Option<&Connection>,
        selected: &RevisionPaths,
        depth: RevisionDepth,
    ) -> Result<(Self, Option<ResolvedSites>)> {
        Self::load_selected_inner(repo, rev, db, selected, depth, false)
    }

    fn load_selected_inner(
        repo: &GitRepo,
        rev: &str,
        db: Option<&Connection>,
        selected: &RevisionPaths,
        depth: RevisionDepth,
        retain_parsed: bool,
    ) -> Result<(Self, Option<ResolvedSites>)> {
        let mut graph = Self {
            rev: rev.to_owned(),
            path_selection: selected.summary,
            ..Self::default()
        };
        let mut timer = crate::IndexTimer::start();
        let blobs = repo.tree_blobs(rev, &selected.source)?;
        timer.lap("revision.source_read", blobs.len());
        graph.unreadable_sources = selected
            .source
            .iter()
            .filter(|path| !blobs.contains_key(*path))
            .cloned()
            .collect();
        if !matches!(depth, RevisionDepth::Syntax) {
            graph.manifests = repo
                .tree_blobs(rev, &selected.manifests)?
                .into_iter()
                .map(|(path, text)| (PathBuf::from(path), text))
                .collect();
            timer.lap("revision.manifest_read", graph.manifests.len());
        }
        if !retain_parsed
            && matches!(depth, RevisionDepth::Resolved)
            && graph.unreadable_sources.is_empty()
            && graph.manifests.len() == selected.manifests.len()
            && let Some(db) = db
            && let Ok(Some(mut projected)) = Self::try_project(db, repo, &blobs, &graph.manifests)
        {
            projected.rev = graph.rev;
            projected.path_selection = graph.path_selection;
            projected.manifests = graph.manifests;
            return Ok((projected, None));
        }
        if !retain_parsed
            && matches!(depth, RevisionDepth::Resolved)
            && batched::eligible(&blobs, db, repo)
        {
            let sites = graph.build_batched(blobs, db, repo, Projection::Complete)?;
            return Ok((graph, Some(sites)));
        }
        // Use the existing deferred raw relation path on a projection miss.
        let defer_relations = matches!(depth, RevisionDepth::Resolved);
        graph.add_blobs_with_projection(blobs, db, repo, depth.extract_mode(), !defer_relations)?;
        timer.lap("revision.raw_graph", graph.symbols.len());
        match depth {
            RevisionDepth::Resolved => {
                let links = match db
                    .and_then(|db| graph.try_reuse_links_inner(db, repo, selected, !retain_parsed))
                {
                    Some(links) => links,
                    None => graph.resolve_links_certified(db, repo, selected)?,
                };
                let ranges = graph.project_resolved_links(
                    links,
                    retain_parsed,
                    db.is_some() && !retain_parsed,
                );
                if let Some(db) = db
                    && !ranges.is_empty()
                    && graph.unreadable_sources.is_empty()
                {
                    let _ = resolved::seed(db, repo, &mut graph, ranges);
                }
            }
            RevisionDepth::Fast => crate::fast::link(&mut graph),
            RevisionDepth::Syntax => {}
        }
        if !retain_parsed {
            graph.parsed.clear();
        }
        Ok((graph, None))
    }

    pub(super) fn try_project(
        db: &Connection,
        repo: &GitRepo,
        blobs: &BTreeMap<String, String>,
        manifests: &[(PathBuf, String)],
    ) -> Result<Option<Self>> {
        let mut timer = crate::IndexTimer::start();
        let Some(project) = repo.root().to_str() else {
            return Ok(None);
        };
        let cache_active = resolved::ensure_table(db).is_ok();
        // Proof, raw projections and resolved links share one SQLite snapshot.
        let tx = db.unchecked_transaction()?;
        let files = blobs
            .iter()
            .map(|(path, source)| (path.clone(), revcache::digest(source)))
            .collect::<BTreeMap<_, _>>();
        let Some(sources) =
            crate::revision_reuse::projection_sources(&tx, repo, &files, manifests)?
        else {
            return Ok(None);
        };
        timer.lap("revision.projection.proof", sources.len());
        let (symbols, inventory) = crate::revision_reuse::read_projection_symbols(&tx, project)?;
        timer.lap("revision.projection.symbols", symbols.len());
        // Decode one bounded source batch, apply its resolved evidence and
        // drop the raw facts before reading the next batch. The same emitter
        // and compact unresolved-call evidence preserve the main path's order.
        let Some(graph) =
            projection::load(&tx, project, &sources, symbols, &inventory, cache_active)?
        else {
            return Ok(None);
        };
        if graph.files != files {
            return Ok(None);
        }
        tx.commit()?;
        timer.lap(
            "revision.projection.project_resolved",
            graph.relations.len(),
        );
        timer.record("revision.projection.hit", "certified", graph.files.len(), 0);
        Ok(Some(graph))
    }

    pub(crate) fn symbols_selected(
        repo: &GitRepo,
        rev: &str,
        db: &Connection,
        paths: &[String],
        depth: RevisionDepth,
    ) -> Result<Vec<RevSymbol>> {
        let blobs = repo.tree_blobs(rev, paths)?;
        let repository = git::repository_key(repo.root()).ok();
        let parse = |db| parse_many(&blobs, db, repository.as_ref(), depth.extract_mode());
        let units = parse(Some(db)).or_else(|_| parse(None))?;
        let mut symbols = Vec::new();
        for (path, unit) in units {
            let ids = assign_ids(&path, &unit.symbols);
            symbols.extend(
                unit.symbols
                    .iter()
                    .zip(ids)
                    .map(|(symbol, id)| revision_symbol(&path, symbol, id)),
            );
        }
        Ok(symbols)
    }

    pub(crate) fn working_light(
        tree: &crate::tree::TrackedTree,
        mode: ExtractMode,
    ) -> Result<Self> {
        let mut graph = Self::default();
        let mut blobs = BTreeMap::new();
        for path in tree.snapshot_paths() {
            let source = parse::supports(Path::new(path));
            match crate::read(&tree.root, path) {
                Ok(Some(src)) if source => {
                    blobs.insert(path.to_owned(), src);
                }
                Ok(Some(src)) => {
                    graph.files.insert(path.into(), crate::digest(&src));
                    if mode == ExtractMode::Fast && git::is_resolution_manifest(Path::new(path)) {
                        graph.manifests.push((path.into(), src));
                    }
                }
                Ok(None) | Err(_) if source => graph.unreadable_sources.push(path.to_owned()),
                Ok(None) | Err(_) => {}
            }
        }
        let units = parse_many(&blobs, None, None, mode)?;
        for (path, src) in blobs {
            if let Some(unit) = units.get(&path) {
                graph.add_parsed_digest(&path, &crate::digest(&src), unit)?;
            }
        }
        if mode == ExtractMode::Fast {
            crate::fast::link(&mut graph);
        }
        Ok(graph)
    }

    pub fn load(repo: &GitRepo, rev: &str) -> Result<Self> {
        Self::load_cached(repo, rev, None)
    }

    /// Diff needs the full linker inventory, but only CALLS contribute to
    /// dependent counts. This partial projection must never enter graph caches.
    pub(crate) fn for_diff(repo: &GitRepo, rev: &str, db: Option<&Connection>) -> Result<Self> {
        let paths = repo.source_files(rev)?;
        let blobs = repo.tree_blobs(rev, &paths)?;
        let mut graph = Self {
            rev: rev.to_owned(),
            manifests: repo.manifests(rev)?,
            ..Self::default()
        };
        if batched::eligible(&blobs, None, repo) {
            graph
                .build_batched(blobs, db, repo, Projection::DiffCalls)?
                .materialize(&mut graph);
        } else {
            graph.add_blobs(blobs, db, repo, ExtractMode::Graph)?;
            graph.resolve_links()?;
        }
        Ok(graph)
    }

    pub fn load_cached(repo: &GitRepo, rev: &str, db: Option<&Connection>) -> Result<Self> {
        let mut graph = Self::load_unresolved_cached(repo, rev, db, None)?;
        graph.resolve_links()?;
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
            manifests: repo.manifests(&rev)?,
            ..Self::default()
        };
        let paths_from_tree = paths.is_none();
        let paths = match paths {
            Some(paths) => paths
                .iter()
                .filter(|path| !git::skip_revision_path(path))
                .filter(|path| parse::supports(Path::new(path)))
                .cloned()
                .collect::<Vec<_>>(),
            None => repo.source_files(&rev)?,
        };
        let blobs = if paths_from_tree {
            repo.tree_blobs(&rev, &paths)?
        } else {
            repo.blobs(&rev, &paths)?
        };
        graph.add_blobs(blobs, db, repo, ExtractMode::Graph)?;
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
            graph.add_blobs(
                repo.tree_blobs(&rev, &reload)?,
                db,
                repo,
                ExtractMode::Graph,
            )?;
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
        let parsed = parse_many(&blobs, None, None, ExtractMode::Graph)?;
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

    fn add_blobs(
        &mut self,
        blobs: BTreeMap<String, String>,
        db: Option<&Connection>,
        repo: &GitRepo,
        mode: ExtractMode,
    ) -> Result<()> {
        self.add_blobs_with_projection(blobs, db, repo, mode, true)
    }

    fn add_blobs_with_projection(
        &mut self,
        blobs: BTreeMap<String, String>,
        db: Option<&Connection>,
        repo: &GitRepo,
        mode: ExtractMode,
        project_raw_relations: bool,
    ) -> Result<()> {
        let repository = if mode == ExtractMode::Graph && db.is_some() {
            git::repository_key(repo.root()).ok()
        } else {
            None
        };
        let parsed = parse_many(&blobs, db, repository.as_ref(), mode)?;
        for (path, src) in blobs {
            if let Some(unit) = parsed.get(&path) {
                self.record_parsed(&path, &revcache::digest(&src), unit);
                if project_raw_relations {
                    Self::raw_relations(
                        &path,
                        &unit.symbols,
                        &unit.imports,
                        &mut self.externals,
                        |relation| self.relations.push(relation),
                    );
                }
            }
        }
        Ok(())
    }

    fn add_parsed_digest(
        &mut self,
        path: &str,
        digest: &str,
        unit: &Arc<ParsedUnit>,
    ) -> Result<()> {
        self.record_parsed(path, digest, unit);
        Self::raw_relations(
            path,
            &unit.symbols,
            &unit.imports,
            &mut self.externals,
            |relation| self.relations.push(relation),
        );
        Ok(())
    }

    fn record_parsed(&mut self, path: &str, digest: &str, unit: &Arc<ParsedUnit>) {
        self.parsed.insert(path.to_owned(), unit.clone());
        self.record_symbols(path, digest, unit);
    }

    fn record_symbols(&mut self, path: &str, digest: &str, unit: &ParsedUnit) {
        self.files.insert(path.to_owned(), digest.to_owned());
        self.record_source_symbols(path, &unit.symbols);
    }

    fn record_source_symbols(&mut self, path: &str, symbols: &[parse::Symbol]) {
        let ids = assign_ids(path, symbols);
        for (symbol, id) in symbols.iter().zip(ids) {
            self.symbols.push(revision_symbol(path, symbol, id));
        }
    }

    fn raw_calls(id: &str, symbol: &parse::Symbol, mut emit: impl FnMut(RevRelation)) {
        for call in &symbol.calls {
            emit(RevRelation {
                from_id: id.to_owned(),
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
    }

    fn raw_relations(
        path: &str,
        symbols: &[parse::Symbol],
        imports: &[crate::imports::Import],
        externals: &mut BTreeSet<String>,
        mut emit: impl FnMut(RevRelation),
    ) {
        for import in imports {
            externals.insert(import.module.clone());
            emit(RevRelation {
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
        let ids = assign_ids(path, symbols);
        for (symbol, id) in symbols.iter().zip(ids) {
            Self::raw_calls(&id, symbol, &mut emit);
            for (kind, sites) in parse::relation_sites(symbol) {
                for site in sites {
                    let (to_id, resolution, confidence, provenance) = if let Some((to_id, _, _)) =
                        relations::external_descriptor(kind, &site.name)
                    {
                        (to_id, "pattern".into(), 0.7, Provenance::Inferred)
                    } else {
                        (
                            format!("unresolved:{}", site.name),
                            site.inference
                                .as_deref()
                                .filter(|inference| *inference == graph::CONSTRUCTOR_CANDIDATE)
                                .unwrap_or("unresolved")
                                .into(),
                            0.0,
                            Provenance::Ambiguous,
                        )
                    };
                    emit(RevRelation {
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
                        externals.insert(format!("{external_kind}:{value}"));
                    }
                }
            }
            if let [(route, _)] = symbol.http.endpoints.as_slice() {
                emit(RevRelation {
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
                externals.insert(format!("route:{route}"));
            }
        }
    }

    fn project_resolved_links(
        &mut self,
        mut links: ResolvedLinks,
        retain_parsed: bool,
        collect_ranges: bool,
    ) -> Vec<resolved::SourceRange> {
        let mut timer = crate::IndexTimer::start();
        // Reserve the raw upper bound once; growing a million-row Vec can
        // otherwise briefly keep both the old and new allocations alive.
        let raw_count = self
            .parsed
            .values()
            .map(|unit| {
                unit.imports.len()
                    + unit
                        .symbols
                        .iter()
                        .map(|symbol| {
                            symbol.calls.len()
                                + parse::relation_sites(symbol)
                                    .iter()
                                    .map(|(_, sites)| sites.len())
                                    .sum::<usize>()
                                + usize::from(symbol.http.endpoints.len() == 1)
                        })
                        .sum::<usize>()
            })
            .sum::<usize>();
        self.relations
            .reserve(raw_count + links.similar.len() + links.returns.len() + links.overrides.len());
        // Keep canonical file/site order. Emit only surviving resolved edges,
        // releasing the parser products file by file when the caller does not
        // need them for historical diff reuse or auditing.
        let mut ranges = Vec::new();
        let mut symbol_start = 0;
        for (path, unit) in std::mem::take(&mut self.parsed) {
            let relation_start = self.relations.len();
            let call_start = self.unresolved_calls.len();
            let mut externals = BTreeSet::new();
            Self::raw_relations(
                &path,
                &unit.symbols,
                &unit.imports,
                &mut externals,
                |mut relation| {
                    links.apply_relation(&mut relation);
                    if keep_relation(&relation) {
                        self.relations.push(relation);
                    } else if relation.kind == "CALLS" {
                        self.unresolved_calls.push(links.unresolved_call(&relation));
                    }
                },
            );
            let symbol_end = symbol_start + unit.symbols.len();
            if collect_ranges {
                ranges.push(resolved::SourceRange {
                    path: path.clone(),
                    symbols: symbol_start..symbol_end,
                    relations: relation_start..self.relations.len(),
                    calls: call_start..self.unresolved_calls.len(),
                    externals: externals.clone(),
                });
            }
            self.externals.append(&mut externals);
            symbol_start = symbol_end;
            if retain_parsed {
                self.parsed.insert(path, unit);
            }
        }
        links.append_derived(self);
        drop(links);
        timer.lap("revision.links.project_resolved", self.relations.len());
        ranges
    }

    /// Resolve CALLS with the same import / receiver / path linker used by the
    /// working-tree index.
    pub fn resolve_links(&mut self) -> Result<()> {
        let mut db = self.scratch_connection()?;
        let tx = db.transaction()?;
        let links = self.resolve_links_in(&tx)?;
        tx.commit()?;
        drop(db);
        self.apply_links(links);
        Ok(())
    }

    fn resolve_links_certified(
        &self,
        db: Option<&Connection>,
        repo: &GitRepo,
        selected: &RevisionPaths,
    ) -> Result<ResolvedLinks> {
        if let Some(db) = db
            && let Some(links) = self.try_certify_existing(db, repo, selected)
        {
            return Ok(links);
        }
        // Legacy databases and invalidated certificates have no evidence that
        // every working-index relation matches the immutable graph. The
        // reference build supplies that evidence once without rebuilding or
        // modifying the working index's symbol/link/search rows.
        let mut scratch = self.scratch_connection()?;
        let tx = scratch.transaction()?;
        let links = self.resolve_links_in(&tx)?;
        if let Some(db) = db {
            self.try_certify_links(db, repo, selected, &tx, &links);
        }
        tx.commit()?;
        Ok(links)
    }

    fn scratch_connection(&self) -> Result<Connection> {
        // A full repository can produce millions of call/relation rows.
        // A private temporary SQLite database spills clean pages to disk;
        // small graphs retain the cheap in-memory path.
        let large = self.symbols.len() >= 20_000
            || self.relations.len() >= 200_000
            || self
                .parsed
                .values()
                .flat_map(|unit| &unit.symbols)
                .map(|symbol| symbol.calls.len())
                .sum::<usize>()
                >= 100_000;
        Self::open_scratch(large)
    }

    fn open_scratch(large: bool) -> Result<Connection> {
        let db = if large {
            let db = Connection::open("")?;
            db.execute_batch("PRAGMA cache_size=-32768; PRAGMA temp_store=FILE; PRAGMA cache_spill=ON; PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF;")?;
            db
        } else {
            Connection::open_in_memory()?
        };
        memora_storage::apply_sql(&db, &transient_schema())?;
        Ok(db)
    }

    fn try_certify_existing(
        &self,
        db: &Connection,
        repo: &GitRepo,
        selected: &RevisionPaths,
    ) -> Option<ResolvedLinks> {
        let mut timer = crate::IndexTimer::start();
        let result = (|| -> Result<Option<ResolvedLinks>> {
            let Some(project) = repo.root().to_str() else {
                return Ok(None);
            };
            let tx = db.unchecked_transaction()?;
            let Some(proof) = crate::revision_reuse::revision_proof(&tx, repo, self, selected)?
            else {
                return Ok(None);
            };
            if !raw_audit::matches(&tx, project, self)? {
                return Ok(None);
            }
            timer.lap("revision.links.certify_raw_audit", self.symbols.len());
            let before = raw_audit::hierarchy_digest(&tx, project)?;
            let mut paths = PathDeps::default();
            for (manifest, src) in &self.manifests {
                paths.collect(manifest, src);
            }
            tx.execute_batch("SAVEPOINT certify_existing_links")?;
            raw_audit::watch_changes(&tx)?;
            let candidates = graph::link(&tx, project, &paths)?;
            let changed = raw_audit::has_changes(&tx)?;
            let after = raw_audit::hierarchy_digest(&tx, project)?;
            tx.execute_batch("ROLLBACK TO certify_existing_links; RELEASE certify_existing_links")?;
            timer.lap(
                "revision.links.certify_existing_verify",
                self.relations.len(),
            );
            if changed || before != after {
                return Ok(None);
            }
            let links = ResolvedLinks::read(&tx, project, &self.symbols)?;
            crate::revision_reuse::certify_revision(&tx, &proof, true, Some(candidates))?;
            tx.commit()?;
            proof.cache_projection(db, self);
            timer.lap(
                "revision.links.certify_existing_write",
                links.relations.len() + links.calls.len(),
            );
            Ok(Some(links))
        })();
        result.ok().flatten()
    }

    fn try_certify_links(
        &self,
        db: &Connection,
        repo: &GitRepo,
        selected: &RevisionPaths,
        scratch: &Connection,
        expected: &ResolvedLinks,
    ) {
        let mut clock = crate::IndexTimer::start();
        let result = (|| -> Result<bool> {
            let Some(project) = repo.root().to_str() else {
                return Ok(false);
            };
            // A read snapshot must protect the inventory, link comparison
            // and certificate write together. If a concurrent index refresh
            // prevents the upgrade, return the independent revision graph.
            let tx = db.unchecked_transaction()?;
            let Some(proof) = crate::revision_reuse::revision_proof(&tx, repo, self, selected)?
            else {
                return Ok(false);
            };
            clock.lap("revision.links.certify_proof", self.files.len());
            let actual = ResolvedLinks::read(&tx, project, &self.symbols)?;
            if !expected.exact_eq(&actual) {
                return Ok(false);
            }
            clock.lap(
                "revision.links.certify_compare",
                actual.relations.len() + actual.calls.len(),
            );
            // Matching exported links certify this input. Only a complete
            // raw audit is sufficient to carry that trust through a later
            // localized index refresh.
            let trusted = same_link_inputs(scratch, &tx, project).unwrap_or(false);
            clock.record(
                "revision.links.certify_inputs",
                if trusted { "trusted" } else { "output_only" },
                self.symbols.len(),
                0,
            );
            crate::revision_reuse::certify_revision(&tx, &proof, trusted, None)?;
            tx.commit()?;
            if trusted {
                proof.cache_projection(db, self);
            }
            clock.lap("revision.links.certify_write", 1);
            Ok(true)
        })();
        if !matches!(result, Ok(true)) {
            clock.lap("revision.links.certify_miss", 0);
        }
    }

    #[cfg(test)]
    fn try_reuse_links(
        &self,
        db: &Connection,
        repo: &GitRepo,
        selected: &RevisionPaths,
    ) -> Option<ResolvedLinks> {
        self.try_reuse_links_inner(db, repo, selected, false)
    }

    fn try_reuse_links_inner(
        &self,
        db: &Connection,
        repo: &GitRepo,
        selected: &RevisionPaths,
        repair_projection: bool,
    ) -> Option<ResolvedLinks> {
        let mut clock = crate::IndexTimer::start();
        // The proof and the relation reads must see the same SQLite snapshot.
        // Collect the projection before changing the raw revision graph, so a
        // missing certificate or failed read can fall back to the full linker.
        let reused = (|| -> Result<Option<ResolvedLinks>> {
            let Some(project) = repo.root().to_str() else {
                return Ok(None);
            };
            let tx = db.unchecked_transaction()?;
            if !crate::revision_reuse::can_reuse(&tx, repo, self, selected)? {
                return Ok(None);
            }
            clock.lap("revision.links.reuse_proof", self.files.len());
            let links = ResolvedLinks::read(&tx, project, &self.symbols)?;
            let repair = if repair_projection
                && let Ok(repository) = git::repository_key(repo.root())
                && let Ok(Some(proof)) =
                    crate::revision_reuse::index_certificate(&tx, project, &repository)
                && proof.trusted
            {
                Some(proof)
            } else {
                None
            };
            tx.commit()?;
            if let Some(proof) = repair {
                let _ = projection::store_graph(db, project, self, proof.inputs.source_fragments());
            }
            Ok(Some(links))
        })();
        let Ok(Some(links)) = reused else {
            clock.lap("revision.links.reuse_miss", 0);
            return None;
        };
        clock.lap(
            "revision.links.reuse_read",
            links.relations.len() + links.calls.len(),
        );
        Some(links)
    }

    fn resolve_links_in(&self, db: &Connection) -> Result<ResolvedLinks> {
        let mut timer = crate::IndexTimer::start();
        let project = "revision";
        let mut file_ids = BTreeMap::new();
        for (path, digest) in &self.files {
            db.prepare_cached("INSERT INTO code_file(project,path,digest) VALUES(?,?,?)")?
                .execute(params![project, path, digest])?;
            file_ids.insert(path.clone(), db.last_insert_rowid());
        }
        self.index_manifests(db, &mut file_ids)?;
        for path in self.files.keys() {
            let Some(unit) = self.parsed.get(path) else {
                continue;
            };
            let file = file_ids[path];
            Self::index_unit(db, file, path, unit, Projection::Complete)?;
        }
        timer.lap("revision.links.transient_index", self.symbols.len());
        self.link_scratch(db, Projection::Complete)?;
        timer.lap("revision.links.transient_link", self.symbols.len());
        let links = ResolvedLinks::read(db, project, &self.symbols)?;
        timer.lap(
            "revision.links.read",
            links.relations.len() + links.calls.len(),
        );
        Ok(links)
    }

    fn index_manifests(&self, db: &Connection, file_ids: &mut BTreeMap<String, i64>) -> Result<()> {
        let project = "revision";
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
        Ok(())
    }

    fn index_unit(
        db: &Connection,
        file: i64,
        path: &str,
        unit: &ParsedUnit,
        projection: Projection,
    ) -> Result<()> {
        crate::tree::record_package(db, file, unit.package.as_deref())?;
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
                    "INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls,is_test,stable_id,signature,body_hash,similarity_sketch)
                     VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)",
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
                        symbol.body_hash,
                        symbol.similarity_sketch.as_ref().map(crate::similarity::Sketch::encode)
                    ],
                )?;
            let id = db.last_insert_rowid();
            for site in &symbol.calls {
                db.prepare_cached(
                        "INSERT INTO code_call(caller,name,receiver,line,col,inference,inferred_type,returned) VALUES(?,?,?,?,?,?,?,?)
                         ON CONFLICT(caller,name,receiver,line,col) DO NOTHING",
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
            // The call linker reads definitions, imports and code_call.
            // Its code_rel branch only updates non-call sites.
            if projection == Projection::Complete {
                crate::relations::insert_sites(db, id, symbol)?;
            }
        }
        Ok(())
    }

    fn link_scratch(&self, db: &Connection, projection: Projection) -> Result<()> {
        let mut paths = PathDeps::default();
        for (manifest, src) in &self.manifests {
            paths.collect(manifest, src);
        }
        if projection == Projection::DiffCalls {
            return graph::link_diff_calls(db, "revision", &paths);
        }
        graph::link(db, "revision", &paths)?;
        Ok(())
    }

    fn apply_links(&mut self, links: ResolvedLinks) {
        let mut timer = crate::IndexTimer::start();
        links.apply(self);
        timer.lap("revision.links.apply", self.relations.len());
    }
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
