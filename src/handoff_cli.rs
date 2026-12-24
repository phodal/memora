use super::*;

#[derive(Subcommand)]
pub(super) enum HandoffCmd {
    /// Create a project-scoped handoff from the current session.
    Create(Box<HandoffCreate>),
    /// List handoffs in the bound project.
    List {
        #[arg(long)]
        status: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Show one handoff by local id, portable id, or idempotency key.
    Show { id: String },
    /// Export a portable envelope and write the Git handoff ref.
    Export {
        id: String,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Import a `.memora-handoff.json` envelope.
    Import { path: PathBuf },
    /// Push a handoff Git ref to a remote.
    Push {
        id: String,
        #[arg(long, default_value = "origin")]
        remote: String,
    },
    /// Fetch handoff Git refs and import them idempotently.
    Pull {
        #[arg(long)]
        id: Option<String>,
        #[arg(long, default_value = "origin")]
        remote: String,
    },
    /// Accept a handoff and return the local resume pack.
    Accept {
        id: String,
        #[arg(long, default_value = "local")]
        actor: String,
        #[arg(long)]
        session: String,
        #[arg(long = "capability")]
        capabilities: Vec<String>,
    },
    /// Mark an accepted handoff as consumed.
    Consume {
        id: String,
        #[arg(long)]
        session: String,
    },
    /// Cancel an open or accepted handoff.
    Cancel { id: String },
    /// Assemble a local resume context pack without changing status.
    Resume {
        id: String,
        /// Land the workspace before resume: local, worktree, or bundle.
        #[arg(long)]
        on: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long, default_value = "fail")]
        dirty: String,
        #[arg(long)]
        include_uncommitted: bool,
    },
    /// Prepare a WorkItem handoff and persist an immutable Context Pack.
    Prepare {
        #[arg(long)]
        title: String,
        #[arg(long)]
        goal: String,
        #[arg(long, default_value = "agent_switch")]
        reason: String,
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
        #[arg(long, default_value = "local")]
        actor: String,
    },
    /// Show a WorkItem handoff by id.
    Get { id: String },
    /// Accept a prepared WorkItem handoff.
    Claim {
        id: String,
        #[arg(long)]
        version: i64,
        #[arg(long, default_value = "local")]
        actor: String,
    },
    /// Read a persisted Context Pack section.
    Context {
        id: String,
        #[arg(long, default_value = "all")]
        section: String,
        /// Server-issued cursor returned by a previous page.
        #[arg(long)]
        cursor: Option<String>,
        /// Maximum UTF-8 bytes to return in this page.
        #[arg(long)]
        max_bytes: Option<usize>,
    },
    /// Complete an accepted WorkItem handoff without closing the WorkItem.
    Complete {
        id: String,
        #[arg(long)]
        version: i64,
        #[arg(long, default_value = "continued")]
        outcome: String,
        #[arg(long)]
        summary: String,
        #[arg(long, default_value = "local")]
        actor: String,
    },
    /// Reject a prepared WorkItem handoff.
    Reject {
        id: String,
        #[arg(long)]
        version: i64,
        #[arg(long, default_value = "local")]
        actor: String,
    },
    /// Refresh a WorkItem handoff Context Pack.
    Refresh {
        id: String,
        #[arg(long)]
        version: i64,
        #[arg(long, default_value = "local")]
        actor: String,
    },
    /// Renew the accepted WorkItem handoff lease.
    Renew {
        id: String,
        #[arg(long)]
        version: i64,
        #[arg(long, default_value = "local")]
        actor: String,
    },
    /// Recover a WorkItem handoff after lease expiry.
    Recover {
        id: String,
        #[arg(long, default_value = "local")]
        actor: String,
    },
    /// Optional iroh P2P handoff and collaborative session commands.
    #[cfg(feature = "p2p")]
    P2p {
        #[command(subcommand)]
        action: p2p_cli::P2pCmd,
    },
}

