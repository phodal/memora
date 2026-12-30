//! Read-only task context across memory, optional code search, and decision ranking.
//! No workspace discovery or model lifecycle.
#[cfg(feature = "code")]
pub mod budget;
mod context;
pub mod contract;
pub mod evidence;
mod pack;
mod passages;
#[cfg(feature = "local-model")]
pub mod rerank;
#[cfg(feature = "code")]
pub mod task;
pub use memora_memory::retrieval;
pub mod session;
use anyhow::{Result, ensure};
pub use context::{MemoryExcerpt, MemoryRecallResult, RecallDemotion};
// Compatibility names for the original memory-only API.
pub use contract::{ContextResult as Context, RetrievalRequest as ContextRequest};
pub use memora_memory::{Applicability, CheckedLocus, MemoryApplicability};
use memora_memory::{Memory, State};
pub use pack::{COMPACT_PACK_SCHEMA, ContextPack, MemoryProvenance, PackFormat, PackRequest};
use rusqlite::Connection;
use serde::Serialize;
use std::collections::HashMap;

pub use contract::{ContextResult, HandoffSnapshot, RetrievalRequest};
#[cfg(feature = "code")]
pub use contract::{EvidenceCandidate, ProviderResult};
pub use memora_memory::MemoryRecallRequest;
#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Selected,
    OverBudget,
    RankLimit,
    BelowThreshold,
    Withheld,
}

#[derive(Serialize)]
pub struct Candidate {
    pub id: i64,
    pub bytes: usize,
    pub signals: retrieval::Signals,
    pub relevance: Option<f32>,
    pub outcome: Outcome,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RetrievalMode {
    Lexical,
    Hybrid,
    EmbeddingOffline,
    RerankOffline,
}

#[derive(Serialize)]
pub struct RecallTrace {
    pub context: Context,
    pub candidates: Vec<Candidate>,
    pub mode: RetrievalMode,
}

/// Human-only simulation. Pending records are never part of the actual run.
pub struct Inspection {
    pub actual: RecallTrace,
    pub preview: Context,
    pub results: Vec<Memory>,
    pub similarity: HashMap<i64, f32>,
    pub relevance: HashMap<i64, f32>,
}

pub struct ContextEngine<'a> {
    #[cfg(feature = "maxscore")]
    maxscore: Option<&'a memora_code::MaxScoreCache>,
    db: &'a Connection,
    project: &'a str,
}
impl<'a> ContextEngine<'a> {
    pub fn for_store(store: &'a memora_memory::MemoryStore) -> Self {
        Self::new(store.connection(), store.project())
    }
    pub fn new(db: &'a Connection, project: &'a str) -> Self {
        Self {
            db,
            project,
            #[cfg(feature = "maxscore")]
            maxscore: None,
        }
    }
    #[cfg(feature = "maxscore")]
    pub fn with_maxscore(mut self, cache: Option<&'a memora_code::MaxScoreCache>) -> Self {
        self.maxscore = cache;
        self
    }
    pub fn recall(&self, q: &ContextRequest, now: i64) -> Result<Context> {
        Ok(self.inspect(q, now)?.context)
    }
    pub fn inspect(&self, q: &ContextRequest, now: i64) -> Result<RecallTrace> {
        self.inspect_with_filter(q, now, |_| Ok(Vec::new()))
    }

    /// Rank once, then run `filter` over the ranked candidate IDs to determine
    /// which records to withhold before budget packing. Avoids double scoring
    /// and model inference when stale records must be excluded.
    pub fn inspect_with_filter(
        &self,
        q: &ContextRequest,
        now: i64,
        filter: impl FnOnce(&[i64]) -> Result<Vec<i64>>,
    ) -> Result<RecallTrace> {
        let mut scoring = Scoring::load(self, q, now, false)?;
        Ok(self
            .active_with_filter(q, now, &mut scoring, |ids| Ok((filter(ids)?, 0)))?
            .0)
    }

