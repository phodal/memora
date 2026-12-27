//! L2 application runtime: project-bound service facade plus optional workbench orchestration.
//!
//! Host adapters (CLI, MCP, Web HTTP, Desktop) open a [`MemoraService`] and call
//! through it. Enable the `workbench` feature for sync, indexing, model workers,
//! ACP chat, connect, [`Workbench`] command dispatch, and [`WorkbenchHandle`].
//! Enable the `acp` feature to serve project-scoped ACP sessions over stdio.

#[cfg(feature = "acp")]
mod acp;
#[cfg(feature = "workbench")]
mod agents;
#[cfg(feature = "workbench")]
mod chat;
#[cfg(feature = "workbench")]
pub mod chat_dock;
#[cfg(feature = "workbench")]
mod connect;
#[cfg(feature = "workbench")]
mod context;
#[cfg(feature = "code")]
mod discovery;
#[cfg(feature = "workbench")]
mod host;
#[cfg(feature = "workbench")]
mod indexing;
#[cfg(feature = "workbench")]
mod library;
#[cfg(feature = "workbench")]
mod local_host;
#[cfg(feature = "workbench")]
pub mod models;
#[cfg(feature = "workbench")]
pub mod native;
#[cfg(feature = "workbench")]
mod sync;
#[cfg(feature = "workbench")]
mod workbench;

#[cfg(feature = "acp")]
pub use acp::{AcpHost, serve as serve_acp};
#[cfg(feature = "workbench")]
pub use host::WorkbenchHandle;
#[cfg(feature = "cli-translation")]
pub use indexing::translate::CliTranslation;
#[cfg(feature = "acp")]
pub use memora_harness::StdioClient;
#[cfg(feature = "workbench")]
pub use workbench::{Command, Workbench};

#[cfg(all(test, feature = "workbench"))]
mod navigation_tests;

mod applicability;
mod checkpoint_ops;
mod context_pack;
mod continue_ops;
mod dependencies;
mod distill;
mod drift;
mod graph;
mod graph_cross;
mod handoff_ops;
mod history;
mod hook;
mod shared;
pub use shared::Channel;
mod lifecycle;
mod reconcile;
pub use reconcile::Comparison;
mod retrieval;
#[cfg(feature = "code")]
mod task;
#[cfg(feature = "code")]
mod task_evidence;
mod verify;
mod work_ops;
#[cfg(feature = "code")]
pub use memora_context::task::TaskContextRequest;
#[cfg(feature = "code")]
pub use task::{TaskContext, TaskDelivery, TaskRequest};
#[cfg(feature = "code")]
pub use task_evidence::{ContextEnvelope, ContextInput, EvidenceSource, TaskEvidenceOptions};

use anyhow::Result;
use memora_context::{
    Context, ContextEngine, ContextPack, ContextRequest, PackFormat, PackRequest,
};
use memora_knowledge::{BuildReport, KnowledgeStore, QueryMode, ReviewAction};
use memora_memory::MemoryStore;
use std::ops::{Deref, DerefMut};
use std::path::Path;

pub use checkpoint_ops::{CheckpointCreate, CheckpointExport, CheckpointExportOutput};
pub use continue_ops::{ContinuePack, ContinueRequest, ContinueSource};
pub use dependencies::{DependencyRecommendation, DependencySuggestion};
pub use distill::{
    DistillCandidate, DistillEvidence, DistillReport, redact_pending as redact_pending_candidates,
};
pub use drift::{DriftHintView, KnowledgeDrift, RecallDrift};
#[cfg(feature = "code")]
pub use graph::evidence;
pub use graph::{
    AnchoredMemory, GraphEdge, GraphNode, GraphPath, SyncReport, TraverseReport, TraverseRequest,
};
pub use handoff_ops::{ResumeContextPack, ResumePack, TransferReport};
pub use history::{EnrichedHistory, LinkedCheckpoint, LinkedDecision, LinkedSession};
pub use hook::{HookOutput, read_stdin as read_hook_stdin};
pub use lifecycle::{LifecycleStatus, LifecycleSweepReport};
pub use verify::{IntegrityReport, MemoryVerdict, VerifyReport, VerifyState};