#[derive(clap::Args)]
pub(super) struct HandoffCreate {
    #[arg(long)]
    source_session_id: String,
    #[arg(long)]
    source_agent_id: String,
    #[arg(long)]
    source_runtime: Option<String>,
    #[arg(long)]
    objective: String,
    #[arg(long)]
    summary: String,
    #[arg(long = "decision")]
    decisions: Vec<String>,
    #[arg(long = "pending")]
    pending_steps: Vec<String>,
    #[arg(long = "blocker")]
    blockers: Vec<String>,
    #[arg(long = "file")]
    changed_files: Vec<String>,
    #[arg(long = "artifact")]
    artifact_refs: Vec<String>,
    #[arg(long = "allow-agent")]
    allowed_agent_ids: Vec<String>,
    #[arg(long = "require-capability")]
    required_capabilities: Vec<String>,
    #[arg(long, default_value_t = 0)]
    source_sequence: i64,
    #[arg(long)]
    source_checkpoint: Option<String>,
    #[arg(long)]
    git_branch: Option<String>,
    #[arg(long)]
    base_commit: Option<String>,
    #[arg(long)]
    head_commit: Option<String>,
    #[arg(long)]
    idempotency_key: Option<String>,
    #[arg(long)]
    expires_at: Option<i64>,
}
fn parse_handoff_status(value: &str) -> Result<memora::handoff::HandoffStatus> {
    memora::handoff::HandoffStatus::parse(value)
}
pub(super) fn run(service: &mut MemoraService, action: HandoffCmd, t: i64) -> Result<()> {
    match action {
        HandoffCmd::Create(create) => {
            let HandoffCreate {
                source_session_id,
                source_agent_id,
                source_runtime,
                objective,
                summary,
                decisions,
                pending_steps,
                blockers,
                changed_files,
                artifact_refs,
                allowed_agent_ids,
                required_capabilities,
                source_sequence,
                source_checkpoint,
                git_branch,
                base_commit,
                head_commit,
                idempotency_key,
                expires_at,
            } = *create;
            output(service.handoff_create(
                memora::handoff::HandoffDraft {
                    source_session_id,
                    source_agent_id,
                    source_runtime,
                    target: memora::handoff::TargetConstraints {
                        allowed_agent_ids,
                        required_capabilities,
                    },
                    objective,
                    summary,
                    decisions,
                    pending_steps,
                    blockers,
                    changed_files,
                    artifact_refs,
                    source_sequence,
                    source_checkpoint,
                    git_branch,
                    base_commit,
                    head_commit,
                    idempotency_key,
                    expires_at,
                },
                t,
            )?)
        }
        HandoffCmd::List { status, limit } => {
            let status = status.as_deref().map(parse_handoff_status).transpose()?;
            output(service.handoff_list(status, limit.min(100), t)?)
        }
        HandoffCmd::Show { id } => output(service.handoff_get(&id, t)?),
        HandoffCmd::Export { id, out } => output(service.handoff_export(&id, out.as_deref(), t)?),
        HandoffCmd::Import { path } => output(service.handoff_import_file(&path, t)?),
        HandoffCmd::Push { id, remote } => output(service.handoff_push(&id, &remote, t)?),
        HandoffCmd::Pull { id, remote } => {
            output(service.handoff_pull(&remote, id.as_deref(), t)?)
        }
        HandoffCmd::Accept {
            id,
            actor,
            session,
            capabilities,
        } => output(service.handoff_accept(&id, &actor, &session, &capabilities, t)?),
        HandoffCmd::Consume { id, session } => output(service.handoff_consume(&id, &session, t)?),
        HandoffCmd::Cancel { id } => output(service.handoff_cancel(&id, t)?),
        HandoffCmd::Resume {
            id,
            on,
            name,
            branch,
            dirty,
            include_uncommitted,
        } => {
            let landing = match on {
                Some(target) => Some(memora::handoff::LandingRequest {
                    target: memora::handoff::ContinueTarget::parse(&target)?,
                    name,
                    branch,
                    dirty: memora::handoff::DirtyPolicy::parse(&dirty)?,
                    include_uncommitted,
                }),
                None => None,
            };
            output(service.handoff_resume_on(&id, t, landing)?)
        }
        HandoffCmd::Prepare {
            title,
            goal,
            reason,
            target,
            query,
            idempotency_key,
            actor,
        } => output(service.work_handoff_prepare(
            &actor,
            &memora::handoff::PrepareRequest {
                work_item: memora::handoff::WorkItemInput {
                    title: Some(title),
                    goal: Some(goal),
                    ..Default::default()
                },
                reason,
                target: target.map(|agent| memora::handoff::TargetInput {
                    agent: Some(agent),
                    role: None,
                }),
                context_request: memora::handoff::ContextRequestInput {
                    query,
                    include_memory: true,
                    ..Default::default()
                },
                idempotency_key,
                ..Default::default()
            },
            false,
            t,
        )?),
        HandoffCmd::Get { id } => output(service.work_handoff_get(&id, t)?),
        HandoffCmd::Claim { id, version, actor } => {
            output(service.work_handoff_accept(&actor, &id, version, None, t)?)
        }
        HandoffCmd::Context {
            id,
            section,
            cursor,
            max_bytes,
        } => output(service.work_handoff_context(
            &id,
            Some(&section),
            cursor.as_deref(),
            max_bytes,
            t,
        )?),
        HandoffCmd::Complete {
            id,
            version,
            outcome,
            summary,
            actor,
        } => output(service.work_handoff_complete(
            &actor,
            &id,
            version,
            &outcome,
            memora::handoff::HandoffResult {
                summary,
                ..Default::default()
            },
            t,
        )?),
        HandoffCmd::Reject { id, version, actor } => {
            output(service.work_handoff_reject(&actor, &id, version, None, t)?)
        }
        HandoffCmd::Refresh { id, version, actor } => {
            output(service.work_handoff_refresh(&actor, &id, version, false, t)?)
        }
        HandoffCmd::Renew { id, version, actor } => {
            output(service.work_handoff_renew(&actor, &id, version, t)?)
        }
        HandoffCmd::Recover { id, actor } => output(service.work_handoff_recover(&actor, &id, t)?),
        #[cfg(feature = "p2p")]
        HandoffCmd::P2p { action } => p2p_cli::run(service, action, t),
    }
}