    /// Rank as usual, then pack only memories whose IDs are not in `exclude`.
    /// Used by the runtime to withhold stale code-bound records from delivery
    /// while still listing them as inspect candidates.
    pub fn inspect_excluding(
        &self,
        q: &ContextRequest,
        now: i64,
        exclude: &[i64],
    ) -> Result<RecallTrace> {
        self.inspect_with_filter(q, now, |_| Ok(exclude.to_vec()))
    }

    /// Return the exact approved records used to select passages. A caller
    /// issuing references can recheck these contents against the live store
    /// instead of applying old byte offsets to a later version of a record.
    pub fn recall_with_sources(
        &self,
        q: &ContextRequest,
        now: i64,
    ) -> Result<(Context, Vec<Memory>)> {
        self.recall_with_sources_filtered(q, now, |_| Ok(Vec::new()))
    }

    /// Single-pass variant of [`Self::recall_with_sources`] that lets the
    /// caller withhold ineligible (e.g. stale code-bound) candidate IDs before
    /// budget packing.
    pub fn recall_with_sources_filtered(
        &self,
        q: &ContextRequest,
        now: i64,
        filter: impl FnOnce(&[i64]) -> Result<Vec<i64>>,
    ) -> Result<(Context, Vec<Memory>)> {
        let mut scoring = Scoring::load(self, q, now, false)?;
        let (trace, mut eligible) =
            self.active_with_filter(q, now, &mut scoring, |ids| Ok((filter(ids)?, 0)))?;
        eligible.retain(|memory| trace.context.selected.contains(&memory.id));
        Ok((trace.context, eligible))
    }

    /// Reserve space for review notices after ranking, before packing any
    /// actionable memory. The selected records still match delivery receipts.
    pub fn recall_with_notices(
        &self,
        q: &ContextRequest,
        now: i64,
        filter: impl FnOnce(&[i64]) -> Result<(Vec<i64>, Vec<String>)>,
    ) -> Result<(Context, Vec<Memory>)> {
        let mut scoring = Scoring::load(self, q, now, false)?;
        let mut notices = Vec::new();
        let mut suffix = String::new();
        let (trace, mut eligible) = self.active_with_filter(q, now, &mut scoring, |ids| {
            let (excluded, conflicts) = filter(ids)?;
            notices = conflicts;
            for notice in &notices {
                if suffix.len() + notice.len() < q.budget {
                    suffix.push_str(notice);
                    suffix.push('\n');
                }
            }
            Ok((excluded, suffix.len()))
        })?;
        let mut context = trace.context;
        eligible.retain(|memory| context.selected.contains(&memory.id));
        context.text.push_str(&suffix);
        context.bytes = context.text.len();
        context.conflicts = notices;
        Ok((context, eligible))
    }

    /// Compute the real projection first. A trial cannot take a slot from it.
    pub fn simulate(&self, q: &ContextRequest, trial: &[i64], now: i64) -> Result<Inspection> {
        self.simulate_with_filter(q, trial, now, |_| Ok(Vec::new()))
    }

    pub fn simulate_excluding(
        &self,
        q: &ContextRequest,
        trial: &[i64],
        now: i64,
        exclude: &[i64],
    ) -> Result<Inspection> {
        self.simulate_with_filter(q, trial, now, |_| Ok(exclude.to_vec()))
    }

