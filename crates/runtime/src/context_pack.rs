use crate::MemoraService;
use anyhow::Result;
use memora_context::ContextRequest;
use memora_handoff::{
    CaptureSource, ContextPackContent, ContextRequestInput, DecisionInput, EvidenceRef,
    FreshnessStatus, PackCoverage, PackRevision, PrepareRequest, ProgressInput, WorkspaceInput,
    detect_branch, detect_head, empty_content, freshness_from_sources, inspect_workspace,
};
use memora_memory::{Kind, State};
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
        content.verification = vec![json!({
            "name": "handoff checks",
            "status": "not_run",
            "execution_ref": null,
            "commit": null
        })];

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
            match self.recall_domain(&query, now) {
                Ok((items, evidence, revision)) => {
                    content.domain_context = items;
                    content.evidence.extend(evidence);
                    content.revision.knowledge_revision = revision;
                    domain_ok = true;
                    if content.domain_context.is_empty() {
                        warnings.push("domain_provider_unavailable".into());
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
                freshness: file_freshness(self.store.project(), path),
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

    fn recall_memory(
        &self,
        query: &str,
        request: &ContextRequestInput,
        now: i64,
    ) -> Result<(Vec<serde_json::Value>, Vec<EvidenceRef>, String)> {
        let mut recall = ContextRequest::new(query, request.budget_bytes.min(4_096));
        recall.files = request.files.clone();
        recall.symbols = request.symbols.clone();
        let context = self.recall(&recall, now)?;
        let mut items = Vec::new();
        let mut evidence = Vec::new();
        let mut watermark = blake3::Hasher::new();
        for id in context.selected {
            let explained = self.explain(id, now)?;
            if explained.memory.state != State::Active {
                continue;
            }
            watermark.update(&id.to_le_bytes());
            watermark.update(explained.memory.content.as_bytes());
            let digest = format!(
                "blake3:{}",
                blake3::hash(explained.memory.content.as_bytes()).to_hex()
            );
            items.push(json!({
                "memory_id": id,
                "kind": explained.memory.kind,
                "summary": explained.memory.content,
                "state": "approved",
                "provenance": "approved",
            }));
            evidence.push(EvidenceRef {
                kind: "memory".into(),
                locator: json!({"memory_id": id, "content_digest": digest}),
                source_digest: Some(digest),
                provenance: "approved".into(),
                freshness: "current".into(),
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
            let results = self.engine().code(query, 8, false, false, now)?;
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
                    freshness: "current".into(),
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
        now: i64,
    ) -> Result<(Vec<serde_json::Value>, Vec<EvidenceRef>, Option<String>)> {
        if table_exists(self.store.connection(), "domain_node")? {
            return self.recall_domain_ir(query);
        }
        let memories = self.search(Some(query), Some(State::Active), 12, now)?;
        let mut items = Vec::new();
        let mut evidence = Vec::new();
        for memory in memories {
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
                "review_state": "approved",
                "provenance": "approved",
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
                freshness: "current".into(),
                relation: Some("enforces".into()),
            });
        }
        Ok((items, evidence, Some(format!("memory-domain:{now}"))))
    }

    fn recall_domain_ir(
        &self,
        query: &str,
    ) -> Result<(Vec<serde_json::Value>, Vec<EvidenceRef>, Option<String>)> {
        let mut stmt = self.store.connection().prepare(
            "SELECT id, kind, name, summary, review_state FROM domain_node
             WHERE project=?1 AND review_state='approved' AND (name LIKE ?2 OR summary LIKE ?2)
             LIMIT 12",
        )?;
        let like = format!("%{query}%");
        let rows = stmt.query_map(rusqlite::params![self.store.project(), like], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?;
        let mut items = Vec::new();
        let mut evidence = Vec::new();
        for row in rows {
            let (id, kind, name, summary, review_state) = row?;
            items.push(json!({
                "kind": kind,
                "name": name,
                "summary": summary,
                "review_state": review_state,
                "provenance": "approved",
                "relations": domain_relations(self.store.connection(), self.store.project(), &id)?,
            }));
            evidence.push(EvidenceRef {
                kind: "document".into(),
                locator: json!({"domain_id": id}),
                source_digest: None,
                provenance: "approved".into(),
                freshness: "current".into(),
                relation: Some("explains".into()),
            });
        }
        Ok((items, evidence, Some("domain-ir".into())))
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
        if imported.is_none() {
            return Ok((Vec::new(), Vec::new()));
        }
        let mut session_query = memora_context::session::SessionQuery::new(query);
        session_query.limit = 5;
        let page = self.engine().search_sessions(&session_query, now)?;
        let mut items = Vec::new();
        let mut evidence = Vec::new();
        for hit in page.items {
            items.push(json!({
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
                source_digest: Some(format!(
                    "blake3:{}",
                    blake3::hash(hit.content.as_bytes()).to_hex()
                )),
                provenance: "observed".into(),
                freshness: "current".into(),
                relation: Some("explains".into()),
            });
        }
        Ok((items, evidence))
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
    json!({
        "completed": labeled(&progress.completed),
        "in_progress": labeled(&progress.in_progress),
        "next_steps": labeled(&progress.next_steps),
        "blockers": labeled(&progress.blockers),
        "open_questions": labeled(&progress.open_questions),
        "provenance": "declared",
    })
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

fn file_freshness(project: &str, path: &str) -> String {
    if Path::new(project).join(path).exists() {
        "current".into()
    } else {
        "unavailable".into()
    }
}

fn blake3_hex(value: &str) -> String {
    blake3::hash(value.as_bytes()).to_hex().to_string()
}

fn table_exists(db: &rusqlite::Connection, name: &str) -> Result<bool> {
    Ok(db
        .prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1")?
        .exists([name])?)
}

fn domain_relations(
    db: &rusqlite::Connection,
    project: &str,
    node_id: &str,
) -> Result<Vec<serde_json::Value>> {
    if !table_exists(db, "domain_edge")? {
        return Ok(Vec::new());
    }
    let mut stmt = db.prepare(
        "SELECT rel, target_id, source_kind, source_locator, review_state
         FROM domain_edge WHERE project=?1 AND source_id=?2 AND review_state='approved' LIMIT 12",
    )?;
    let rows = stmt.query_map(rusqlite::params![project, node_id], |row| {
        Ok(json!({
            "rel": row.get::<_, String>(0)?,
            "target_id": row.get::<_, String>(1)?,
            "source_kind": row.get::<_, String>(2)?,
            "source_locator": row.get::<_, String>(3)?,
            "review_state": row.get::<_, String>(4)?,
        }))
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}
