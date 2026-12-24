//! Git revision-scoped definition, explanation, and neighbor queries.

use super::{
    DefResult, ExplainResult, Neighbor, NeighborResult, SymbolCard, graph_direction,
};
use crate::{
    CodeIndex,
    git::GitRepo,
    revision::{RevSymbol, RevisionDepth, RevisionGraph},
    revision_cache,
    revision_navigation::Navigation,
};
use anyhow::{Result, ensure};
use std::collections::BTreeSet;

impl CodeIndex<'_> {
    /// Find a symbol definition at a pinned Git revision without mutating or
    /// reading the working-tree index.
    pub fn def_revision(
        &self,
        revision: &str,
        name: &str,
        file: Option<&str>,
    ) -> Result<DefResult> {
        self.navigate_revision(revision, name, |repo, commit, index| {
            let mut definitions = index.lookup(name, file)?;
            // Hydrate only a unique match after path filtering. Use the resolved
            // commit even if the ref moves. Never substitute a working-tree file.
            if let [card] = definitions.as_mut_slice()
                && card.start > 0
                && card.end >= card.start
                && let Some(source) = repo.blob(commit, &card.path)?
            {
                card.snippet = source
                    .lines()
                    .skip(card.start - 1)
                    .take((card.end - card.start + 1).min(40))
                    .collect::<Vec<_>>()
                    .join("\n")
                    .chars()
                    .take(3000)
                    .collect();
            }
            Ok(DefResult {
                query: name.into(),
                definitions,
                view: "committed_tree".into(),
                revision: Some(commit.into()),
            })
        })
    }

    /// Explain a symbol from a committed revision.
    pub fn explain_revision(
        &self,
        revision: &str,
        name: &str,
        file: Option<&str>,
    ) -> Result<ExplainResult> {
        self.navigate_revision(revision, name, |_, commit, index| {
            let definitions = index.lookup(name, file)?;
            let (callers, callees) = if definitions.len() == 1 {
                (
                    revision_neighbors(index, &definitions[0].id, "in", "CALLS", 1)?,
                    revision_neighbors(index, &definitions[0].id, "out", "CALLS", 1)?,
                )
            } else {
                (Vec::new(), Vec::new())
            };
            Ok(ExplainResult {
                query: name.into(),
                definitions,
                callers,
                callees,
                view: "committed_tree".into(),
                revision: Some(commit.into()),
            })
        })
    }

    /// List neighbors from a committed revision.
    pub fn graph_neighbors_revision(
        &self,
        revision: &str,
        name: &str,
        file: Option<&str>,
        relation: &str,
        direction: &str,
        depth: usize,
    ) -> Result<NeighborResult> {
        let direction = graph_direction(direction)?;
        self.navigate_revision(revision, name, |_, commit, index| {
            let definitions = index.lookup(name, file)?;
            let neighbors = if definitions.len() == 1 {
                revision_neighbors(index, &definitions[0].id, direction, relation, depth.max(1))?
            } else {
                Vec::new()
            };
            Ok(NeighborResult {
                query: name.into(),
                definitions,
                neighbors,
                view: "committed_tree".into(),
                revision: Some(commit.into()),
            })
        })
    }

    pub(super) fn navigate_revision<T>(
        &self,
        revision: &str,
        name: &str,
        query: impl Fn(&GitRepo, &str, &Navigation<'_>) -> Result<T>,
    ) -> Result<T> {
        ensure!(!name.is_empty() && name.len() <= 180, "invalid symbol");
        let repo = GitRepo::open(self.project)?;
        revision_cache::navigate(
            self.db,
            &repo,
            revision,
            &self.revision_paths,
            |commit, index| query(&repo, commit, index),
        )
    }

    /// Load the resolved, project-scoped facts for a committed tree. Reuses
    /// the same persistent graph cache and file selection as a full committed
    /// snapshot, without serializing NDJSON or calculating history-only edges.
    pub fn load_revision(&self, revision: &str) -> Result<RevisionGraph> {
        self.load_revision_at_depth(revision, RevisionDepth::Resolved)
    }

    /// Internal graph endpoints for Studio. Omits external targets and
    /// unresolved evidence. Use load_revision for complete exports.
    pub fn load_studio_revision(&self, revision: &str) -> Result<RevisionGraph> {
        revision_cache::load_projected(
            self.db,
            &GitRepo::open(self.project)?,
            revision,
            &self.revision_paths,
            RevisionDepth::Resolved,
            Some(revision_cache::studio_edge),
            true,
        )
    }

    pub(super) fn load_revision_at_depth(
        &self,
        revision: &str,
        depth: RevisionDepth,
    ) -> Result<RevisionGraph> {
        let repo = GitRepo::open(self.project)?;
        revision_cache::load(self.db, &repo, revision, &self.revision_paths, depth)
    }

}

