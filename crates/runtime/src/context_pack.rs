use crate::MemoraService;
use crate::retrieval::providers::{
    DomainEvidenceProvider, DomainEvidenceQuery, EvidenceProvider, SessionEvidenceProvider,
    SessionEvidenceQuery, content_digest,
};
use anyhow::Result;
use memora_context::ContextRequest;
use memora_handoff::{
    CaptureSource, ContextPackContent, ContextRequestInput, DecisionInput, EvidenceFreshness,
    EvidenceRef, FreshnessStatus, PackCoverage, PackRevision, PrepareRequest, ProgressInput,
    SOURCE_OBSERVATIONS, SOURCE_READ_UNAVAILABLE, SourceObservation, WorkspaceInput, detect_branch,
    detect_head, empty_content, freshness_from_sources, inspect_workspace,
};
use memora_memory::{Kind, State};
use rusqlite::OptionalExtension;
use serde_json::json;
use std::path::Path;

pub struct PackBuild {
    pub content: ContextPackContent,
    pub warnings: Vec<String>,
}

impl MemoraService {
    pub fn build_handoff_pack(
        &self,
        request: &PrepareRequest,
        code_enabled: bool,
        now: i64,
    ) -> Result<PackBuild> {
        let mut warnings = Vec::new();
        let mut content = empty_content("pending", "pending", now);
        let budget = request.context_request.budget_bytes;
        content.budget.limit_bytes = budget;
        content.task = json!({
            "title": request.work_item.title,
            "goal": request.work_item.goal,
            "acceptance_criteria": request.work_item.acceptance_criteria,
            "acceptance_verified": false,
        });
        content.progress = progress_value(&request.progress);
        content.decisions = request.decisions.iter().map(decision_value).collect();
        content.retrieval = serde_json::to_value(&request.context_request)?;
        if !request.historical_validation.is_empty() {
            content.verification = request
                .historical_validation
                .iter()
                .map(memora_handoff::HistoricalValidation::pack_value)
                .collect();
        }

        let query = request
            .context_request
            .query
            .clone()
            .or_else(|| request.work_item.goal.clone())
            .unwrap_or_else(|| "handoff context".into());
        let mut requested = vec![
            "task".to_string(),
            "progress".to_string(),
            "decisions".to_string(),
        ];
        let mut covered = vec!["task".to_string(), "progress".to_string()];
        if !request.decisions.is_empty() {
            covered.push("decisions".into());
        }
        if !request.historical_validation.is_empty() {
            requested.push("verification".into());
            covered.push("verification".into());
        }
        if !request.source_reads.is_empty() {
            anyhow::ensure!(
                code_enabled,
                "code access required for historical source reads"
            );
            requested.push(SOURCE_OBSERVATIONS.into());
            content.source_observations = self.capture_historical_source(request)?;
            if content.source_observations.len() == request.source_reads.len() {
                covered.push(SOURCE_OBSERVATIONS.into());
            } else {
                warnings.push(SOURCE_READ_UNAVAILABLE.into());
            }
        }

        let memory_ok = if request.context_request.include_memory {
            requested.push("memory_context".into());
            match self.recall_memory(&query, &request.context_request, now) {
                Ok((items, evidence, watermark)) => {
                    content.memory_context = items;
                    content.evidence.extend(evidence);
                    let _ = watermark;
                    content.revision.memory_watermark = Some(self.current_memory_watermark(now)?);
                    if !content.memory_context.is_empty() {
                        covered.push("memory_context".into());
                    }
                    true
                }
                Err(error) => {
                    warnings.push(format!("memory_provider_unavailable: {error}"));
                    false
                }
            }
        } else {
            true
        };

        let code_requested = request.context_request.include_code;
        let mut code_ok = !code_requested;
        if code_requested {
            requested.push("code_context".into());
            if !code_enabled {
                warnings.push("code_provider_unavailable".into());
            } else {
                match self.recall_code(&query, &request.context_request, now) {
                    Ok((items, evidence, revision)) => {
                        content.code_context = items;
                        content.evidence.extend(evidence);
                        content.revision.code_index_revision = revision;
                        code_ok = true;
                        if !content.code_context.is_empty() {
                            covered.push("code_context".into());
                        }
                    }
                    Err(error) => warnings.push(format!("code_provider_unavailable: {error}")),
                }
            }
        }

        let domain_requested = request.context_request.include_domain;
        let mut domain_ok = !domain_requested;
        if domain_requested {
            requested.push("domain_context".into());
            match self.recall_domain(&query, &request.context_request, now) {
                Ok((items, evidence, revision)) => {
                    content.domain_context = items;
                    content.evidence.extend(evidence);
                    content.revision.knowledge_revision = revision;
                    domain_ok = true;
                    if content.domain_context.is_empty() {
                        warnings.push(
                            if content.revision.knowledge_revision.is_none() {
                                "domain_not_built"
                            } else {
                                "domain_no_match"
                            }
                            .into(),
                        );
                        domain_ok = false;
                    } else {
                        covered.push("domain_context".into());
                    }
                }
                Err(_) => warnings.push("domain_provider_unavailable".into()),
            }
        }

        if request.context_request.include_sessions {
            requested.push("session_evidence".into());
            match self.recall_sessions(&query, request, now) {
                Ok((items, evidence)) => {
                    if items.is_empty() {
                        warnings.push("session_evidence_unavailable".into());
                    } else {
                        content.evidence.extend(evidence);
                        covered.push("session_evidence".into());
                        content.progress["session_evidence"] = json!(items);
                    }
                }
                Err(error) => warnings.push(format!("session_evidence_unavailable: {error}")),
            }
        }

        let workspace = request.workspace.clone().unwrap_or_default();
        let (workspace_value, aligned, capture) = self.workspace_snapshot(&workspace, request)?;
        content.workspace = workspace_value;
        content.revision.base_commit = workspace.base_commit.clone();
        content.revision.capture_source = capture.as_str().into();
        if let Some(head) = detect_head(Path::new(self.store.project())).ok().flatten() {
            content.revision.workspace_digest = Some(format!("blake3:{}", blake3_hex(&head)));
            if workspace.base_commit.is_none() {
                content.revision.base_commit = Some(head);
            }
        }

        for path in workspace
            .changed_paths
            .iter()
            .chain(request.context_request.files.iter())
        {
            content.evidence.push(EvidenceRef {
                kind: "document".into(),
                locator: json!({"path": path}),
                source_digest: file_digest(self.store.project(), path),
                provenance: "declared".into(),
                freshness: parse_evidence_freshness(&self.file_freshness_now(path)),
                relation: Some("explains".into()),
            });
        }

        let missing: Vec<String> = requested
            .iter()
            .filter(|item| !covered.contains(item))
            .cloned()
            .collect();
        content.coverage = PackCoverage {
            requested,
            covered,
            missing,
            omitted_by_budget: Vec::new(),
            pending_unreviewed_count: self.pending_unreviewed_count()?,
        };
        content.warnings = warnings.clone();
        content.revision = PackRevision {
            capture_source: content.revision.capture_source.clone(),
            ..content.revision.clone()
        };
        let freshness = freshness_from_sources(
            aligned,
            memory_ok,
            code_requested,
            code_ok,
            domain_requested,
            domain_ok,
        );
        if freshness != memora_handoff::PackFreshness::Current {
            content
                .warnings
                .push(format!("freshness:{}", freshness.as_str()));
        }
        Ok(PackBuild { content, warnings })
    }

