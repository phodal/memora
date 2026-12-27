use crate::MemoraService;
use anyhow::Result;
use memora_handoff::{
    ContextPage, HandoffResult, HistoricalValidation, PrepareRequest, PrepareResult, RefreshDiff,
    SOURCE_OBSERVATIONS, SOURCE_READ_UNAVAILABLE, SessionRefInput, ValidationSourcesOmitted,
    WorkHandoff, WorkHandoffStatus, WorkHandoffView, WorkStore,
};
use std::path::Path;

enum PageAccess {
    Local,
    Agent { code_enabled: bool },
}

struct PackStatus {
    freshness: memora_handoff::PackFreshness,
    invalid_domain: bool,
    invalid_memory: bool,
    invalid_session: bool,
}

impl MemoraService {
    fn work_store(&self) -> Result<WorkStore<'_>> {
        WorkStore::new(self.store.connection(), self.store.project())
    }

    pub fn work_handoff_prepare(
        &self,
        actor: &str,
        request: &PrepareRequest,
        code_enabled: bool,
        now: i64,
    ) -> Result<PrepareResult> {
        memora_handoff::validate_prepare(request)?;
        let packed = self.resolve_prepare_request(request)?;
        let built = self.build_handoff_pack(&packed, code_enabled, now)?;
        self.work_store()?
            .prepare(actor, request, built.content, now)
    }

    pub fn work_handoff_get(&self, handoff_id: &str, now: i64) -> Result<WorkHandoffView> {
        let mut view = self.work_store()?.get(handoff_id, now)?;
        if let Some(pack_id) = view.handoff.context_pack_id.clone() {
            view.freshness = Some(self.pack_status(&pack_id, now)?.freshness);
        }
        Ok(view)
    }

    pub fn work_handoff_list(
        &self,
        status: Option<WorkHandoffStatus>,
        work_item_id: Option<&str>,
        limit: usize,
        now: i64,
    ) -> Result<Vec<WorkHandoff>> {
        self.work_store()?.list(status, work_item_id, limit, now)
    }

    pub fn work_handoff_accept(
        &self,
        actor: &str,
        handoff_id: &str,
        expected_version: i64,
        target_session: Option<&SessionRefInput>,
        now: i64,
    ) -> Result<WorkHandoff> {
        self.work_store()?
            .accept(actor, handoff_id, expected_version, target_session, now)
    }

    pub fn work_handoff_context(
        &self,
        handoff_id: &str,
        section: Option<&str>,
        cursor: Option<&str>,
        max_bytes: Option<usize>,
        now: i64,
    ) -> Result<ContextPage> {
        self.read_handoff_page(
            handoff_id,
            section,
            cursor,
            max_bytes,
            now,
            PageAccess::Local,
        )
    }

    /// Remote tools must not inherit the local session-reading capability.
    pub fn agent_handoff_context(
        &self,
        handoff_id: &str,
        section: Option<&str>,
        cursor: Option<&str>,
        max_bytes: Option<usize>,
        code_enabled: bool,
        now: i64,
    ) -> Result<ContextPage> {
        self.read_handoff_page(
            handoff_id,
            section,
            cursor,
            max_bytes,
            now,
            PageAccess::Agent { code_enabled },
        )
    }

    fn read_handoff_page(
        &self,
        handoff_id: &str,
        section: Option<&str>,
        cursor: Option<&str>,
        max_bytes: Option<usize>,
        now: i64,
        access: PageAccess,
    ) -> Result<ContextPage> {
        let mut page = self
            .work_store()?
            .context(handoff_id, section, cursor, max_bytes, now)?;
        let status = self.pack_status(&page.context_pack_id, now)?;
        if matches!(
            access,
            PageAccess::Agent {
                code_enabled: false
            }
        ) && matches!(
            page.section.as_str(),
            "all" | "code_context" | "evidence" | SOURCE_OBSERVATIONS
        ) {
            let pack = self.work_store()?.pack(&page.context_pack_id)?;
            let exposes_observations = matches!(page.section.as_str(), "all" | SOURCE_OBSERVATIONS)
                && !pack.content.source_observations.is_empty();
            let exposes_code = matches!(page.section.as_str(), "all" | "code_context" | "evidence")
                && (!pack.content.code_context.is_empty()
                    || pack
                        .content
                        .evidence
                        .iter()
                        .any(|e| e.kind == "code_symbol"));
            anyhow::ensure!(
                !exposes_observations && !exposes_code,
                "code access required"
            );
        }
        if matches!(page.section.as_str(), "all" | "progress" | "evidence") {
            anyhow::ensure!(
                !status.invalid_session,
                "stale_session: refresh the handoff"
            );
            if matches!(access, PageAccess::Agent { .. }) {
                let content = self.work_store()?.pack(&page.context_pack_id)?.content;
                anyhow::ensure!(
                    content.progress.get("session_evidence").is_none()
                        && !content.evidence.iter().any(|e| e.kind == "session"),
                    "local session access required"
                );
            }
        }
        if status.invalid_domain
            && matches!(page.section.as_str(), "all" | "domain_context" | "evidence")
        {
            anyhow::bail!("stale_domain: refresh the handoff before reading superseded knowledge");
        }
        if status.invalid_memory
            && matches!(page.section.as_str(), "all" | "memory_context" | "evidence")
        {
            anyhow::bail!("stale_memory: refresh the handoff before reading superseded memory");
        }
        if page.section == "verification"
            && cursor.is_none()
            && !matches!(
                access,
                PageAccess::Agent {
                    code_enabled: false
                }
            )
        {
            let pack = self.work_store()?.pack(&page.context_pack_id)?;
            let verification = &pack.content.verification;
            if verification
                .iter()
                .any(|item| item.get("reported_at_handoff").is_some())
            {
                if page.truncated {
                    page.validation_sources_omitted = Some(ValidationSourcesOmitted::PageBudget);
                } else {
                    let comparisons = memora_handoff::compare_validation_sources(
                        Path::new(self.store.project()),
                        verification,
                    );
                    let comparison_bytes =
                        serde_json::to_vec(&comparisons)?.len() + r#","validation_sources":"#.len();
                    let section_bytes = serde_json::to_vec(&page.content)?.len();
                    if !comparisons.is_empty() {
                        if section_bytes + comparison_bytes <= max_bytes.unwrap_or(pack.byte_limit)
                        {
                            page.validation_sources = comparisons;
                        } else {
                            page.validation_sources_omitted =
                                Some(ValidationSourcesOmitted::PageBudget);
                        }
                    }
                }
            }
        }
        // Preparation, retries and discarded candidates are not deliveries.
        // For sliced JSON, count a memory on the page containing its final byte.
        if matches!(
            page.section.as_str(),
            "all" | "memory_context" | "domain_context"
        ) {
            let pack = self.work_store()?.pack(&page.context_pack_id)?;
            let mut delivered = Vec::new();
            let bounds = page.content["offset"]
                .as_u64()
                .zip(page.content["text"].as_str())
                .map(|(offset, text)| (offset as usize, offset as usize + text.len()));
            let encoded = if bounds.is_some() {
                Some(serde_json::to_string(&memora_handoff::section_value(
                    &pack.content,
                    &page.section,
                )?)?)
            } else {
                None
            };
            for (section, records) in [
                ("memory_context", &pack.content.memory_context),
                ("domain_context", &pack.content.domain_context),
            ] {
                if page.section != "all" && page.section != section {
                    continue;
                }
                for item in records {
                    let Some(id) = item["memory_id"]
                        .as_i64()
                        .or_else(|| item["source"]["memory_id"].as_i64())
                    else {
                        continue;
                    };
                    if let (Some((start, end)), Some(wire)) = (bounds, &encoded) {
                        let fragment = serde_json::to_string(item)?;
                        let Some(pos) = wire.find(&fragment) else {
                            continue;
                        };
                        if !(start < pos + fragment.len() && pos + fragment.len() <= end) {
                            continue;
                        }
                    }
                    delivered.push(id);
                }
            }
            self.record_delivery(
                delivered,
                "handoff.context",
                pack.content.revision.base_commit.as_deref(),
                handoff_id,
                now,
            );
        }
        page.freshness = status.freshness;
        Ok(page)
    }

    pub fn work_handoff_complete(
        &mut self,
        actor: &str,
        handoff_id: &str,
        expected_version: i64,
        outcome: &str,
        result: HandoffResult,
        now: i64,
    ) -> Result<WorkHandoffView> {
        let view = self.work_store()?.complete(
            actor,
            handoff_id,
            expected_version,
            outcome,
            result.clone(),
            now,
        )?;
        self.propose_result_candidate(actor, &result, now)?;
        self.work_handoff_get(&view.handoff.id, now)
    }

    pub fn work_handoff_reject(
        &self,
        actor: &str,
        handoff_id: &str,
        expected_version: i64,
        reason: Option<&str>,
        now: i64,
    ) -> Result<WorkHandoff> {
        self.work_store()?
            .reject(actor, handoff_id, expected_version, reason, now)
    }

    pub fn work_handoff_cancel(
        &self,
        actor: &str,
        handoff_id: &str,
        expected_version: i64,
        now: i64,
    ) -> Result<WorkHandoff> {
        self.work_store()?
            .cancel(actor, handoff_id, expected_version, now)
    }

    pub fn work_handoff_renew(
        &self,
        actor: &str,
        handoff_id: &str,
        expected_version: i64,
        now: i64,
    ) -> Result<WorkHandoff> {
        self.work_store()?
            .renew(actor, handoff_id, expected_version, now)
    }

    pub fn work_handoff_refresh(
        &self,
        actor: &str,
        handoff_id: &str,
        expected_version: i64,
        code_enabled: bool,
        now: i64,
    ) -> Result<(WorkHandoffView, RefreshDiff)> {
        let store = self.work_store()?;
        let view = store.get(handoff_id, now)?;
        let previous = view
            .handoff
            .context_pack_id
            .as_deref()
            .map(|id| store.pack(id))
            .transpose()?
            .ok_or_else(|| anyhow::anyhow!("not_found: handoff is not visible in this project"))?;
        let request = PrepareRequest {
            work_item: memora_handoff::WorkItemInput {
                id: Some(view.work_item.id.clone()),
                title: Some(view.work_item.title.clone()),
                goal: Some(view.work_item.goal.clone()),
                acceptance_criteria: view.work_item.acceptance_criteria.clone(),
                external_ref: view.work_item.external_ref.clone(),
            },
            reason: view.handoff.reason.as_str().into(),
            target: Some(memora_handoff::TargetInput {
                agent: view.handoff.target_agent.clone(),
                role: view.handoff.target_role.clone(),
            }),
            source_session: view
                .handoff
                .from_session
                .as_ref()
                .map(|session| SessionRefInput {
                    provider: Some(session.provider.clone()),
                    native_session_id: session.native_session_id.clone(),
                    imported_session_ref: session.imported_session_ref.clone(),
                    previous_native_session_id: None,
                }),
            progress: progress_from_pack(&previous.content.progress)?,
            decisions: decisions_from_pack(&previous.content.decisions),
            historical_validation: previous
                .content
                .verification
                .iter()
                .filter_map(HistoricalValidation::from_pack)
                .collect(),
            source_reads: Vec::new(),
            workspace: workspace_from_pack(&previous.content.workspace),
            context_request: context_request_from_pack(
                &previous.content,
                &view.work_item.goal,
                code_enabled,
                view.context_pack
                    .as_ref()
                    .map(|pack| pack.budget_bytes)
                    .unwrap_or(memora_handoff::DEFAULT_BUDGET_BYTES),
            ),
            idempotency_key: None,
            expires_at: None,
        };
        let mut built = self.build_handoff_pack(&request, code_enabled, now)?;
        let carried = previous
            .content
            .coverage
            .omitted_by_budget
            .iter()
            .any(|s| s == "verification");
        if carried {
            // A refresh only has the sealed receipts. Keep the coverage gap
            // visible even when the remaining receipts all fit the new pack.
            let coverage = &mut built.content.coverage;
            if request.historical_validation.is_empty() {
                built.content.verification.clear();
                coverage.requested.push("verification".into());
            }
            coverage.covered.retain(|s| s != "verification");
            coverage.missing.push("verification".into());
            coverage.omitted_by_budget.push("verification".into());
        }
        // These observations belong to the original checkout. Refresh adds
        // current context alongside them without reading or relabeling them.
        let old_coverage = &previous.content.coverage;
        if old_coverage
            .requested
            .iter()
            .any(|s| s == SOURCE_OBSERVATIONS)
        {
            built.content.source_observations = previous.content.source_observations;
            let coverage = &mut built.content.coverage;
            coverage.requested.push(SOURCE_OBSERVATIONS.into());
            for (old, new) in [
                (&old_coverage.covered, &mut coverage.covered),
                (&old_coverage.missing, &mut coverage.missing),
                (
                    &old_coverage.omitted_by_budget,
                    &mut coverage.omitted_by_budget,
                ),
            ] {
                if old.iter().any(|s| s == SOURCE_OBSERVATIONS) {
                    new.push(SOURCE_OBSERVATIONS.into());
                }
            }
            if previous
                .content
                .warnings
                .iter()
                .any(|s| s == SOURCE_READ_UNAVAILABLE)
            {
                built.content.warnings.push(SOURCE_READ_UNAVAILABLE.into());
            }
        }
        store.refresh(actor, handoff_id, expected_version, built.content, now)
    }

    pub fn work_handoff_recover(
        &self,
        actor: &str,
        handoff_id: &str,
        now: i64,
    ) -> Result<WorkHandoff> {
        self.work_store()?.recover(actor, handoff_id, now)
    }

    fn pack_status(&self, pack_id: &str, now: i64) -> Result<PackStatus> {
        let pack = self.work_store()?.pack(pack_id)?;
        let revision = &pack.content.revision;
        let mut invalid_session = false;
        if let Some(items) = pack.content.progress["session_evidence"].as_array() {
            for item in items {
                let current = self.source_session_revision(
                    item["occurrence"].as_i64().unwrap_or(0),
                    item["session_ref"].as_str().unwrap_or(""),
                )?;
                if current.is_none() || current.as_deref() != item["revision"].as_str() {
                    invalid_session = true;
                    break;
                }
            }
        }
        let mut invalid_domain = false;
        let mut invalid_memory = false;

        // The watermark describes the latest 100 memories. A selected item
        // may be older, and unrelated writes must not block valid sections.
        for item in &pack.content.memory_context {
            if !self.snapshot_memory_current(item, &item["memory_id"], now)? {
                invalid_memory = true;
                break;
            }
        }
        let source = revision.knowledge_revision.as_deref().unwrap_or_default();
        if source.starts_with("knowledge:") {
            let knowledge = self.knowledge()?;
            for item in &pack.content.domain_context {
                let Some(id) = item["id"].as_str() else {
                    invalid_domain = true;
                    break;
                };
                let Some(node) = knowledge.node_at(id, now)? else {
                    invalid_domain = true;
                    break;
                };
                if let Some(memory_id) = node.memory_id {
                    let record = self.store.explain(memory_id, now)?.memory;
                    if item["memory_id"].as_i64() != Some(memory_id)
                        || item["content_digest"]
                            != crate::retrieval::providers::content_digest(&record.content)
                        || !self.matches_delivery(memory_id, &record.content, now)?
                    {
                        invalid_domain = true;
                        break;
                    }
                }
                if !node.provenance.review_state.eligible()
                    || Some(node.digest.as_str()) != item["digest"].as_str()
                    || !memora_knowledge::markdown_adr_current(
                        std::path::Path::new(self.store.project()),
                        &node,
                    )
                {
                    invalid_domain = true;
                    break;
                }
            }
        } else if source.starts_with("memory-domain:") {
            // Before the first knowledge build domain items come straight
            // from approved memory, without a knowledge node or receipt.
            for item in &pack.content.domain_context {
                if !self.snapshot_memory_current(item, &item["source"]["memory_id"], now)? {
                    invalid_domain = true;
                    break;
                }
            }
        }
        // Older snapshots may have retained a locator after dropping its item.
        for reference in pack.content.evidence.iter().filter(|e| e.kind == "memory") {
            let id = &reference.locator["memory_id"];
            if !pack
                .content
                .memory_context
                .iter()
                .any(|i| i["memory_id"] == *id)
                && !pack
                    .content
                    .domain_context
                    .iter()
                    .any(|i| i["source"]["memory_id"] == *id)
            {
                invalid_memory = true;
            }
        }
        let memory_changed = match &revision.memory_watermark {
            Some(saved) => *saved != self.current_memory_watermark(now)?,
            None => false,
        };
        let head_changed = revision.base_commit.as_ref().is_some_and(|head| {
            let root = std::path::Path::new(self.store.project());
            matches!(memora_handoff::detect_head(root), Ok(Some(local)) if local != *head)
        });
        let freshness = if invalid_session
            || invalid_memory
            || invalid_domain
            || memory_changed
            || head_changed
            || self.pack_file_digest_stale(pack_id, now)?
        {
            memora_handoff::PackFreshness::Stale
        } else {
            pack.freshness
        };
        Ok(PackStatus {
            freshness,
            invalid_domain,
            invalid_memory,
            invalid_session,
        })
    }

    fn snapshot_memory_current(
        &self,
        item: &serde_json::Value,
        id: &serde_json::Value,
        now: i64,
    ) -> Result<bool> {
        match (id.as_i64(), item["summary"].as_str()) {
            (Some(id), Some(summary)) if item.get("passages").is_some() => {
                use memora_memory::passage::{Passage, render};
                let Ok(ranges) = serde_json::from_value::<Vec<Passage>>(item["passages"].clone())
                else {
                    return Ok(false);
                };
                let Ok(parent) = self.explain(id, now) else {
                    return Ok(false);
                };
                let source = &parent.memory.content;
                let digest = format!("blake3:{}", blake3::hash(source.as_bytes()).to_hex());
                Ok(!ranges.is_empty()
                    && item["content_digest"] == digest
                    && render(source, &ranges).as_deref() == Some(summary)
                    && self.matches_delivery(id, source, now)?)
            }
            (Some(id), Some(summary)) => self.matches_delivery(id, summary, now),
            _ => Ok(false),
        }
    }

    fn pack_file_digest_stale(&self, pack_id: &str, now: i64) -> Result<bool> {
        let content: String = self.store.connection().query_row(
            "SELECT content_json FROM handoff_context_pack WHERE project=?1 AND id=?2",
            rusqlite::params![self.store.project(), pack_id],
            |row| row.get(0),
        )?;
        let pack: memora_handoff::ContextPackContent = serde_json::from_str(&content)?;
        for item in pack.evidence {
            match item.kind.as_str() {
                "document" | "file" => {
                    let Some(path) = item.locator.get("path").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    if path == "proposal" || path.is_empty() {
                        continue;
                    }
                    let Some(recorded) = item.source_digest.as_deref() else {
                        continue;
                    };
                    let live = std::fs::read(std::path::Path::new(self.store.project()).join(path))
                        .ok()
                        .map(|bytes| format!("blake3:{}", blake3::hash(&bytes).to_hex()));
                    match live {
                        None => return Ok(true),
                        Some(digest) if !digest_matches(recorded, &digest) => return Ok(true),
                        Some(_) => {}
                    }
                }
                "memory" => {
                    let Some(id) = item.locator.get("memory_id").and_then(|v| v.as_i64()) else {
                        continue;
                    };
                    let Some(recorded) = item
                        .locator
                        .get("content_digest")
                        .and_then(|v| v.as_str())
                        .or(item.source_digest.as_deref())
                    else {
                        continue;
                    };
                    let Ok(explained) = self.explain(id, now) else {
                        return Ok(true);
                    };
                    let live = format!(
                        "blake3:{}",
                        blake3::hash(explained.memory.content.as_bytes()).to_hex()
                    );
                    if !digest_matches(recorded, &live) {
                        return Ok(true);
                    }
                }
                _ => {}
            }
        }
        Ok(false)
    }

    fn resolve_prepare_request(&self, request: &PrepareRequest) -> Result<PrepareRequest> {
        let mut resolved = request.clone();
        if let Some(id) = request.work_item.id.as_deref() {
            let item = self.work_store()?.work_item(id)?;
            resolved.work_item.title = Some(item.title);
            resolved.work_item.goal = Some(item.goal.clone());
            if resolved.work_item.acceptance_criteria.is_empty() {
                resolved.work_item.acceptance_criteria = item.acceptance_criteria;
            }
            if resolved.context_request.query.is_none() {
                resolved.context_request.query = Some(item.goal);
            }
        }
        Ok(resolved)
    }

    pub(crate) fn current_memory_watermark(&self, now: i64) -> Result<String> {
        let memories = self.search(None, Some(memora_memory::State::Active), 100, now)?;
        let mut hasher = blake3::Hasher::new();
        for memory in memories {
            hasher.update(&memory.id.to_le_bytes());
            hasher.update(memory.content.as_bytes());
        }
        Ok(format!("blake3:{}", hasher.finalize().to_hex()))
    }

    fn propose_result_candidate(
        &mut self,
        actor: &str,
        result: &HandoffResult,
        now: i64,
    ) -> Result<()> {
        if result.summary.trim().is_empty() {
            return Ok(());
        }
        let _ = self.propose(
            actor,
            memora_memory::Proposal {
                kind: memora_memory::Kind::Episodic,
                content: format!("Handoff result candidate: {}", result.summary),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            now,
        );
        Ok(())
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

fn progress_from_pack(progress: &serde_json::Value) -> Result<memora_handoff::ProgressInput> {
    Ok(memora_handoff::ProgressInput {
        completed: labeled_texts(progress.get("completed")),
        in_progress: labeled_texts(progress.get("in_progress")),
        next_steps: labeled_texts(progress.get("next_steps")),
        blockers: labeled_texts(progress.get("blockers")),
        open_questions: labeled_texts(progress.get("open_questions")),
        failed_approaches: progress
            .get("failed_approaches")
            .cloned()
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default(),
    })
}

fn labeled_texts(value: Option<&serde_json::Value>) -> Vec<String> {
    value
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            item.get("text")
                .and_then(serde_json::Value::as_str)
                .or_else(|| item.as_str())
                .map(ToOwned::to_owned)
        })
        .collect()
}

