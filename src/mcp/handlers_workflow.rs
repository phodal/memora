//! Session handoff, work handoff, and checkpoint MCP tool handlers.

use super::{Reply, Server, schemas::*};
use crate::MemoraService;
use memora_handoff::{
    DecisionInput, FailedApproachInput, HandoffDraft, HandoffResult, HandoffStatus,
    HistoricalSourceRead, HistoricalValidation, PrepareRequest, ProgressInput, TargetConstraints,
    TargetInput, VerificationItem, WorkHandoffStatus, WorkItemInput, WorkspaceInput,
};
use rmcp::{handler::server::wrapper::Parameters, tool, tool_router};

#[tool_router(router = workflow_router, vis = "pub(super)")]
impl Server {
    #[tool(
        name = "session_handoff.create",
        annotations(read_only_hint = false),
        description = "Create a structured handoff for another agent. Store intent, decisions, pending work and safe references only. Do not include credentials, environment variables or raw transcripts."
    )]
    fn handoff_create(&self, Parameters(p): Parameters<HandoffCreate>) -> Reply {
        self.call(|db: &mut MemoraService| {
            db.handoff_create(
                HandoffDraft {
                    source_session_id: p.source_session_id,
                    source_agent_id: p.source_agent_id,
                    source_runtime: p.source_runtime,
                    target: TargetConstraints {
                        allowed_agent_ids: p.allowed_agent_ids,
                        required_capabilities: p.required_capabilities,
                    },
                    objective: p.objective,
                    summary: p.summary,
                    decisions: p.decisions,
                    pending_steps: p.pending_steps,
                    blockers: p.blockers,
                    changed_files: p.changed_files,
                    artifact_refs: p.artifact_refs,
                    source_sequence: p.source_sequence,
                    source_checkpoint: p.source_checkpoint,
                    git_branch: p.git_branch,
                    base_commit: p.base_commit,
                    head_commit: p.head_commit,
                    idempotency_key: p.idempotency_key,
                    expires_at: p.expires_at,
                },
                now(),
            )
        })
    }

    #[tool(
        name = "session_handoff.list",
        annotations(read_only_hint = true),
        description = "List project-scoped structured session handoffs."
    )]
    pub(super) fn handoff_list(&self, Parameters(p): Parameters<HandoffList>) -> Reply {
        self.call(|db: &mut MemoraService| {
            let status = p.status.as_deref().map(HandoffStatus::parse).transpose()?;
            db.handoff_list(status, p.limit.unwrap_or(20).min(100), now())
        })
    }

    #[tool(
        name = "session_handoff.get",
        annotations(read_only_hint = true),
        description = "Read one structured session handoff by local id, portable id, or idempotency key."
    )]
    pub(super) fn handoff_get(&self, Parameters(p): Parameters<HandoffId>) -> Reply {
        self.call(|db: &mut MemoraService| db.handoff_get(&p.id, now()))
    }

    #[tool(
        name = "session_handoff.accept",
        annotations(read_only_hint = false),
        description = "Accept a structured session handoff after the successor runtime has independently authenticated and assembled its capabilities. Returns a local resume pack with workspace drift."
    )]
    fn handoff_accept(&self, Parameters(p): Parameters<HandoffAccept>) -> Reply {
        let mut capabilities = p.capabilities;
        if self.code.is_some() && !capabilities.iter().any(|capability| capability == "code") {
            capabilities.push("code".into());
        }
        self.call(|db: &mut MemoraService| {
            db.handoff_accept(
                &p.id,
                &self.actor,
                &p.successor_session_id,
                &capabilities,
                now(),
            )
        })
    }

    #[tool(
        name = "session_handoff.consume",
        annotations(read_only_hint = false),
        description = "Mark an accepted handoff as consumed by the matching successor session."
    )]
    fn handoff_consume(&self, Parameters(p): Parameters<HandoffConsume>) -> Reply {
        self.call(|db: &mut MemoraService| {
            db.handoff_consume(&p.id, &p.successor_session_id, now())
        })
    }

    #[tool(
        name = "session_handoff.cancel",
        annotations(read_only_hint = false),
        description = "Cancel an open or accepted session handoff in the bound project."
    )]
    fn handoff_cancel(&self, Parameters(p): Parameters<HandoffId>) -> Reply {
        self.call(|db: &mut MemoraService| db.handoff_cancel(&p.id, now()))
    }

    #[tool(
        name = "session_handoff.export",
        annotations(read_only_hint = false),
        description = "Export a portable handoff envelope and write refs/memora/handoffs/<id> in the bound Git project."
    )]
    fn handoff_export(&self, Parameters(p): Parameters<HandoffId>) -> Reply {
        self.call(|db: &mut MemoraService| {
            let report = db.handoff_export(&p.id, None, now())?;
            Ok(serde_json::json!({
                "envelope": report.envelope,
                "transfer": report,
            }))
        })
    }

    #[tool(
        name = "session_handoff.import",
        annotations(read_only_hint = false),
        description = "Import a portable handoff envelope JSON object into the bound project. Rejects tampered digests, secrets and unsafe paths."
    )]
    fn handoff_import(&self, Parameters(p): Parameters<HandoffImport>) -> Reply {
        self.call(|db: &mut MemoraService| db.handoff_import_json(&p.envelope.to_string(), now()))
    }

    #[tool(
        name = "session_handoff.pull",
        annotations(read_only_hint = false),
        description = "Fetch refs/memora/handoffs from a Git remote and import the envelopes idempotently."
    )]
    fn handoff_pull(&self, Parameters(p): Parameters<HandoffPull>) -> Reply {
        self.call(|db: &mut MemoraService| {
            db.handoff_pull(
                p.remote.as_deref().unwrap_or("origin"),
                p.id.as_deref(),
                now(),
            )
        })
    }

    #[tool(
        name = "session_handoff.resume",
        annotations(read_only_hint = false),
        description = "Assemble a local resume context pack with workspace drift, handoff intent, conversation continuity and optional Continue On landing."
    )]
    fn handoff_resume(&self, Parameters(p): Parameters<HandoffResume>) -> Reply {
        self.call(|db: &mut MemoraService| {
            let landing = match p.on.as_deref() {
                Some(target) => Some(memora_handoff::LandingRequest {
                    target: memora_handoff::ContinueTarget::parse(target)?,
                    name: p.name.clone(),
                    branch: p.branch.clone(),
                    dirty: memora_handoff::DirtyPolicy::parse(
                        p.dirty.as_deref().unwrap_or("fail"),
                    )?,
                    include_uncommitted: p.include_uncommitted.unwrap_or(false),
                }),
                None => None,
            };
            if p.brief_only.unwrap_or(false) {
                let pack = db.handoff_resume_brief(&p.id, now(), landing)?;
                Ok(serde_json::json!({
                    "handoff_id": pack.handoff.portable_id,
                    "captured_at": pack.handoff.created_at,
                    "workspace_status": pack.workspace.status,
                    "brief": pack.brief,
                    "warnings": pack.context_pack.warnings,
                    "landing": pack.landing,
                }))
            } else {
                Ok(serde_json::to_value(db.handoff_resume_on(
                    &p.id,
                    now(),
                    landing,
                )?)?)
            }
        })
    }

    #[tool(
        name = "session.convert",
        annotations(read_only_hint = false),
        description = "Convert inline native session JSONL into memora.session/v1 or a supported export. Does not accept a filesystem transcript path."
    )]
    fn session_convert(&self, Parameters(p): Parameters<SessionConvert>) -> Reply {
        self.call(|db: &mut MemoraService| {
            let provider =
                memora_session::Provider::parse(p.provider.as_deref().unwrap_or("auto"))?;
            let export =
                memora_session::ExportTarget::parse(p.export.as_deref().unwrap_or("universal"))?;
            db.session_convert(&p.content, provider, p.portable.unwrap_or(true), export)
        })
    }

    #[tool(
        name = "session.continue",
        annotations(read_only_hint = false),
        description = "Continue an inline session on the local checkout, a worktree, or a portable bundle. Does not accept a filesystem transcript path and does not provision a cloud VM."
    )]
    fn session_continue(&self, Parameters(p): Parameters<SessionContinue>) -> Reply {
        self.call(|db: &mut MemoraService| {
            db.continue_on(&memora_runtime::ContinueRequest {
                source: memora_runtime::ContinueSource::Text(p.content),
                provider: memora_session::Provider::parse(p.provider.as_deref().unwrap_or("auto"))?,
                target: memora_handoff::ContinueTarget::parse(p.on.as_deref().unwrap_or("bundle"))?,
                name: p.name,
                branch: p.branch,
                dirty: memora_handoff::DirtyPolicy::parse(p.dirty.as_deref().unwrap_or("fail"))?,
                include_uncommitted: p.include_uncommitted.unwrap_or(false),
            })
        })
    }

    #[tool(
        name = "handoff.prepare",
        annotations(read_only_hint = false),
        description = "Create or attach a WorkItem and freeze its context. historical_validation records prior checks. Optional source_reads seals selected host-read lines when they match the capture commit."
    )]
    fn work_prepare(&self, Parameters(p): Parameters<WorkPrepare>) -> Reply {
        let code_enabled = self.code.is_some();
        let source_session = p.source_session.map(session_input).or_else(|| {
            self.session_id
                .as_deref()
                .map(|native_session_id| bound_session_ref(&self.actor, native_session_id))
        });
        self.call(|db: &mut MemoraService| {
            anyhow::ensure!(
                !p.context_request
                    .as_ref()
                    .is_some_and(|r| r.include_sessions == Some(true)),
                "local session access required"
            );
            db.work_handoff_prepare(
                &self.actor,
                &PrepareRequest {
                    work_item: WorkItemInput {
                        id: p.work_item.id,
                        title: p.work_item.title,
                        goal: p.work_item.goal,
                        acceptance_criteria: p.work_item.acceptance_criteria,
                        external_ref: None,
                    },
                    reason: p.reason,
                    target: p.target.map(|target| TargetInput {
                        agent: target.agent,
                        role: target.role,
                    }),
                    source_session,
                    progress: ProgressInput {
                        completed: p.progress.completed,
                        in_progress: p.progress.in_progress,
                        next_steps: p.progress.next_steps,
                        blockers: p.progress.blockers,
                        open_questions: p.progress.open_questions,
                        failed_approaches: p
                            .progress
                            .failed_approaches
                            .into_iter()
                            .map(|item| FailedApproachInput {
                                approach: item.approach,
                                reason: item.reason,
                            })
                            .collect(),
                    },
                    decisions: p
                        .decisions
                        .into_iter()
                        .map(|decision| DecisionInput {
                            summary: decision.summary,
                            rationale: decision.rationale,
                            memory_ids: decision.memory_ids,
                            evidence_refs: vec![],
                        })
                        .collect(),
                    historical_validation: p
                        .historical_validation
                        .into_iter()
                        .map(|item| HistoricalValidation {
                            name: item.name,
                            reported_outcome: item.reported_outcome,
                            execution_ref: item.execution_ref,
                            source_commit: item.source_commit,
                            input_paths: item.input_paths,
                        })
                        .collect(),
                    source_reads: p
                        .source_reads
                        .into_iter()
                        .map(|read| HistoricalSourceRead {
                            read_ref: read.read_ref,
                            source_commit: read.source_commit,
                            path: read.path,
                            start_line: read.start_line,
                            lines: read.lines,
                        })
                        .collect(),
                    workspace: p.workspace.map(|workspace| WorkspaceInput {
                        branch: workspace.branch,
                        base_commit: workspace.base_commit,
                        working_tree_clean: workspace.working_tree_clean,
                        changed_paths: workspace.changed_paths,
                        capture_source: workspace.capture_source,
                    }),
                    context_request: p.context_request.map(context_input).unwrap_or_default(),
                    idempotency_key: p.idempotency_key,
                    expires_at: p.expires_at,
                },
                code_enabled,
                now(),
            )
        })
    }

    #[tool(
        name = "handoff.get",
        annotations(read_only_hint = true),
        description = "Read WorkItem goal, acceptance criteria, handoff status, participants, version, pack summary, freshness and events."
    )]
    fn work_get(&self, Parameters(p): Parameters<WorkHandoffId>) -> Reply {
        self.call(|db: &mut MemoraService| db.work_handoff_get(&p.handoff_id, now()))
    }

    #[tool(
        name = "handoff.accept",
        annotations(read_only_hint = false),
        description = "Accept a prepared WorkItem handoff as the current MCP actor and take a lease."
    )]
    fn work_accept(&self, Parameters(p): Parameters<WorkAccept>) -> Reply {
        let session = p.target_session.map(session_input).or_else(|| {
            self.session_id
                .as_deref()
                .map(|native_session_id| bound_session_ref(&self.actor, native_session_id))
        });
        self.call(|db: &mut MemoraService| {
            db.work_handoff_accept(
                &self.actor,
                &p.handoff_id,
                p.expected_version,
                session.as_ref(),
                now(),
            )
        })
    }

    #[tool(
        name = "handoff.context",
        annotations(read_only_hint = true),
        description = "Read an immutable Context Pack by section using a server-issued cursor. source_observations returns lines preserved from the capture commit. verification can compare Git inputs for prior checks."
    )]
    fn work_context(&self, Parameters(p): Parameters<WorkContext>) -> Reply {
        self.call(|db: &mut MemoraService| {
            db.agent_handoff_context(
                &p.handoff_id,
                p.section.as_deref(),
                p.cursor.as_deref(),
                p.max_bytes,
                self.code.is_some(),
                now(),
            )
        })
    }

    #[tool(
        name = "handoff.complete",
        annotations(read_only_hint = false),
        description = "Record the successor result and close the handoff without completing the WorkItem."
    )]
    fn work_complete(&self, Parameters(p): Parameters<WorkComplete>) -> Reply {
        self.call(|db: &mut MemoraService| {
            db.work_handoff_complete(
                &self.actor,
                &p.handoff_id,
                p.expected_version,
                &p.outcome,
                HandoffResult {
                    summary: p.result.summary,
                    completed: p.result.completed,
                    remaining: p.result.remaining,
                    blockers: p.result.blockers,
                    evidence_refs: p
                        .result
                        .evidence_refs
                        .into_iter()
                        .map(|item| memora_handoff::EvidenceRef {
                            kind: item.kind,
                            locator: item.locator,
                            source_digest: item.source_digest,
                            provenance: item.provenance.unwrap_or_else(|| "unknown".into()),
                            freshness: item
                                .freshness
                                .as_deref()
                                .map(memora_handoff::EvidenceFreshness::parse)
                                .unwrap_or_default(),
                            relation: item.relation,
                        })
                        .collect(),
                    verification: p
                        .result
                        .verification
                        .into_iter()
                        .map(|item| VerificationItem {
                            name: item.name,
                            status: item.status,
                            execution_ref: item.execution_ref,
                            commit: item.commit,
                        })
                        .collect(),
                    ..Default::default()
                },
                now(),
            )
        })
    }

    #[tool(
        name = "handoff.list",
        annotations(read_only_hint = true),
        description = "List WorkItem handoffs newest first. Use id as handoff_id for handoff.get."
    )]
    fn work_list(&self, Parameters(p): Parameters<WorkList>) -> Reply {
        self.call(|db: &mut MemoraService| {
            let status = p
                .status
                .as_deref()
                .map(WorkHandoffStatus::parse)
                .transpose()?;
            db.work_handoff_list(
                status,
                p.work_item_id.as_deref(),
                p.limit.unwrap_or(20).min(100),
                now(),
            )
        })
    }

    #[tool(
        name = "handoff.reject",
        annotations(read_only_hint = false),
        description = "Reject a prepared handoff as the target actor."
    )]
    fn work_reject(&self, Parameters(p): Parameters<WorkVersioned>) -> Reply {
        self.call(|db: &mut MemoraService| {
            db.work_handoff_reject(
                &self.actor,
                &p.handoff_id,
                p.expected_version,
                p.reason.as_deref(),
                now(),
            )
        })
    }

    #[tool(
        name = "handoff.cancel",
        annotations(read_only_hint = false),
        description = "Cancel a prepared or accepted WorkItem handoff."
    )]
    fn work_cancel(&self, Parameters(p): Parameters<WorkVersioned>) -> Reply {
        self.call(|db: &mut MemoraService| {
            db.work_handoff_cancel(&self.actor, &p.handoff_id, p.expected_version, now())
        })
    }

    #[tool(
        name = "handoff.refresh",
        annotations(read_only_hint = false),
        description = "Assemble a new immutable Context Pack and keep the previous snapshot."
    )]
    fn work_refresh(&self, Parameters(p): Parameters<WorkVersioned>) -> Reply {
        let code_enabled = self.code.is_some();
        self.call(|db: &mut MemoraService| {
            db.work_handoff_refresh(
                &self.actor,
                &p.handoff_id,
                p.expected_version,
                code_enabled,
                now(),
            )
        })
    }

    #[tool(
        name = "handoff.renew",
        annotations(read_only_hint = false),
        description = "Renew the accepted handoff lease as the current owner."
    )]
    fn work_renew(&self, Parameters(p): Parameters<WorkVersioned>) -> Reply {
        self.call(|db: &mut MemoraService| {
            db.work_handoff_renew(&self.actor, &p.handoff_id, p.expected_version, now())
        })
    }

    #[tool(
        name = "handoff.recover",
        annotations(read_only_hint = false),
        description = "Recover a handoff after lease expiry so another actor can reclaim it."
    )]
    fn work_recover(&self, Parameters(p): Parameters<WorkHandoffId>) -> Reply {
        self.call(|db: &mut MemoraService| {
            db.work_handoff_recover(&self.actor, &p.handoff_id, now())
        })
    }

    #[tool(
        name = "checkpoint.list",
        annotations(read_only_hint = true),
        description = "List native work checkpoints for the bound project. Returns intent, review status and source without local paths."
    )]
    pub(super) fn checkpoint_list(&self, Parameters(p): Parameters<CheckpointList>) -> Reply {
        self.call(|db: &mut MemoraService| {
            let mut items = db.checkpoint_list(p.limit.unwrap_or(20).min(100))?;
            for item in &mut items {
                item.project.clear();
                item.cwd = None;
            }
            Ok(items)
        })
    }

    #[tool(
        name = "checkpoint.show",
        annotations(read_only_hint = true),
        description = "Show one checkpoint graph: intent, session slices, changes, validations, commits and pull requests. Omits local evidence paths."
    )]
    pub(super) fn checkpoint_show(&self, Parameters(p): Parameters<CheckpointId>) -> Reply {
        self.call(|db: &mut MemoraService| db.checkpoint_show_mcp(&p.id))
    }

    #[tool(
        name = "checkpoint.correlate",
        annotations(read_only_hint = false),
        description = "Correlate recent Git commits with checkpoints and imported sessions. Writes proposed links only; heuristic matches are never auto-confirmed."
    )]
    fn checkpoint_correlate(&self, Parameters(p): Parameters<CheckpointCorrelate>) -> Reply {
        self.call(|db: &mut MemoraService| {
            db.checkpoint_correlate(
                p.range.as_deref(),
                p.limit.unwrap_or(32).min(100),
                &self.actor,
                now(),
            )
        })
    }

    #[tool(
        name = "checkpoint.for_commit",
        annotations(read_only_hint = true),
        description = "Find checkpoint graphs linked to a commit SHA."
    )]
    pub(super) fn checkpoint_for_commit(
        &self,
        Parameters(p): Parameters<CheckpointCommitQuery>,
    ) -> Reply {
        self.call(|db: &mut MemoraService| {
            Ok(db
                .checkpoint_for_commit(&p.sha)?
                .into_iter()
                .map(crate::handoff::redact_mcp)
                .collect::<Vec<_>>())
        })
    }

    #[tool(
        name = "checkpoint.for_pr",
        annotations(read_only_hint = true),
        description = "Find checkpoint graphs linked to a pull request number."
    )]
    pub(super) fn checkpoint_for_pr(&self, Parameters(p): Parameters<CheckpointPrQuery>) -> Reply {
        self.call(|db: &mut MemoraService| {
            Ok(db
                .checkpoint_for_pr(p.number)?
                .into_iter()
                .map(crate::handoff::redact_mcp)
                .collect::<Vec<_>>())
        })
    }

    #[tool(
        name = "checkpoint.for_symbol",
        annotations(read_only_hint = true),
        description = "Find checkpoint graphs that changed a symbol name or stable_id."
    )]
    pub(super) fn checkpoint_for_symbol(
        &self,
        Parameters(p): Parameters<CheckpointSymbolQuery>,
    ) -> Reply {
        self.call(|db: &mut MemoraService| {
            Ok(db
                .checkpoint_for_symbol(&p.symbol)?
                .into_iter()
                .map(crate::handoff::redact_mcp)
                .collect::<Vec<_>>())
        })
    }

    #[tool(
        name = "checkpoint.record",
        annotations(read_only_hint = false),
        description = "Record a proposed native checkpoint from intent, sessions, files, commits and pull requests. Review is required before confirmation."
    )]
    fn checkpoint_record(&self, Parameters(p): Parameters<CheckpointRecord>) -> Reply {
        self.call(|db: &mut MemoraService| {
            let view = db.checkpoint_create(
                crate::runtime::CheckpointCreate {
                    id: p.id,
                    intent: p.intent,
                    work_item_id: p.work_item_id,
                    sessions: p.sessions,
                    files: p.files,
                    commits: p.commits,
                    pull_requests: p.pull_requests,
                    validations: p.validations,
                    prompt: p.prompt,
                    started_at: p.started_at,
                    ended_at: p.ended_at,
                    ..Default::default()
                },
                &self.actor,
                now(),
            )?;
            Ok(crate::handoff::redact_mcp(view))
        })
    }

    #[tool(
        name = "checkpoint.export",
        annotations(read_only_hint = false),
        description = "Export a portable evidence packet of confirmed checkpoints. Proposed checkpoints require include_proposed. Rejected checkpoints, local paths and raw transcripts are omitted."
    )]
    fn checkpoint_export(&self, Parameters(p): Parameters<CheckpointExport>) -> Reply {
        self.call(|db: &mut MemoraService| {
            let exported = db.checkpoint_export(
                crate::runtime::CheckpointExport {
                    id: p.id,
                    commit: p.commit,
                    pr: p.pr,
                    branch: p.branch,
                    limit: p.limit.unwrap_or(20),
                    include_proposed: p.include_proposed,
                    format: p.format.unwrap_or_else(|| "json".into()),
                },
                now(),
            )?;
            if exported.format == "markdown" {
                Ok(serde_json::json!({
                    "schema_version": crate::handoff::PACKET_SCHEMA,
                    "format": "markdown",
                    "markdown": exported.markdown.unwrap_or_default(),
                }))
            } else {
                Ok(serde_json::to_value(exported.packet)?)
            }
        })
    }
}