    fn capture_historical_source(
        &self,
        request: &PrepareRequest,
    ) -> Result<Vec<SourceObservation>> {
        #[cfg(feature = "code")]
        {
            let Ok(allowed) = memora_code::historical_source_read_guard(self.project()) else {
                return Ok(Vec::new());
            };
            memora_handoff::capture_source_reads(
                Path::new(self.project()),
                &request.source_reads,
                allowed,
            )
        }
        #[cfg(not(feature = "code"))]
        {
            let _ = request;
            anyhow::bail!("code access required for historical source reads")
        }
    }

    fn recall_memory(
        &self,
        query: &str,
        request: &ContextRequestInput,
        now: i64,
    ) -> Result<(Vec<serde_json::Value>, Vec<EvidenceRef>, String)> {
        let mut recall = ContextRequest::new(query, request.budget_bytes.min(4_096));
        recall.files = request.files.clone();
        recall.symbols = request.symbols.clone();
        let context = self.deliver(&recall, now)?;
        let mut items = Vec::new();
        let mut evidence = Vec::new();
        let mut watermark = blake3::Hasher::new();
        for &id in &context.selected {
            let explained = self.explain(id, now)?;
            if !self.matches_delivery(id, &explained.memory.content, now)? {
                continue;
            }
            let Some(content) = context.memory_content(id, &explained.memory.content) else {
                continue;
            };
            watermark.update(&id.to_le_bytes());
            watermark.update(explained.memory.content.as_bytes());
            let digest = format!(
                "blake3:{}",
                blake3::hash(explained.memory.content.as_bytes()).to_hex()
            );
            let provenance: Vec<_> = explained
                .evidence
                .iter()
                .filter(|item| item.live)
                .map(|item| {
                    json!({
                        "agent": item.agent,
                        "path": item.path,
                        "position": item.position,
                        "role": item.role,
                    })
                })
                .collect();
            let mut item = json!({
                "memory_id": id,
                "kind": explained.memory.kind,
                "summary": content,
                "review_state": explained.memory.state,
                "provenance": "approved",
                "confirmation_state": memora_memory::ConfirmationState::Unverified,
                "applicability": explained.applicability,
                "evidence_provenance": provenance,
            });
            let passages = context.passages_for(id);
            if !passages.is_empty() {
                item["passages"] = json!(passages);
                item["content_digest"] = json!(digest);
            }
            items.push(item);
            let first = explained.evidence.iter().find(|item| item.live);
            evidence.push(EvidenceRef {
                kind: "memory".into(),
                locator: json!({
                    "memory_id": id,
                    "content_digest": digest,
                    "agent": first.map(|item| item.agent.clone()),
                    "path": first.map(|item| item.path.clone()),
                    "position": first.map(|item| item.position.clone()),
                }),
                source_digest: Some(digest),
                provenance: "approved".into(),
                freshness: EvidenceFreshness::Unavailable,
                relation: Some("supports".into()),
            });
        }
        Ok((
            items,
            evidence,
            format!("blake3:{}", watermark.finalize().to_hex()),
        ))
    }

