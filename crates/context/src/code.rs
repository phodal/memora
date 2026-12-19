//! A conversation is evidence for navigation only. It never grants recall eligibility.
use crate::{
    ContextEngine,
    retrieval::terms,
    session::{SessionHit, SessionQuery},
};
use anyhow::{Result, ensure};
#[cfg(feature = "local-model")]
pub use memora_code::{AutoQueue, Batch, IndexTimer, Priority, VectorCache, VectorProgress};
pub use memora_code::{
    Capabilities, ChangeSet, CommitInfo, DefResult, ExplainResult, HealthReport, Hit, ImpactReport,
    Location, NeighborResult, Report, Results as CodeResults, SymbolCard, TrackedTree,
};
use memora_code::{CodeIndex, Hint, Results};
use serde::Serialize;
use std::collections::BTreeSet;

#[cfg(feature = "local-model")]
mod decision;
#[cfg(feature = "local-model")]
mod rank;
#[cfg(feature = "local-model")]
pub use rank::{Ranking, RerankPolicy, clear_lead};

#[derive(Serialize)]
pub struct CodeContext {
    #[serde(flatten)]
    pub results: Results,
    pub history: Vec<SessionHit>,
    #[cfg(feature = "local-model")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rerank: Option<Ranking>,
}
pub struct CodeOptions {
    pub limit: usize,
    pub semantic: bool,
    pub history: bool,
    pub expand: bool,
    pub modules: bool,
}
impl ContextEngine<'_> {
    pub fn code_index(&self) -> CodeIndex<'_> {
        CodeIndex::new(self.db, self.project)
    }
    pub fn code_def(&self, name: &str, file: Option<&str>) -> Result<DefResult> {
        self.code_index().def(name, file)
    }
    pub fn code_explain(&self, name: &str, file: Option<&str>) -> Result<ExplainResult> {
        self.code_index().explain(name, file)
    }
    pub fn code_neighbors(
        &self,
        name: &str,
        file: Option<&str>,
        relation: &str,
        direction: &str,
        depth: usize,
    ) -> Result<NeighborResult> {
        self.code_index()
            .graph_neighbors(name, file, relation, direction, depth)
    }
    pub fn code_impact(
        &self,
        name: &str,
        file: Option<&str>,
        depth: usize,
    ) -> Result<ImpactReport> {
        self.code_index().impact(name, file, depth)
    }
    pub fn code_commit(&self, rev: &str) -> Result<(memora_code::CommitInfo, ChangeSet)> {
        self.code_index().commit_change(rev)
    }
    pub fn code_diff(&self, base: &str, head: &str) -> Result<ChangeSet> {
        self.code_index().diff_change(base, head)
    }
    pub fn code_snapshot(&self) -> Result<String> {
        self.code_index().snapshot_ndjson()
    }
    pub fn code_query(&self, query: &str, limit: usize) -> Result<CodeResults> {
        self.code_index().graph_query(query, limit)
    }
    pub fn code_health(&self) -> Result<HealthReport> {
        self.code_index().health()
    }
    pub fn code_capabilities(&self) -> Capabilities {
        self.code_index().capabilities()
    }
    pub fn code_symbols(&self) -> Result<String> {
        self.code_index().symbols_ndjson()
    }
    pub fn code_edges(&self, relation: Option<&str>) -> Result<String> {
        self.code_index().edges_ndjson(relation)
    }
    pub fn code_scip(&self) -> Result<Vec<u8>> {
        self.code_index().scip_bytes()
    }
    pub fn code_checkpoint(&self, rev: &str) -> Result<(CommitInfo, ChangeSet)> {
        self.code_index().checkpoint_change(rev)
    }
    pub fn code(
        &self,
        query: &str,
        limit: usize,
        semantic: bool,
        history: bool,
        now: i64,
    ) -> Result<CodeContext> {
        self.code_with_options(
            query,
            CodeOptions {
                limit,
                semantic,
                history,
                expand: true,
                modules: false,
            },
            now,
        )
    }

    pub fn code_with_options(
        &self,
        query: &str,
        options: CodeOptions,
        now: i64,
    ) -> Result<CodeContext> {
        self.code_internal(query, options, now, false)
    }

    #[cfg(feature = "local-model")]
    pub fn code_refined(&self, query: &str, options: CodeOptions, now: i64) -> Result<CodeContext> {
        self.code_internal(query, options, now, true)
    }

    fn code_internal(
        &self,
        query: &str,
        options: CodeOptions,
        now: i64,
        _refine: bool,
    ) -> Result<CodeContext> {
        let CodeOptions {
            limit,
            semantic,
            history,
            expand,
            modules,
        } = options;
        ensure!(
            !query.trim().is_empty() && query.len() <= 4096 && (1..=50).contains(&limit),
            "invalid code search"
        );
        let mut hints = Vec::new();
        let mut messages = Vec::new();
        if history {
            let keys = terms(query);
            let mut request = SessionQuery::new(query);
            request.limit = 12;
            // Split unspaced questions for FTS, preserve the original embedding prompt.
            let words = keys.iter().take(32).cloned().collect::<Vec<_>>().join(" ");
            let page = self.session_candidates(
                &request,
                now,
                if words.is_empty() { query } else { &words },
                semantic,
            )?;
            for mut hit in page.items {
                let body = std::mem::take(&mut hit.content);
                let links = references(&body, &keys, self.project, hit.occurrence);
                let weight = links.iter().map(|h| h.weight).fold(0f32, f32::max);
                let count = terms(&body).intersection(&keys).count();
                let sim = hit.similarity.unwrap_or_default();
                if links.is_empty() && count < 2.min(keys.len().max(1)) && sim < 0.55 {
                    continue;
                }
                if let Some(best) = links.iter().max_by(|a, b| a.weight.total_cmp(&b.weight))
                    && let Some((start, _)) = body.match_indices(&best.path).next()
                {
                    let pos = body[..start]
                        .char_indices()
                        .rev()
                        .nth(55)
                        .map_or(0, |(i, _)| i);
                    hit.content = body[pos..].chars().take(260).collect();
                }
                if hit.content.is_empty() {
                    hit.content = crate::session::excerpt(&body, &words);
                }
                messages.push((weight + sim + 0.05 * count.min(10) as f32, hit, links));
            }
            messages.sort_by(|a, b| b.0.total_cmp(&a.0));
            messages.truncate(5);
        }
        let history = messages
            .into_iter()
            .map(|(_, hit, links)| {
                hints.extend(links);
                hit
            })
            .collect();
        let index = self
            .code_index()
            .with_expansion(expand)
            .with_modules(modules);
        #[cfg(feature = "local-model")]
        let index = index.with_refinement(_refine);
        let results = index.search(query, limit, semantic, &hints)?;
        Ok(CodeContext {
            results,
            history,
            #[cfg(feature = "local-model")]
            rerank: None,
        })
    }
}