/// Unified host entry for a project-bound memory store and context engine.
///
/// CLI, MCP, Web, and Desktop open this type (or the compatible `Center` facade
/// re-exported by the root `memora` crate) instead of wiring `MemoryStore` themselves.
pub struct MemoraService {
    store: MemoryStore,
    shared_scores: shared::ScoreCache,
}

impl Deref for MemoraService {
    type Target = MemoryStore;
    fn deref(&self) -> &MemoryStore {
        &self.store
    }
}

impl DerefMut for MemoraService {
    fn deref_mut(&mut self) -> &mut MemoryStore {
        &mut self.store
    }
}

impl MemoraService {
    pub fn open(path: impl AsRef<Path>, project: impl AsRef<Path>) -> Result<Self> {
        let store = MemoryStore::open(path, project)?;
        memora_knowledge::ensure_schema(store.connection())?;
        memora_handoff::CheckpointStore::ensure_schema(store.connection())?;
        graph::ensure_schema(store.connection())?;
        Ok(Self {
            store,
            shared_scores: Default::default(),
        })
    }

    pub fn from_store(store: MemoryStore) -> Self {
        let _ = memora_knowledge::ensure_schema(store.connection());
        let _ = memora_handoff::CheckpointStore::ensure_schema(store.connection());
        let _ = graph::ensure_schema(store.connection());
        Self {
            store,
            shared_scores: Default::default(),
        }
    }

    pub fn store(&self) -> &MemoryStore {
        &self.store
    }

    pub fn store_mut(&mut self) -> &mut MemoryStore {
        &mut self.store
    }

    pub fn into_store(self) -> MemoryStore {
        self.store
    }