    fn recall_code(
        &self,
        query: &str,
        request: &ContextRequestInput,
        now: i64,
    ) -> Result<(Vec<serde_json::Value>, Vec<EvidenceRef>, Option<String>)> {
        #[cfg(feature = "code")]
        {
            let results = memora_context::evidence::CodeEvidenceProvider { semantic: false }
                .retrieve(&self.engine(), query, now)?;
            let mut items = Vec::new();
            let mut evidence = Vec::new();
            for hit in results.results.hits {
                let digest = format!("blake3:{}", blake3::hash(hit.snippet.as_bytes()).to_hex());
                items.push(json!({
                    "path": hit.location.path,
                    "qualified_name": hit.location.name,
                    "kind": hit.location.kind,
                    "snippet": hit.snippet,
                    "calls": hit.calls,
                    "provenance": "observed",
                }));
                evidence.push(EvidenceRef {
                    kind: "code_symbol".into(),
                    locator: json!({
                        "repo": "project-local-ref",
                        "path": hit.location.path,
                        "qualified_name": hit.location.name,
                        "file_digest": digest,
                    }),
                    source_digest: Some(digest),
                    provenance: "observed".into(),
                    freshness: EvidenceFreshness::Current,
                    relation: Some("implements".into()),
                });
            }
            let _ = request;
            Ok((items, evidence, Some(format!("code:{}", now))))
        }
        #[cfg(not(feature = "code"))]
        {
            let _ = (query, request, now);
            anyhow::bail!("code feature disabled")
        }
    }