    /// Single-pass simulation with a candidate withholding filter evaluated
    /// once over the ranked active candidates.
    pub fn simulate_with_filter(
        &self,
        q: &ContextRequest,
        trial: &[i64],
        now: i64,
        filter: impl FnOnce(&[i64]) -> Result<Vec<i64>>,
    ) -> Result<Inspection> {
        let mut scoring = Scoring::load(self, q, now, true)?;
        let (actual, mut results) =
            self.active_with_filter(q, now, &mut scoring, |ids| Ok((filter(ids)?, 0)))?;
        let withheld = &actual.context.withheld;
        let mixed: Vec<_> = retrieval::blend(self.db, self.project, q, now, true, &scoring.scores)?
            .into_iter()
            .map(|r| r.memory)
            .filter(|memory| !withheld.contains(&memory.id))
            .collect();
        scoring.prepare_passages(&mixed, q);
        #[cfg(feature = "local-model")]
        let mixed = if !scoring.scores.is_empty() {
            let mut mixed = mixed;
            mixed.retain(|m| m.state == State::Pending || results.iter().any(|e| e.id == m.id));
            scoring
                .ranker
                .rank(self.db, &scoring.query, mixed, &scoring.passages)
        } else {
            mixed
        };
        let preview = if trial.is_empty() {
            actual.context.clone()
        } else {
            // Retain withheld records in the human-facing inspection results,
            // but do not let the trial's active fallback reintroduce them.
            let deliverable: Vec<_> = results
                .iter()
                .filter(|record| !withheld.contains(&record.id))
                .cloned()
                .collect();
            let mut preview = Context::trial(
                &deliverable,
                &mixed,
                trial,
                q.budget,
                q.limit,
                &scoring.passages,
                q,
            );
            preview.withheld = withheld.clone();
            preview
        };
        results.extend(mixed.into_iter().filter(|m| m.state != State::Active));
        // Keep eligible records even when only pending records are indexed.
        let mut similarity = HashMap::new();
        let mut relevance = HashMap::new();
        for m in &results {
            if let Some(s) = scoring.scores.get(&m.id) {
                similarity.insert(m.id, *s);
            }
            if let Some(s) = scoring.relevance(m.id) {
                relevance.insert(m.id, s);
            }
        }
        Ok(Inspection {
            actual,
            preview,
            results,
            similarity,
            relevance,
        })
    }

    fn active_with_filter(
        &self,
        q: &ContextRequest,
        now: i64,
        scoring: &mut Scoring,
        filter: impl FnOnce(&[i64]) -> Result<(Vec<i64>, usize)>,
    ) -> Result<(RecallTrace, Vec<Memory>)> {
        let scores = scoring.active.as_ref().unwrap_or(&scoring.scores);
        let ranked = retrieval::blend(self.db, self.project, q, now, false, scores)?;
        #[cfg(feature = "local-model")]
        let has_scores = !scores.is_empty();
        let (signals, hits): (Vec<_>, Vec<_>) = ranked
            .into_iter()
            .map(|r| {
                (
                    (r.memory.id, r.memory.context_line().len(), r.signals),
                    r.memory,
                )
            })
            .unzip();
        scoring.prepare_passages(&hits, q);
        #[cfg(feature = "local-model")]
        let (mode, eligible) = if scoring.active_offline {
            (RetrievalMode::EmbeddingOffline, hits)
        } else if !has_scores {
            (RetrievalMode::Lexical, hits)
        } else {
            let hits = scoring
                .ranker
                .rank(self.db, &scoring.query, hits, &scoring.passages);
            let mode = if scoring.ranker.offline() {
                RetrievalMode::RerankOffline
            } else {
                RetrievalMode::Hybrid
            };
            (mode, hits)
        };
        #[cfg(not(feature = "local-model"))]
        let (mode, eligible) = (RetrievalMode::Lexical, hits);
        let candidate_ids: Vec<i64> = signals.iter().map(|(id, _, _)| *id).collect();
        let (exclude, reserved) = filter(&candidate_ids)?;
        let deliverable: Vec<_> = eligible
            .iter()
            .filter(|memory| !exclude.contains(&memory.id))
            .cloned()
            .collect();
        let mut context = Context::bounded(
            &deliverable,
            q.budget.saturating_sub(reserved),
            q.limit,
            &scoring.passages,
            q,
        );
        context.withheld = exclude.clone();
        let candidates = signals
            .into_iter()
            .map(|(id, bytes, signals)| {
                let relevance = scoring.relevance(id);
                let outcome = if exclude.contains(&id) {
                    Outcome::Withheld
                } else if context.selected.contains(&id) {
                    Outcome::Selected
                } else if context.over_budget.contains(&id) {
                    Outcome::OverBudget
                } else {
                    Outcome::RankLimit
                };
                Candidate {
                    id,
                    bytes,
                    signals,
                    relevance,
                    outcome,
                }
            })
            .collect();
        Ok((
            RecallTrace {
                context,
                candidates,
                mode,
            },
            eligible,
        ))
    }
}