    pub fn engine(&self) -> ContextEngine<'_> {
        ContextEngine::for_store(&self.store)
    }

    pub fn inspect(
        &self,
        request: &ContextRequest,
        now: i64,
    ) -> Result<memora_context::RecallTrace> {
        lifecycle::refresh(&self.store, now)?;
        let mut evaluations = std::collections::HashMap::new();
        let mut trace = self.engine().inspect_with_filter(request, now, |ids| {
            evaluations = applicability::evaluate_all(self, ids, now)?;
            Ok(ids
                .iter()
                .copied()
                .filter(|id| evaluations[id].applicability.withheld_from_default_recall())
                .collect())
        })?;
        self.attach_applicability(&mut trace.context, now, &evaluations)?;
        Ok(trace)
    }

    pub fn explain(&self, id: i64, now: i64) -> Result<memora_memory::Explanation> {
        // Recompute this record's lifecycle without refreshing every active
        // memory. Context-pack explanations often request several anchors.
        lifecycle::refresh_one(&self.store, id, now)?;
        let mut explained = self.store.explain(id, now)?;
        explained.applicability = Some(applicability::evaluate(self, id, now)?);
        Ok(explained)
    }

    pub(crate) fn matches_delivery(&self, id: i64, content: &str, now: i64) -> Result<bool> {
        Ok(self.matches_active(id, content, now)?
            && !applicability::evaluate(self, id, now)?
                .applicability
                .withheld_from_default_recall())
    }

    pub(crate) fn record_delivery(
        &self,
        ids: impl IntoIterator<Item = i64>,
        surface: &str,
        head: Option<&str>,
        task: &str,
        now: i64,
    ) {
        for id in ids.into_iter().collect::<std::collections::BTreeSet<_>>() {
            let _ = self.record_vitality(id, surface, head, task, now);
        }
    }

    pub fn context(&self, request: &ContextRequest, now: i64) -> Result<Context> {
        let mut context = self.deliver(request, now)?;
        self.attach_recall_metadata(&mut context, request, "memory.recall", now)?;
        Ok(context)
    }

    /// Rank approved memories once, withhold stale code-bound records, and pack the rest.
    pub(crate) fn deliver(&self, request: &ContextRequest, now: i64) -> Result<Context> {
        let (mut context, records) = self.deliver_with_sources(request, now)?;
        self.attach_applicability(&mut context, now, &Default::default())?;
        self.validate_delivery(&context.selected, &records, now)?;
        Ok(context)
    }

    pub(crate) fn validate_delivery(
        &self,
        ids: &[i64],
        records: &[memora_memory::Memory],
        now: i64,
    ) -> Result<()> {
        for &id in ids {
            let Some(record) = records.iter().find(|m| m.id == id) else {
                anyhow::bail!("missing selected memory")
            };
            anyhow::ensure!(
                self.matches_delivery(id, &record.content, now)?,
                "memory changed during delivery"
            );
        }
        Ok(())
    }

    /// Single-pass delivery returning both the packed [`Context`] and the
    /// underlying approved [`memora_memory::Memory`] records, with stale
    /// code-bound memories withheld before budget packing.
    pub(crate) fn deliver_with_sources(
        &self,
        request: &ContextRequest,
        now: i64,
    ) -> Result<(Context, Vec<memora_memory::Memory>)> {
        lifecycle::refresh(&self.store, now)?;
        reconcile::guarded_recall(self.connection(), self.project(), request, now)
    }

    fn attach_applicability(
        &self,
        context: &mut Context,
        now: i64,
        cached: &std::collections::HashMap<i64, memora_memory::MemoryApplicability>,
    ) -> Result<()> {
        let mut ids = context.selected.clone();
        ids.extend(context.withheld.iter().copied());
        ids.extend(context.over_budget.iter().copied());
        ids.sort_unstable();
        ids.dedup();
        let mut rows = Vec::new();
        for id in ids {
            rows.push(match cached.get(&id) {
                Some(row) => row.clone(),
                None => applicability::evaluate(self, id, now)?,
            });
        }
        context.applicability = rows;
        Ok(())
    }

    pub fn recall(&self, request: &ContextRequest, now: i64) -> Result<Context> {
        self.context(request, now)
    }

    fn attach_recall_metadata(
        &self,
        context: &mut Context,
        request: &ContextRequest,
        surface: &str,
        now: i64,
    ) -> Result<()> {
        let mut drift_ids = context.selected.clone();
        drift_ids.extend(context.withheld.iter().copied());
        let drift = drift::memory_hints(self, &drift_ids)?;
        context.drift = drift
            .into_iter()
            .map(|item| serde_json::to_value(item).unwrap_or(serde_json::Value::Null))
            .collect();
        let mut demotion_ids = context.selected.clone();
        demotion_ids.extend(context.withheld.iter().copied());
        context.demotions = self.recall_demotions(&demotion_ids, now)?;
        if context.selected.is_empty() {
            return Ok(());
        }
        let head = hook::head_commit(self.project());
        self.record_delivery(
            context.selected.iter().copied(),
            surface,
            head.as_deref(),
            &request.task,
            now,
        );
        Ok(())
    }

    fn recall_demotions(
        &self,
        selected: &[i64],
        now: i64,
    ) -> Result<Vec<memora_context::RecallDemotion>> {
        let mut demotions = Vec::new();
        for id in selected {
            let explanation = self.store.explain(*id, now)?;
            // Owner lifecycle metadata may refer to private peers.
            if self.store.owned_memory(*id, now).is_err() {
                continue;
            }
            let memory = explanation.memory;
            let confirmed_at = memory.valid_from.unwrap_or(memory.observed_at);
            let (demotion, health, _, _, reasons) = memora_memory::lifecycle::ranking_signals(
                self.store.connection(),
                *id,
                confirmed_at,
                now,
            )?;
            if demotion > 0 {
                demotions.push(memora_context::RecallDemotion {
                    id: *id,
                    demotion,
                    health,
                    reasons,
                });
            }
        }
        Ok(demotions)
    }

    pub fn knowledge(&self) -> Result<KnowledgeStore<'_>> {
        KnowledgeStore::new(self.store.connection(), self.store.project())
    }

    #[cfg(feature = "code")]
    fn refresh_knowledge_index(&self) -> Result<()> {
        if let Some(tree) = memora_context::code::TrackedTree::discover(self.store.project())? {
            self.engine()
                .code_index()
                .refresh_tree(&tree, |_, _| Ok(()))?;
        }
        Ok(())
    }

    pub fn knowledge_build(&self, now: i64) -> Result<BuildReport> {
        #[cfg(feature = "code")]
        self.refresh_knowledge_index()?;
        let report = memora_knowledge::build(&self.knowledge()?, now)?;
        self.graph_sync(now)?;
        Ok(report)
    }

    pub fn distill_patterns(&mut self, now: i64) -> Result<DistillReport> {
        let root = Path::new(self.store.project()).to_path_buf();
        distill::run(&mut self.store, &root, now)
    }

    pub fn distill_batch(
        &mut self,
        now: i64,
        window: std::ops::Range<usize>,
    ) -> Result<(DistillReport, usize)> {
        distill::run_batch(&mut self.store, now, window)
    }
    pub fn review_batch(
        &self,
        now: i64,
        after: i64,
        limit: u32,
    ) -> Result<(LifecycleSweepReport, i64, usize)> {
        lifecycle::sweep_batch(&self.store, now, after, limit)
    }
    pub fn distill_candidates(&self, id: Option<i64>, now: i64) -> Result<Vec<DistillCandidate>> {
        distill::list(&self.store, id, now)
    }

    pub fn lifecycle_status(&self, id: Option<i64>, now: i64) -> Result<LifecycleStatus> {
        lifecycle::status(&self.store, id, now)
    }

    pub fn lifecycle_sweep(&self, actor: &str, now: i64) -> Result<LifecycleSweepReport> {
        lifecycle::sweep(&self.store, actor, now)
    }

    pub fn lifecycle_reviews(
        &self,
        pending_only: bool,
    ) -> Result<Vec<memora_memory::LifecycleReview>> {
        self.store.lifecycle_reviews(pending_only)
    }

    pub fn graph_sync(&self, now: i64) -> Result<SyncReport> {
        graph::backfill(
            self.store.connection(),
            self.store.project(),
            Path::new(self.store.project()),
            now,
        )
    }

    #[cfg(feature = "code")]
    pub fn sync_graph_after_code_index(&self, now: i64) -> Result<()> {
        graph::sync_after_code_index(
            self.store.connection(),
            self.store.project(),
            Path::new(self.store.project()),
            now,
        )
    }

    pub fn graph_traverse(&self, request: &TraverseRequest, now: i64) -> Result<TraverseReport> {
        graph::traverse(
            self.store.connection(),
            self.store.project(),
            Path::new(self.store.project()),
            request,
            now,
        )
    }

    pub fn anchored(
        &self,
        path: Option<&str>,
        stable_id: Option<&str>,
        symbol: Option<&str>,
        active_only: bool,
        now: i64,
    ) -> Result<Vec<AnchoredMemory>> {
        graph::ensure_synced(
            self.store.connection(),
            self.store.project(),
            Path::new(self.store.project()),
            now,
        )?;
        graph::anchored(
            self.store.connection(),
            self.store.project(),
            path,
            stable_id,
            symbol,
            active_only,
            now,
        )
    }

    /// Compatibility wrapper for callers that only want currently applicable
    /// memory anchors. The explicit `active_only` argument on [`Self::anchored`]
    /// remains the canonical API.
    pub fn current_anchored(
        &self,
        path: Option<&str>,
        stable_id: Option<&str>,
        symbol: Option<&str>,
        now: i64,
    ) -> Result<Vec<AnchoredMemory>> {
        let anchors = self.anchored(path, stable_id, symbol, true, now)?;
        let mut current = Vec::with_capacity(anchors.len());
        let mut applicability_by_memory = std::collections::HashMap::new();
        for anchor in anchors {
            let applicability = match applicability_by_memory.get(&anchor.memory_id) {
                Some(cached) => *cached,
                None => {
                    let evaluated =
                        applicability::evaluate(self, anchor.memory_id, now)?.applicability;
                    applicability_by_memory.insert(anchor.memory_id, evaluated);
                    evaluated
                }
            };
            if applicability != memora_memory::Applicability::Stale {
                current.push(anchor);
            }
        }
        Ok(current)
    }

    pub fn knowledge_query(
        &self,
        query: &str,
        include_candidates: bool,
        limit: usize,
        now: i64,
    ) -> Result<Vec<memora_knowledge::Node>> {
        self.knowledge()?
            .search(query, include_candidates, limit, now)
    }

    pub fn knowledge_inspect(&self, id: &str, now: i64) -> Result<memora_knowledge::Inspection> {
        self.knowledge()?.inspect(id, now)
    }

    pub fn knowledge_review(
        &self,
        id: &str,
        action: ReviewAction,
        actor: &str,
        now: i64,
    ) -> Result<memora_knowledge::ReviewState> {
        self.knowledge()?.review(id, action, actor, now)
    }

    pub fn context_pack(&self, request: &PackRequest, now: i64) -> Result<ContextPack> {
        self.context_pack_with_format(request, now, PackFormat::Full)
    }

    pub fn context_pack_with_format(
        &self,
        request: &PackRequest,
        now: i64,
        format: PackFormat,
    ) -> Result<ContextPack> {
        lifecycle::refresh(&self.store, now)?;
        let mut conflicts = vec![];
        let mut pack =
            self.engine()
                .context_pack_with_filter_and_format(request, now, format, |ids| {
                    reconcile::guard(self.connection(), self.project(), ids, now, &mut conflicts)
                })?;
        pack.note_memory_conflicts(conflicts);
        self.attach_pack_drift(&mut pack, now)?;
        if matches!(format, PackFormat::Full) {
            pack.rebudget_after_injection()?;
        } else {
            rebudget_pack(&mut pack, format)?;
        }
        let head = hook::head_commit(self.project());
        for item in &pack.memory_context {
            let m = self.store.explain(item.id, now)?.memory;
            let text = if item.passages.is_empty() {
                Some(m.content.clone())
            } else {
                memora_memory::passage::render(&m.content, &item.passages)
            };
            anyhow::ensure!(
                text.as_ref() == Some(&item.content)
                    && self.matches_delivery(item.id, &m.content, now)?,
                "approved memory changed during pack assembly"
            );
        }
        self.record_delivery(
            pack.memory_context.iter().map(|m| m.id),
            "knowledge.recall",
            head.as_deref(),
            &request.query,
            now,
        );
        Ok(pack)
    }

    fn attach_pack_drift(&self, pack: &mut ContextPack, now: i64) -> Result<()> {
        for memory in &mut pack.memory_context {
            memory.applicability = applicability::evaluate(self, memory.id, now)?;
            let hints = drift::memory_hints(self, &[memory.id])?;
            if let Some(item) = hints.into_iter().next() {
                memory.drift = item
                    .hints
                    .into_iter()
                    .map(|hint| serde_json::to_value(hint).unwrap_or(serde_json::Value::Null))
                    .collect();
            }
        }
        let selected: std::collections::BTreeSet<_> = pack
            .findings
            .iter()
            .chain(pack.domain_context.iter())
            .map(|finding| finding.id.clone())
            .collect();
        let knowledge = drift::knowledge_hints(self, &selected, now)?;
        // A stale observed finding cannot simultaneously verify the current source.
        for hint in &knowledge {
            if !pack.grounding.verified_current.contains(&hint.id) {
                continue;
            }
            pack.grounding.verified_current.retain(|id| *id != hint.id);
            pack.grounding.missing.push(hint.id.clone());
            for finding in pack
                .findings
                .iter_mut()
                .chain(&mut pack.domain_context)
                .filter(|f| f.id == hint.id)
            {
                finding.grounding = memora_knowledge::Grounding::Missing;
                for evidence in &mut pack.evidence {
                    if finding.source_refs.contains(&evidence.source) {
                        evidence.grounding = memora_knowledge::Grounding::Missing;
                    }
                }
            }
        }
        pack.drift = knowledge
            .into_iter()
            .map(|item| serde_json::to_value(item).unwrap_or(serde_json::Value::Null))
            .collect();
        Ok(())
    }

    pub fn verify_redacted(&self, actor: &str, now: i64) -> Result<VerifyReport> {
        let mut report = verify::verify(self, actor, now)?;
        for memory in &mut report.memories {
            memory.reasons = memory
                .reasons
                .iter()
                .map(|reason| redact_reason(reason))
                .collect();
            if let Some(applicability) = &mut memory.applicability {
                applicability.reason = redact_reason(&applicability.reason);
                applicability.unchecked = applicability
                    .unchecked
                    .iter()
                    .map(|reason| redact_reason(reason))
                    .collect();
                applicability.stale = applicability
                    .stale
                    .iter()
                    .map(|reason| redact_reason(reason))
                    .collect();
                for locus in &mut applicability.checked {
                    if locus.path.contains('/') || locus.path.contains('\\') {
                        locus.path = "redacted".into();
                    }
                }
            }
        }
        Ok(report)
    }

    pub fn bind_locus(&self, memory_id: i64, locus: &memora_memory::CodeLocus) -> Result<()> {
        let mut filled = locus.clone();
        drift::populate_locus(self, &mut filled)?;
        self.store.bind_locus(memory_id, &filled)?;
        let now = memora_storage::unix_now();
        let _ = self.graph_sync(now);
        let _ = lifecycle::refresh(&self.store, now);
        Ok(())
    }

    pub fn recommend_memory_dependencies(
        &self,
        memory_id: i64,
        limit: usize,
    ) -> Result<DependencyRecommendation> {
        dependencies::recommend_for_memory(self, memory_id, limit)
    }

    pub fn recommend_locus_dependencies(
        &self,
        path: &str,
        stable_id: Option<&str>,
        symbol_name: Option<&str>,
        limit: usize,
    ) -> Result<DependencyRecommendation> {
        dependencies::recommend_for_locus(self, path, stable_id, symbol_name, limit)
    }

    pub fn verify(&self, actor: &str, now: i64) -> Result<VerifyReport> {
        verify::verify(self, actor, now)
    }

    pub fn hook_context(&self, stdin: &str, failure: bool, shared: bool, now: i64) -> HookOutput {
        hook::run(self, stdin, now, failure, shared)
    }

    pub fn hook_pre_edit(&self, stdin: &str, now: i64) -> HookOutput {
        self.hook_context(stdin, false, false, now)
    }

    pub fn hook_post_failure(&self, stdin: &str, now: i64) -> HookOutput {
        self.hook_context(stdin, true, false, now)
    }

    pub fn code_history(&self, symbol: &str, now: i64) -> Result<EnrichedHistory> {
        history::symbol_history(self, symbol, now)
    }

    pub fn knowledge_expand(
        &self,
        id: &str,
        mode: QueryMode,
        include_candidates: bool,
        now: i64,
    ) -> Result<memora_knowledge::Expansion> {
        memora_knowledge::expand(
            &self.knowledge()?,
            &[id.to_string()],
            memora_knowledge::templates(mode),
            memora_knowledge::Direction::Both,
            2,
            include_candidates,
            now,
        )
    }

    #[cfg(feature = "code")]
    pub fn code_def(
        &self,
        name: &str,
        file: Option<&str>,
    ) -> Result<memora_context::code::DefResult> {
        self.engine().code_index().def(name, file)
    }
    #[cfg(feature = "code")]
    pub fn code_def_head(
        &self,
        revision: &str,
        name: &str,
        file: Option<&str>,
    ) -> Result<memora_context::code::DefResult> {
        self.engine()
            .code_index()
            .def_revision(revision, name, file)
    }
    #[cfg(feature = "code")]
    pub fn code_explain(
        &self,
        name: &str,
        file: Option<&str>,
    ) -> Result<memora_context::code::ExplainResult> {
        self.engine().code_index().explain(name, file)
    }
    #[cfg(feature = "code")]
    pub fn code_explain_head(
        &self,
        revision: &str,
        name: &str,
        file: Option<&str>,
    ) -> Result<memora_context::code::ExplainResult> {
        self.engine()
            .code_index()
            .explain_revision(revision, name, file)
    }
    #[cfg(feature = "code")]
    pub fn code_neighbors(
        &self,
        name: &str,
        file: Option<&str>,
        relation: &str,
        direction: &str,
        depth: usize,
    ) -> Result<memora_context::code::NeighborResult> {
        self.engine()
            .code_index()
            .graph_neighbors(name, file, relation, direction, depth)
    }
    #[cfg(feature = "code")]
    pub fn code_neighbors_head(
        &self,
        revision: &str,
        name: &str,
        file: Option<&str>,
        relation: &str,
        direction: &str,
        depth: usize,
    ) -> Result<memora_context::code::NeighborResult> {
        self.engine()
            .code_index()
            .graph_neighbors_revision(revision, name, file, relation, direction, depth)
    }
    #[cfg(feature = "code")]
    pub fn code_impact(
        &self,
        name: &str,
        file: Option<&str>,
        depth: usize,
    ) -> Result<memora_context::code::ImpactReport> {
        self.engine().code_index().impact(name, file, depth)
    }
    #[cfg(feature = "code")]
    pub fn code_impact_head(
        &self,
        revision: &str,
        name: &str,
        file: Option<&str>,
        depth: usize,
    ) -> Result<memora_context::code::ImpactReport> {
        self.engine()
            .code_index()
            .impact_revision(revision, name, file, depth)
    }
    #[cfg(feature = "code")]
    pub fn code_commit(
        &self,
        rev: &str,
    ) -> Result<(
        memora_context::code::CommitInfo,
        memora_context::code::ChangeSet,
    )> {
        self.engine().code_index().commit_change(rev)
    }
    #[cfg(feature = "code")]
    pub fn code_diff(&self, base: &str, head: &str) -> Result<memora_context::code::ChangeSet> {
        self.engine().code_index().diff_change(base, head)
    }
    #[cfg(feature = "code")]
    pub fn code_snapshot(&self) -> Result<String> {
        self.engine().code_index().snapshot_ndjson()
    }
    #[cfg(feature = "code")]
    pub fn code_snapshot_profile(
        &self,
        profile: memora_context::code::IndexProfile,
    ) -> Result<String> {
        self.engine().code_index().snapshot_ndjson_profile(profile)
    }
    #[cfg(feature = "code")]
    pub fn code_snapshot_head(&self, revision: &str) -> Result<String> {
        self.engine()
            .code_index()
            .snapshot_revision_ndjson(revision)
    }
    #[cfg(feature = "code")]
    pub fn code_revision_graph(
        &self,
        revision: &str,
    ) -> Result<memora_context::code::RevisionGraph> {
        self.engine().code_index().load_revision(revision)
    }
    #[cfg(feature = "code")]
    pub fn code_snapshot_head_profile(
        &self,
        revision: &str,
        profile: memora_context::code::IndexProfile,
    ) -> Result<String> {
        self.engine()
            .code_index()
            .snapshot_revision_ndjson_profile(revision, profile)
    }
    #[cfg(feature = "code")]
    pub fn code_symbols(&self, file: Option<&str>) -> Result<String> {
        self.engine().code_index().symbols_ndjson(file)
    }
    #[cfg(feature = "code")]
    pub fn code_symbols_profile(
        &self,
        file: Option<&str>,
        profile: memora_context::code::IndexProfile,
    ) -> Result<String> {
        self.engine()
            .code_index()
            .symbols_ndjson_profile(file, profile)
    }
    #[cfg(feature = "code")]
    pub fn code_symbols_head(&self, revision: &str, file: Option<&str>) -> Result<String> {
        self.engine()
            .code_index()
            .symbols_revision_ndjson(revision, file)
    }
    #[cfg(feature = "code")]
    pub fn code_symbols_head_profile(
        &self,
        revision: &str,
        file: Option<&str>,
        profile: memora_context::code::IndexProfile,
    ) -> Result<String> {
        self.engine()
            .code_index()
            .symbols_revision_ndjson_profile(revision, file, profile)
    }
    #[cfg(feature = "code")]
    pub fn code_edges(
        &self,
        from: Option<&str>,
        to: Option<&str>,
        relation: Option<&str>,
    ) -> Result<String> {
        self.engine().code_index().edges_ndjson(from, to, relation)
    }
    #[cfg(feature = "code")]
    pub fn code_edges_profile(
        &self,
        from: Option<&str>,
        to: Option<&str>,
        relation: Option<&str>,
        profile: memora_context::code::IndexProfile,
    ) -> Result<String> {
        self.engine()
            .code_index()
            .edges_ndjson_profile(from, to, relation, profile)
    }
    #[cfg(feature = "code")]
    pub fn code_edges_head(
        &self,
        revision: &str,
        from: Option<&str>,
        to: Option<&str>,
        relation: Option<&str>,
    ) -> Result<String> {
        self.engine()
            .code_index()
            .edges_revision_ndjson(revision, from, to, relation)
    }
    #[cfg(feature = "code")]
    pub fn code_edges_head_profile(
        &self,
        revision: &str,
        from: Option<&str>,
        to: Option<&str>,
        relation: Option<&str>,
        profile: memora_context::code::IndexProfile,
    ) -> Result<String> {
        self.engine()
            .code_index()
            .edges_revision_ndjson_profile(revision, from, to, relation, profile)
    }
    #[cfg(feature = "code")]
    pub fn code_health(&self) -> Result<memora_context::code::HealthReport> {
        self.engine().code_index().health()
    }
    #[cfg(feature = "code")]
    pub fn code_capabilities(&self) -> memora_context::code::Capabilities {
        memora_code::CodeIndex::capabilities()
    }
}