    fn recall_domain(
        &self,
        query: &str,
        request: &ContextRequestInput,
        now: i64,
    ) -> Result<(Vec<serde_json::Value>, Vec<EvidenceRef>, Option<String>)> {
        let (revision, matched) = DomainEvidenceProvider.retrieve(
            self,
            DomainEvidenceQuery {
                query,
                include_code: false,
                include_memory: request.include_memory,
                symbols: &request.symbols,
                current_only: true,
            },
            now,
        )?;
        if revision > 0 {
            let knowledge = self.knowledge()?;
            let mut items = Vec::new();
            let mut evidence = Vec::new();
            for node in matched {
                let mut item = json!({
                    "id": node.id, "kind": node.kind, "name": node.name, "summary": node.summary,
                    "review_state": node.provenance.review_state, "provenance": node.provenance.modality,
                    "source": node.provenance.source, "digest": node.digest,
                    "origin": node.provenance.origin
                });
                if let Some(id) = node.memory_id {
                    let current = self.store.explain(id, now)?.memory;
                    if !self.matches_delivery(id, &current.content, now)? {
                        continue;
                    }
                    item["memory_id"] = json!(id);
                    item["content_digest"] = json!(content_digest(&current.content));
                }
                if node.is_code_claim() {
                    let Some(receipt) = knowledge.approval(&node)? else {
                        continue;
                    };
                    item["review"] = json!(receipt);
                    item["evidence"] = json!(node.provenance.evidence);
                }
                items.push(item);
                evidence.push(EvidenceRef {
                    kind: "knowledge".into(),
                    locator: json!({"domain_id":node.id}),
                    source_digest: Some(node.source_digest),
                    provenance: node.provenance.modality.as_str().into(),
                    freshness: EvidenceFreshness::Current,
                    relation: Some("explains".into()),
                });
            }
            return Ok((items, evidence, Some(format!("knowledge:{revision}"))));
        }
        if !request.include_memory {
            return Ok((vec![], vec![], None));
        }
        let memories = self.search(Some(query), Some(State::Active), 12, now)?;
        let mut items = Vec::new();
        let mut evidence = Vec::new();
        for memory in memories {
            let explained = self.explain(memory.id, now)?;
            let applicability = explained.applicability.unwrap_or_else(|| {
                memora_memory::MemoryApplicability::unchecked(memory.id, "active")
            });
            if applicability.applicability.withheld_from_default_recall() {
                continue;
            }
            let node_kind = match memory.kind {
                Kind::Decision => "Decision",
                Kind::Constraint => "Rule",
                Kind::Procedural => "Workflow",
                Kind::Semantic => "Concept",
                _ => continue,
            };
            items.push(json!({
                "kind": node_kind,
                "name": memory.topic.clone().unwrap_or_else(|| format!("memory-{}", memory.id)),
                "summary": memory.content,
                "review_state": memory.state,
                "provenance": "approved",
                "confirmation_state": memora_memory::ConfirmationState::Unverified,
                "applicability": applicability,
                "source": {"kind": "memory", "memory_id": memory.id},
            }));
            evidence.push(EvidenceRef {
                kind: "memory".into(),
                locator: json!({"memory_id": memory.id}),
                source_digest: Some(format!(
                    "blake3:{}",
                    blake3::hash(memory.content.as_bytes()).to_hex()
                )),
                provenance: "approved".into(),
                freshness: EvidenceFreshness::Unavailable,
                relation: Some("enforces".into()),
            });
        }
        Ok((items, evidence, Some(format!("memory-domain:{now}"))))
    }