// Interpret a location only inside the matching section of a long review.
// The index resolves paths, never open a path from a conversation.
fn references(text: &str, keys: &BTreeSet<String>, project: &str, occurrence: i64) -> Vec<Hint> {
    let mut out = Vec::new();
    for (pos, _) in text.match_indices([':', '#']).take(512) {
        let right = text[pos + 1..].trim_start_matches('L');
        let Some(line) = right
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|s| s.parse::<usize>().ok())
        else {
            continue;
        };
        let raw = text[..pos]
            .rsplit(|c: char| !(c.is_alphanumeric() || "_-./".contains(c)))
            .next()
            .unwrap_or_default();
        let path = raw
            .strip_prefix(project)
            .and_then(|s| s.strip_prefix('/'))
            .unwrap_or(raw)
            .trim_start_matches("./");
        if !path.contains('.') || path.starts_with('/') || line == 0 || line > 1_048_576 {
            continue;
        }
        let before = text[..pos].rsplit("\n#").next().unwrap_or_default();
        let start = before.char_indices().rev().nth(120).map_or(0, |(i, _)| i);
        let after = right
            .split("\n#")
            .next()
            .unwrap_or_default()
            .chars()
            .take(280)
            .collect::<String>();
        let local = terms(&format!("{} {after}", &before[start..]));
        let n = keys.intersection(&local).count();
        // Headings narrow the subject of a review section. Discount incidental
        // overlap in paragraphs that describe a different change.
        let heading = before.lines().next().unwrap_or_default();
        let in_heading = keys.intersection(&terms(heading)).count();
        if n >= keys.len().clamp(1, 3) || (n >= 2 && in_heading >= 2) {
            out.push(Hint {
                occurrence,
                path: path.to_owned(),
                line,
                weight: (n as f32 / 5.).min(1.),
            });
        }
        if out.len() >= 12 {
            break;
        }
    }
    out
}