fn rebudget_pack(pack: &mut ContextPack, format: PackFormat) -> Result<()> {
    let budget = pack.budget.limit_bytes;
    let mut size = pack.measure_wire_bytes(format)?;
    if size <= budget {
        return Ok(());
    }
    pack.budget.truncated = true;
    pack.coverage.budget_truncated = true;
    while size > budget && !pack.drift.is_empty() {
        pack.drift.pop();
        size = pack.measure_wire_bytes(format)?;
    }
    for index in 0..pack.memory_context.len() {
        while size > budget && !pack.memory_context[index].drift.is_empty() {
            pack.memory_context[index].drift.pop();
            size = pack.measure_wire_bytes(format)?;
        }
    }
    anyhow::ensure!(
        pack.budget.used_bytes <= budget,
        "context pack exceeds byte budget"
    );
    Ok(())
}

fn redact_reason(reason: &str) -> String {
    if reason.contains('/') || reason.contains('\\') || reason.contains("source ") {
        "source_check_failed".into()
    } else {
        reason.to_owned()
    }
}

/// Re-export the L0 crates so hosts can depend on runtime alone later.
pub use memora_handoff as handoff;
pub use memora_model as model;
pub use memora_session as session;
pub use memora_storage as storage;

#[cfg(test)]
mod tests {
    use super::*;
    use memora_memory::{Kind, Proposal};

    #[test]
    fn service_opens_a_project_and_recalls_approved_memory() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut service = MemoraService::open(":memory:", dir.path())?;
        let id = service.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: "Keep the runtime boundary thin".into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            1,
        )?;
        service.review(id, memora_memory::Review::Approve, "local", 2)?;
        let context = service.recall(&ContextRequest::new("runtime boundary", 4096), 3)?;
        assert!(context.text.contains("runtime boundary") || context.selected.contains(&id));
        assert_eq!(
            service.project(),
            dir.path().canonicalize()?.to_str().unwrap()
        );
        let _ = storage::unix_now();
        let _ = model::client(1);
        Ok(())
    }
}