    fn recall_sessions(
        &self,
        query: &str,
        request: &PrepareRequest,
        now: i64,
    ) -> Result<(Vec<serde_json::Value>, Vec<EvidenceRef>)> {
        let imported = request
            .source_session
            .as_ref()
            .and_then(|session| session.imported_session_ref.clone());
        let Some(imported) = imported else {
            return Ok((Vec::new(), Vec::new()));
        };
        let hits = SessionEvidenceProvider.retrieve(
            self,
            SessionEvidenceQuery {
                query,
                limit: 5,
                exclude_ids: &[],
            },
            now,
        )?;
        let mut items = Vec::new();
        let mut evidence = Vec::new();
        for hit in hits {
            if memora_handoff::imported_session_token(&hit.agent, &hit.session) != imported {
                continue;
            }
            let Some(revision) = self.source_session_revision(hit.occurrence, &imported)? else {
                continue;
            };
            items.push(json!({
                "occurrence":hit.occurrence,
                "revision": revision,
                "agent": hit.agent,
                "session_ref": memora_handoff::imported_session_token(&hit.agent, &hit.session),
                "role": hit.role,
                "excerpt": hit.content,
                "untrusted": true,
            }));
            evidence.push(EvidenceRef {
                kind: "session".into(),
                locator: json!({
                    "session_ref": memora_handoff::imported_session_token(&hit.agent, &hit.session),
                    "occurrence": hit.occurrence,
                }),
                source_digest: Some(content_digest(&hit.content)),
                provenance: "observed".into(),
                freshness: EvidenceFreshness::Current,
                relation: Some("explains".into()),
            });
        }
        Ok((items, evidence))
    }

    pub(crate) fn source_session_revision(
        &self,
        occurrence: i64,
        token: &str,
    ) -> Result<Option<String>> {
        let row = self
            .connection()
            .query_row(
                "SELECT agent,path,position,revision FROM source_record
            WHERE project=? AND occurrence=? AND live AND role IN ('user','assistant')",
                rusqlite::params![self.project(), occurrence],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()?;
        Ok(row.and_then(|(agent, path, position, revision)| {
            let name = memora_memory::source::session::session_name(&agent, &path, &position);
            (memora_handoff::imported_session_token(&agent, &name) == token).then_some(revision)
        }))
    }

    fn workspace_snapshot(
        &self,
        workspace: &WorkspaceInput,
        request: &PrepareRequest,
    ) -> Result<(serde_json::Value, Option<bool>, CaptureSource)> {
        let repo = Path::new(self.store.project());
        let local_branch = detect_branch(repo).ok().flatten();
        let local_head = detect_head(repo).ok().flatten();
        let caller_supplied = workspace.branch.is_some()
            || workspace.base_commit.is_some()
            || workspace.working_tree_clean.is_some()
            || !workspace.changed_paths.is_empty()
            || workspace.capture_source.is_some();
        let capture = if !caller_supplied && local_head.is_some() {
            CaptureSource::MemoraVerified
        } else {
            CaptureSource::CallerReported
        };
        let mut aligned = None;
        if let Some(head) = workspace.base_commit.clone().or_else(|| local_head.clone()) {
            let fake = memora_handoff::Handoff {
                id: 0,
                project: self.store.project().into(),
                portable_id: "ho_workspace".into(),
                source_session_id: "workspace".into(),
                source_agent_id: "memora".into(),
                source_runtime: None,
                target: memora_handoff::TargetConstraints::default(),
                objective: request
                    .work_item
                    .goal
                    .clone()
                    .unwrap_or_else(|| "workspace".into()),
                summary: "workspace".into(),
                decisions: vec![],
                pending_steps: vec![],
                blockers: vec![],
                changed_files: workspace.changed_paths.clone(),
                artifact_refs: vec![],
                source_sequence: 0,
                source_checkpoint: None,
                git_branch: workspace.branch.clone(),
                base_commit: workspace.base_commit.clone(),
                head_commit: Some(head),
                content_hash: "blake3:workspace".into(),
                created_at: 1,
                expires_at: None,
                status: memora_handoff::HandoffStatus::Open,
                accepted_at: None,
                accepted_by: None,
                successor_session_id: None,
                idempotency_key: None,
                work_item_id: None,
            };
            if let Ok(report) = inspect_workspace(repo, &fake) {
                aligned = Some(report.status == FreshnessStatus::Aligned);
            }
        } else if local_head.is_none() {
            aligned = None;
        }
        Ok((
            json!({
                "branch": workspace.branch,
                "base_commit": workspace.base_commit,
                "working_tree_clean": workspace.working_tree_clean,
                "changed_paths": workspace.changed_paths,
                "capture_source": capture.as_str(),
                "local_branch": local_branch,
                "local_head": local_head,
                "caller_reported": {
                    "branch": workspace.branch,
                    "base_commit": workspace.base_commit,
                    "working_tree_clean": workspace.working_tree_clean,
                }
            }),
            aligned,
            capture,
        ))
    }
}

fn progress_value(progress: &ProgressInput) -> serde_json::Value {
    let mut value = json!({
        "completed": labeled(&progress.completed),
        "in_progress": labeled(&progress.in_progress),
        "next_steps": labeled(&progress.next_steps),
        "blockers": labeled(&progress.blockers),
        "open_questions": labeled(&progress.open_questions),
        "provenance": "declared",
    });
    if !progress.failed_approaches.is_empty() {
        value["failed_approaches"] = json!(progress.failed_approaches);
    }
    value
}

fn labeled(items: &[String]) -> Vec<serde_json::Value> {
    items
        .iter()
        .map(|item| json!({"text": item, "provenance": "declared"}))
        .collect()
}

fn decision_value(decision: &DecisionInput) -> serde_json::Value {
    json!({
        "summary": decision.summary,
        "rationale": decision.rationale,
        "memory_ids": decision.memory_ids,
        "evidence_refs": decision.evidence_refs,
        "provenance": "declared",
    })
}

fn file_digest(project: &str, path: &str) -> Option<String> {
    let full = Path::new(project).join(path);
    std::fs::read(&full)
        .ok()
        .map(|bytes| format!("blake3:{}", blake3::hash(&bytes).to_hex()))
}

impl MemoraService {
    fn pending_unreviewed_count(&self) -> Result<usize> {
        let count: i64 = self.store.connection().query_row(
            "SELECT count(*) FROM memory WHERE project=? AND state='pending'",
            [self.store.project()],
            |r| r.get(0),
        )?;
        Ok(count as usize)
    }