fn decisions_from_pack(decisions: &[serde_json::Value]) -> Vec<memora_handoff::DecisionInput> {
    decisions
        .iter()
        .filter_map(|decision| {
            Some(memora_handoff::DecisionInput {
                summary: decision.get("summary")?.as_str()?.to_string(),
                rationale: decision
                    .get("rationale")
                    .and_then(serde_json::Value::as_str)
                    .map(ToOwned::to_owned),
                memory_ids: decision
                    .get("memory_ids")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_i64)
                    .collect(),
                evidence_refs: decision
                    .get("evidence_refs")
                    .cloned()
                    .and_then(|value| serde_json::from_value(value).ok())
                    .unwrap_or_default(),
            })
        })
        .collect()
}

fn workspace_from_pack(workspace: &serde_json::Value) -> Option<memora_handoff::WorkspaceInput> {
    if workspace
        .get("capture_source")
        .and_then(serde_json::Value::as_str)
        == Some("memora_verified")
    {
        return None;
    }
    let reported = workspace.get("caller_reported").unwrap_or(workspace);
    Some(memora_handoff::WorkspaceInput {
        branch: reported
            .get("branch")
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned),
        base_commit: reported
            .get("base_commit")
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned),
        working_tree_clean: reported
            .get("working_tree_clean")
            .and_then(serde_json::Value::as_bool),
        changed_paths: workspace
            .get("changed_paths")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .map(ToOwned::to_owned)
            .collect(),
        capture_source: Some("caller_reported".into()),
    })
}

fn context_request_from_pack(
    content: &memora_handoff::ContextPackContent,
    goal: &str,
    code_enabled: bool,
    budget_bytes: usize,
) -> memora_handoff::ContextRequestInput {
    if let Ok(saved) =
        serde_json::from_value::<memora_handoff::ContextRequestInput>(content.retrieval.clone())
        && content.retrieval.get("include_domain").is_some()
    {
        return memora_handoff::ContextRequestInput {
            include_code: code_enabled && saved.include_code,
            budget_bytes,
            ..saved
        };
    }
    memora_handoff::ContextRequestInput {
        query: Some(goal.to_string()),
        files: content
            .evidence
            .iter()
            .filter(|item| item.kind == "document")
            .filter_map(|item| {
                item.locator
                    .get("path")
                    .and_then(serde_json::Value::as_str)
                    .map(ToOwned::to_owned)
            })
            .collect(),
        include_memory: true,
        include_code: code_enabled,
        include_domain: true,
        include_sessions: content
            .coverage
            .requested
            .iter()
            .any(|item| item == "session_evidence"),
        budget_bytes,
        ..Default::default()
    }
}