/// Query-local scores shared by the actual and trial passes. No cache can
/// outlive a review action or a change of project.
#[derive(Default)]
struct Scoring {
    scores: HashMap<i64, f32>,
    passages: passages::Selections,
    dense_passages: passages::Selections,
    active: Option<HashMap<i64, f32>>,
    #[cfg(feature = "local-model")]
    query: String,
    #[cfg(feature = "local-model")]
    active_offline: bool,
    #[cfg(feature = "local-model")]
    ranker: rerank::Rerank,
}
impl Scoring {
    fn prepare_passages(&mut self, hits: &[Memory], q: &ContextRequest) {
        for memory in hits {
            self.passages.entry(memory.id).or_insert_with(|| {
                passages::rank(
                    memory,
                    q,
                    self.dense_passages
                        .get(&memory.id)
                        .map(Vec::as_slice)
                        .unwrap_or_default(),
                )
            });
        }
    }
    fn relevance(&self, id: i64) -> Option<f32> {
        #[cfg(feature = "local-model")]
        {
            self.ranker.relevance.get(&id).copied()
        }
        #[cfg(not(feature = "local-model"))]
        {
            let _ = id;
            None
        }
    }
    fn load(engine: &ContextEngine<'_>, q: &ContextRequest, now: i64, lab: bool) -> Result<Self> {
        ensure!(
            q.files.len() + q.symbols.len() <= 64
                && q.files
                    .iter()
                    .chain(&q.symbols)
                    .all(|s| s.len() <= 1024 && !s.trim().is_empty()),
            "invalid task hints"
        );
        #[cfg(not(feature = "local-model"))]
        {
            let _ = (engine, now, lab);
            Ok(Self::default())
        }
        #[cfg(feature = "local-model")]
        {
            use memora_memory::embedding;
            let query = q.model_query();
            let matches = embedding::matches(engine.db, engine.project, &query, now, lab);
            let offline = matches.is_err();
            let matches = matches.unwrap_or_default();
            let mut state = Self {
                query,
                scores: matches.scores,
                dense_passages: matches
                    .passages
                    .into_iter()
                    .map(|(id, spans)| (id, spans.into_iter().map(|span| span.passage).collect()))
                    .collect(),
                active_offline: offline,
                ..Self::default()
            };
            if lab && (offline || !state.scores.is_empty()) {
                let scope = memora_memory::repository::recall_scope(engine.db, engine.project)?;
                let mut active = HashMap::new();
                match embedding::current_backend(engine.db) {
                    Ok(backend) => {
                        let mut stmt=engine.db.prepare(&format!("{scope} SELECT s.id FROM scoped s JOIN embedding e ON e.memory_id=s.id WHERE s.status='active' AND e.model=?3 AND e.backend=?4"))?;
                        state.active_offline = false;
                        for id in stmt.query_map(
                            rusqlite::params![engine.project, now, embedding::MODEL, backend],
                            |r| r.get::<_, i64>(0),
                        )? {
                            let id = id?;
                            state.active_offline = offline;
                            if let Some(&s) = state.scores.get(&id) {
                                active.insert(id, s);
                            }
                        }
                    }
                    Err(_) => {
                        // Keep existing rows visible, including ONNX-only memories,
                        // and report the embedding service as offline.
                        let mut stmt=engine.db.prepare(&format!("{scope} SELECT s.id FROM scoped s JOIN embedding e ON e.memory_id=s.id WHERE s.status='active' AND e.model=?3"))?;
                        for id in stmt.query_map(
                            rusqlite::params![engine.project, now, embedding::MODEL],
                            |r| r.get::<_, i64>(0),
                        )? {
                            active.insert(id?, 0.);
                        }
                        state.active_offline = true;
                    }
                }
                state.active = Some(active);
            }
            Ok(state)
        }
    }
}

#[cfg(feature = "code")]
pub mod code;