    fn file_freshness_now(&self, path: &str) -> String {
        let indexed = self.indexed_code_digest(path);
        file_freshness_against(self.store.project(), path, indexed.as_deref())
    }

    fn indexed_code_digest(&self, path: &str) -> Option<String> {
        if !table_exists(self.store.connection(), "code_file").ok()? {
            return None;
        }
        self.store
            .connection()
            .query_row(
                "SELECT digest FROM code_file WHERE project=? AND path=?",
                rusqlite::params![self.store.project(), path],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
    }
}

fn file_freshness_against(project: &str, path: &str, recorded: Option<&str>) -> String {
    let Some(live) = file_digest(project, path) else {
        return "unavailable".into();
    };
    if let Some(expected) = recorded.filter(|value| !value.is_empty()) {
        return if digest_matches(expected, &live) {
            "current".into()
        } else {
            "stale".into()
        };
    }
    "current".into()
}

fn parse_evidence_freshness(value: &str) -> EvidenceFreshness {
    match value {
        "current" => EvidenceFreshness::Current,
        "stale" => EvidenceFreshness::Stale,
        "partial" => EvidenceFreshness::Partial,
        _ => EvidenceFreshness::Unavailable,
    }
}

fn digest_matches(expected: &str, live: &str) -> bool {
    expected == live
        || expected.trim_start_matches("blake3:") == live.trim_start_matches("blake3:")
        || expected
            .rsplit(':')
            .next()
            .is_some_and(|hex| live.ends_with(hex))
}

fn blake3_hex(value: &str) -> String {
    blake3::hash(value.as_bytes()).to_hex().to_string()
}

fn table_exists(db: &rusqlite::Connection, name: &str) -> Result<bool> {
    Ok(db
        .prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1")?
        .exists([name])?)
}