pub(crate) fn revision_card(symbol: &RevSymbol) -> SymbolCard {
    SymbolCard {
        id: symbol.id.clone(),
        path: symbol.path.clone(),
        name: symbol.name.clone(),
        qualified: symbol.qualified.clone(),
        kind: symbol.kind.clone(),
        start: symbol.start,
        end: symbol.end,
        signature: symbol.signature.clone(),
        is_test: symbol.is_test,
        // RevisionGraph deliberately keeps parse products compact. A caller
        // can request the source through snapshot/symbol records when it needs
        // the full body, while definition cards still preserve stable identity
        // and declaration coordinates.
        snippet: String::new(),
    }
}

fn revision_endpoint(index: &Navigation<'_>, id: &str) -> Result<Option<SymbolCard>> {
    if let Some(symbol) = index.symbol(id)? {
        return Ok(Some(symbol));
    }
    if let Some(path) = id.strip_prefix("file:") {
        return Ok(Some(SymbolCard {
            id: id.to_owned(),
            path: path.to_owned(),
            name: path.to_owned(),
            qualified: path.to_owned(),
            kind: "file".into(),
            start: 1,
            end: 1,
            signature: String::new(),
            is_test: false,
            snippet: String::new(),
        }));
    }
    if id.starts_with("external:") {
        let value = id.trim_start_matches("external:");
        return Ok(Some(SymbolCard {
            id: id.to_owned(),
            path: String::new(),
            name: value.to_owned(),
            qualified: id.to_owned(),
            kind: "external".into(),
            start: 1,
            end: 1,
            signature: String::new(),
            is_test: false,
            snippet: String::new(),
        }));
    }
    Ok(None)
}

pub(crate) fn revision_lookup(
    graph: &RevisionGraph,
    name: &str,
    file: Option<&str>,
) -> Result<Vec<SymbolCard>> {
    ensure!(!name.is_empty() && name.len() <= 180, "invalid symbol");
    let mut found = graph
        .symbols
        .iter()
        .filter(|symbol| {
            (symbol.name == name || symbol.qualified == name)
                && file.is_none_or(|path| path == symbol.path)
        })
        .map(revision_card)
        .collect::<Vec<_>>();
    found.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then(left.start.cmp(&right.start))
            .then(left.qualified.cmp(&right.qualified))
    });
    Ok(found)
}

pub(crate) fn revision_neighbors(
    index: &Navigation<'_>,
    root: &str,
    direction: &str,
    relation: &str,
    depth: usize,
) -> Result<Vec<Neighbor>> {
    let relation = crate::relations::normalize(relation);
    if !crate::relations::known(&relation) {
        return Ok(Vec::new());
    }
    if direction == "both" {
        let mut inbound = revision_neighbors(index, root, "in", &relation, depth)?;
        inbound.extend(revision_neighbors(index, root, "out", &relation, depth)?);
        return Ok(inbound);
    }
    let initial = if relation == "IMPORTS" {
        index
            .symbol(root)?
            .map(|symbol| format!("file:{}", symbol.path))
            .unwrap_or_else(|| root.to_owned())
    } else {
        root.to_owned()
    };
    let outgoing = direction == "out";
    let mut frontier = vec![initial.clone()];
    let mut seen = BTreeSet::from([(initial, String::new())]);
    let mut output = Vec::new();
    for hop in 1..=depth.min(4) {
        let mut next = Vec::new();
        for current in &frontier {
            for edge in index.edges(current, outgoing, &relation)? {
                let target = if outgoing { edge.to_id } else { edge.from_id };
                if !seen.insert((target.clone(), edge.kind.clone())) {
                    continue;
                }
                let Some(symbol) = revision_endpoint(index, &target)? else {
                    continue;
                };
                next.push(target);
                output.push(Neighbor {
                    call_sites: Vec::new(),
                    depth: hop,
                    via_id: (hop > 1).then(|| current.clone()),
                    symbol,
                    direction: direction.into(),
                    relation: edge.kind,
                    line: edge.line,
                    resolution: Some(edge.resolution),
                    confidence: Some(edge.confidence),
                    provenance: edge.provenance,
                });
            }
        }
        frontier = next;
        if frontier.is_empty() {
            break;
        }
    }
    Ok(output)
}

