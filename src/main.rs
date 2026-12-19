use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use memora::mcp;
use memora::{Kind, MemoraService, Proposal, Review, State};

#[derive(Clone, Copy, clap::ValueEnum)]
enum KindArg {
    Episodic,
    Semantic,
    Procedural,
    Decision,
    Preference,
    Constraint,
    ClosedNegative,
}

impl From<KindArg> for Kind {
    fn from(value: KindArg) -> Self {
        match value {
            KindArg::Episodic => Self::Episodic,
            KindArg::Semantic => Self::Semantic,
            KindArg::Procedural => Self::Procedural,
            KindArg::Decision => Self::Decision,
            KindArg::Preference => Self::Preference,
            KindArg::Constraint => Self::Constraint,
            KindArg::ClosedNegative => Self::ClosedNegative,
        }
    }
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum ReviewArg {
    Approve,
    Reject,
    Revoke,
    Reopen,
}

impl From<ReviewArg> for Review {
    fn from(value: ReviewArg) -> Self {
        match value {
            ReviewArg::Approve => Self::Approve,
            ReviewArg::Reject => Self::Reject,
            ReviewArg::Revoke => Self::Revoke,
            ReviewArg::Reopen => Self::Reopen,
        }
    }
}
use std::{
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, clap::ValueEnum)]
enum RerankMode {
    Always,
    Auto,
    /// Local Laya Code R2 over the first 12 candidates.
    Laya,
    /// R2 with one adaptive graph expansion.
    Gar,
    /// Fuse Chinese and local English retrieval without a hosted model.
    #[cfg(feature = "jev")]
    Bilingual,
    /// Send uncertain queries and code excerpts to TypeSafe for Noul scoring.
    #[cfg(feature = "jev")]
    Jev,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum ProfileArg {
    Full,
    Fast,
    #[value(name = "syntax-only")]
    SyntaxOnly,
}

impl From<ProfileArg> for memora::code::IndexProfile {
    fn from(value: ProfileArg) -> Self {
        match value {
            ProfileArg::Full => Self::Full,
            ProfileArg::Fast => Self::Fast,
            ProfileArg::SyntaxOnly => Self::SyntaxOnly,
        }
    }
}

#[derive(Parser)]
#[command(
    version,
    about = "A local, project-bound memory center for coding agents"
)]
struct Args {
    #[arg(long)]
    project: Option<PathBuf>,
    #[arg(long)]
    db: Option<PathBuf>,
    #[arg(long)]
    home: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum CodeGraph {
    /// Look up a definition by name.
    Def {
        symbol: String,
        #[arg(long)]
        file: Option<String>,
        /// Read a committed Git revision instead of the working tree.
        #[arg(long)]
        head: Option<String>,
    },
    /// Explain a symbol with its callers and callees.
    Explain {
        symbol: String,
        #[arg(long)]
        file: Option<String>,
        /// Read a committed Git revision instead of the working tree.
        #[arg(long)]
        head: Option<String>,
    },
    /// List callers or callees of one symbol.
    Neighbors {
        symbol: String,
        #[arg(long)]
        file: Option<String>,
        #[arg(long, default_value = "CALLS")]
        relation: String,
        #[arg(long, default_value = "both")]
        direction: String,
        #[arg(long, default_value_t = 1)]
        depth: usize,
        /// Read a committed Git revision instead of the working tree.
        #[arg(long)]
        head: Option<String>,
    },
    /// Blast radius for changing one symbol.
    Impact {
        symbol: String,
        #[arg(long)]
        file: Option<String>,
        #[arg(long, default_value_t = 2)]
        depth: usize,
        /// Read a committed Git revision instead of the working tree.
        #[arg(long)]
        head: Option<String>,
    },
    /// Entity-level semantic diff for a commit against its first parent.
    Commit { rev: String },
    /// Entity-level semantic diff between two refs.
    Diff {
        #[arg(long)]
        base: String,
        #[arg(long)]
        head: String,
    },
    /// Export the working-tree graph as NDJSON.
    Snapshot {
        /// Read a committed Git revision instead of the working tree.
        #[arg(long)]
        head: Option<String>,
        #[arg(long, value_enum, default_value = "full")]
        profile: ProfileArg,
    },
    /// Export symbol records as NDJSON.
    Symbols {
        #[arg(long)]
        file: Option<String>,
        /// Read a committed Git revision instead of the working tree.
        #[arg(long)]
        head: Option<String>,
        #[arg(long, value_enum, default_value = "full")]
        profile: ProfileArg,
    },
    /// Export relation records as NDJSON.
    Edges {
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        relation: Option<String>,
        /// Read a committed Git revision instead of the working tree.
        #[arg(long)]
        head: Option<String>,
        #[arg(long, value_enum, default_value = "full")]
        profile: ProfileArg,
    },
    /// Report working-tree index coverage.
    Health,
    /// Report supported languages, relations, and graph features.
    Capabilities,
    /// Chronological semantic history for one symbol.
    History { symbol: String },
}

#[derive(Subcommand)]
enum Command {
    /// List source paths without persisting their contents.
    Discover {
        #[arg(long)]
        archives: bool,
    },
    /// Import local history. All new items start pending.
    Scan {
        #[arg(long)]
        archives: bool,
    },
    /// Repeat scans in the foreground until stopped.
    Watch {
        #[arg(long,default_value_t=60,value_parser=clap::value_parser!(u64).range(1..))]
        seconds: u64,
        #[arg(long)]
        archives: bool,
    },
    /// Show live source and distinct memory counts by agent.
    Sources,
    /// Index tracked source files in the current Git working tree.
    CodeIndex {
        /// Also compute vectors with the configured local embedding model.
        #[arg(long)]
        embed: bool,
    },
    /// Inspect incoming and outgoing imports for a project-relative file.
    CodeDeps {
        path: String,
    },
    /// Find definitions, call sites and optional local conversation evidence.
    /// Graph verbs live under the same command: `memora code def|explain|neighbors|impact|commit|diff|snapshot|symbols|edges|health|capabilities`.
    Code {
        query: Option<String>,
        #[arg(long, default_value_t = 8)]
        limit: usize,
        /// Search local conversations as well, including unreviewed messages.
        #[arg(long)]
        history: bool,
        /// Disable code vector search.
        #[arg(long)]
        lexical: bool,
        /// Experimental. Wait up to 600 ms for up to 16 body vectors from the active workbench.
        #[arg(long, conflicts_with_all = ["lexical", "rerank", "rerank_full"])]
        refine: bool,
        /// Disable call and reverse import expansion while keeping caller and callee links.
        #[arg(long)]
        no_expand: bool,
        /// Include extractive purpose summaries and experimental module-based query expansion.
        #[arg(long)]
        modules: bool,
        /// Rerank with local chat (default), Laya Code R2 or graph-assisted R2.
        /// `--rerank=auto` skips the model for a clear semantic winner. A graph-supported
        /// first result can still be kept without a chat call.
        #[arg(long, value_enum, num_args=0..=1, require_equals=true, default_missing_value="always", conflicts_with_all=["lexical", "rerank_full", "refine"])]
        rerank: Option<RerankMode>,
        /// Compare full excerpts even when the graph suggests an answer.
        #[arg(long, conflicts_with_all = ["lexical", "rerank", "refine"])]
        rerank_full: bool,
        #[command(subcommand)]
        graph: Option<CodeGraph>,
    },
    /// Local inspection includes historical and pending records.
    Search {
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
        #[arg(long)]
        active: bool,
    },
    /// Search imported conversation messages locally, including unapproved history.
    Sessions {
        #[arg(default_value = "")]
        query: String,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: u32,
        #[arg(long, default_value_t = 0)]
        offset: u32,
    },
    /// Inspect a local session search occurrence, with nearby and closing messages.
    Session {
        occurrence: i64,
        #[arg(long, default_value_t = 3)]
        before: usize,
        #[arg(long, default_value_t = 4)]
        after: usize,
    },
    Inbox {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    Recall {
        task: String,
        #[arg(long, default_value_t = 4096)]
        budget: usize,
        #[arg(long = "file")]
        files: Vec<String>,
        #[arg(long = "symbol")]
        symbols: Vec<String>,
        /// Include ranking signals and reasons for exclusions (local only).
        #[arg(long)]
        trace: bool,
    },
    Explain {
        id: i64,
    },
    Store {
        content: String,
        #[arg(long, value_enum, default_value = "semantic")]
        kind: KindArg,
        #[arg(long)]
        topic: Option<String>,
        #[arg(long)]
        replaces: Option<i64>,
        #[arg(long)]
        valid_until: Option<i64>,
    },
    Review {
        id: i64,
        action: ReviewArg,
    },
    /// Propose a concise summary grounded in one or more imported observations.
    Distill {
        content: String,
        #[arg(required = true)]
        observations: Vec<i64>,
        #[arg(long, value_enum, default_value = "procedural")]
        kind: KindArg,
    },
    /// Propose a brief from imported evidence with a local llama.cpp model.
    Consolidate {
        /// Override the local chat port saved in the workbench (default 18884).
        #[arg(long)]
        port: Option<u16>,
    },
    /// Index active memories and current suggestions on local Qwen3. Include raw observations only on request.
    Embed {
        /// Also build English search translations of current summaries on the configured chat port.
        #[arg(long)]
        english: bool,
        #[arg(long)]
        history: bool,
    },
    Reindex,
    /// Open Review Inbox and Context Lab on loopback.
    #[cfg(feature = "web")]
    Web {
        #[arg(long, default_value_t = 0)]
        port: u16,
    },
    /// Serve project-scoped MCP over stdio. No scan or approval tools.
    Mcp {
        #[arg(long, default_value = "mcp")]
        agent: String,
        /// Allow this client to search source excerpts in the selected Git project.
        #[arg(long)]
        code: bool,
    },
    /// Build, query, inspect, or review Domain IR, or assemble a task Context Pack.
    Knowledge {
        #[command(subcommand)]
        command: KnowledgeCmd,
    },
    /// Assemble a task-driven Context Pack from Domain IR, memory, and code.
    ContextPack {
        query: String,
        #[arg(long, default_value = "auto")]
        mode: String,
        #[arg(long, default_value_t = 8192)]
        budget: usize,
        #[arg(long)]
        candidates: bool,
    },
    /// Create, transfer and resume structured session handoffs.
    Handoff {
        #[command(subcommand)]
        action: Box<HandoffCmd>,
    },
    /// Convert a native agent transcript into the universal session JSONL.
    SessionConvert {
        /// Native or universal session JSONL path.
        from: PathBuf,
        #[arg(long, default_value = "auto")]
        provider: String,
        #[arg(long, default_value = "universal")]
        to: String,
        /// Drop absolute workspace paths from the converted session.
        #[arg(long)]
        portable: bool,
    },
    /// Continue a conversation on this checkout, a worktree, or a portable bundle.
    Continue {
        /// Native or universal session JSONL path.
        #[arg(long)]
        from: PathBuf,
        #[arg(long, default_value = "auto")]
        provider: String,
        /// local, worktree, or bundle. cloud is accepted as bundle.
        #[arg(long, default_value = "local")]
        on: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        branch: Option<String>,
        /// fail, stash, or keep when a local checkout is dirty.
        #[arg(long, default_value = "fail")]
        dirty: String,
        /// Copy uncommitted changes into a new worktree.
        #[arg(long)]
        include_uncommitted: bool,
    },
    /// Record, correlate and review native work checkpoints.
    Checkpoint {
        #[command(subcommand)]
        action: CheckpointCmd,
    },
    /// Verify evidence hashes, code loci, and store integrity.
    Verify,
    /// Bind an optional code locus to a memory record.
    Locus {
        id: i64,
        #[arg(long)]
        path: String,
        #[arg(long)]
        stable_id: Option<String>,
        #[arg(long)]
        symbol: Option<String>,
        #[arg(long)]
        body_hash: Option<String>,
        #[arg(long)]
        file_digest: Option<String>,
        #[arg(long)]
        signature: Option<String>,
    },
    /// Silent harness hooks for coding agents.
    Hook {
        #[command(subcommand)]
        action: HookCmd,
    },
}

#[derive(Subcommand)]
enum HookCmd {
    /// Return approved memories relevant to an upcoming edit.
    PreEdit,
    /// Return approved failure-related memories after a command fails.
    PostFailure,
}

#[derive(Subcommand)]
enum KnowledgeCmd {
    /// Preview indexed Rust operation facts and domain candidates. Only --stage writes model proposals.
    Discover {
        /// Project-relative directory or file. Defaults to the whole project.
        #[arg(long, default_value = "")]
        scope: String,
        /// Opt into local model inference over extracted facts only.
        #[arg(long)]
        llm_port: Option<u16>,
        #[arg(long, requires = "llm_port", default_value = "")]
        model: String,
        /// Maximum model calls. Static output always covers the entire scope.
        #[arg(long, default_value_t = 5)]
        limit: usize,
        #[arg(long, requires = "llm_port")]
        stage: bool,
    },
    /// Extract Domain IR from docs, crates, memories, and indexed symbols.
    Build,
    /// Search eligible Domain IR nodes.
    Query {
        query: String,
        #[arg(long, default_value_t = 12)]
        limit: usize,
        #[arg(long)]
        candidates: bool,
    },
    /// Inspect one node or relation with provenance and review history.
    Inspect { id: String },
    /// Expand typed relations from one node.
    Expand {
        id: String,
        #[arg(long, default_value = "auto")]
        mode: String,
        #[arg(long)]
        candidates: bool,
    },
    /// Review a node or relation. Local only.
    Review { id: String, action: String },
}

#[derive(Subcommand)]
enum CheckpointCmd {
    /// Create a native checkpoint from intent, sessions, files, commits and PRs.
    Create {
        intent: String,
        #[arg(long)]
        work_item: Option<String>,
        #[arg(long = "session")]
        sessions: Vec<String>,
        #[arg(long = "commit")]
        commits: Vec<String>,
        #[arg(long = "pr")]
        pull_requests: Vec<i64>,
        #[arg(long = "validation")]
        validations: Vec<String>,
        #[arg(long = "file")]
        files: Vec<String>,
        #[arg(long)]
        prompt: Option<String>,
        #[arg(long)]
        started: Option<i64>,
        #[arg(long)]
        ended: Option<i64>,
    },
    /// Correlate recent commits with checkpoints and imported sessions.
    Correlate {
        #[arg(long)]
        range: Option<String>,
        #[arg(long, default_value_t = 32)]
        limit: usize,
    },
    /// List native checkpoints in the bound project.
    List {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Show one checkpoint graph.
    Show { id: String },
    /// Find checkpoints linked to a commit SHA.
    ForCommit { sha: String },
    /// Find checkpoints linked to a pull request number.
    ForPr { number: i64 },
    /// Find checkpoints that changed a symbol.
    ForSymbol { symbol: String },
    /// Confirm or reject a proposed checkpoint and its links.
    Review {
        id: String,
        #[arg(long, conflicts_with = "reject")]
        approve: bool,
        #[arg(long, conflicts_with = "approve")]
        reject: bool,
    },
    /// Import Entire checkpoints from local Git refs without writing Git objects.
    ImportEntire,
    /// Print a Memora-Checkpoint trailer for opt-in commit hooks.
    Trailer { id: String },
}

#[derive(Subcommand)]
enum HandoffCmd {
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
    Resume { id: String },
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
}

#[derive(clap::Args)]
struct HandoffCreate {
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
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}
fn output(data: impl serde::Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(&data)?);
    Ok(())
}
fn main() -> Result<()> {
    let args = Args::parse();
    let home = args.home.or_else(std::env::home_dir).context("no home")?;
    let db = if let Some(path) = args.db {
        path
    } else {
        memora::default_database(&home)?
    };
    #[cfg(feature = "web")]
    if let Command::Web { port } = args.command {
        let app = memora::web::Workbench::open(db, home, args.project, port)?;
        println!("{}", app.url());
        let models = app.models.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                #[cfg(unix)]
                {
                    let mut term =
                        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                            .unwrap();
                    tokio::select! {_=term.recv()=>(),_=tokio::signal::ctrl_c()=>()}
                }
                #[cfg(not(unix))]
                let _ = tokio::signal::ctrl_c().await;
            });
            models.lock().unwrap().stop_all();
            std::process::exit(0);
        });
        app.run();
        return Ok(());
    }
    if let Command::Hook { action } = &args.command {
        let stdin = memora::runtime::read_hook_stdin();
        let project = args.project.clone().unwrap_or_else(|| PathBuf::from("."));
        if let Ok(service) = MemoraService::open(&db, project) {
            let output_hook = match action {
                HookCmd::PreEdit => service.hook_pre_edit(&stdin, now()),
                HookCmd::PostFailure => service.hook_post_failure(&stdin, now()),
            };
            if !output_hook.text.is_empty() {
                println!("{}", output_hook.text);
            }
        }
        return Ok(());
    }
    let mut service = MemoraService::open(&db, args.project.unwrap_or_else(|| PathBuf::from(".")))?;
    let t = now();
    match args.command {
        Command::Discover { archives } => output(service.discover(&home, archives)),
        Command::Scan { archives } => {
            let report = service.scan(&home, archives, t)?;
            output(&report)?;
            ensure!(
                report.errors.is_empty(),
                "some sources failed, see scan report"
            );
            Ok(())
        }
        Command::Watch { seconds, archives } => loop {
            output(service.scan(&home, archives, now())?)?;
            std::thread::sleep(Duration::from_secs(seconds));
        },
        Command::CodeDeps { path } => output(service.engine().code_index().dependencies(&path)?),
        Command::CodeIndex { embed } => {
            let engine = service.engine();
            let index = engine.code_index();
            let mut report = index.refresh()?;
            if embed {
                report.embedded = index.embed()?;
            }
            output(report)
        }
        Command::Code {
            query,
            limit,
            history,
            lexical,
            refine,
            no_expand,
            modules,
            rerank,
            rerank_full,
            graph,
        } => {
            if let Some(graph) = graph {
                return match graph {
                    CodeGraph::Def { symbol, file, head } => {
                        let result = match head {
                            Some(revision) => {
                                service.code_def_head(&revision, &symbol, file.as_deref())?
                            }
                            None => service.code_def(&symbol, file.as_deref())?,
                        };
                        output(result)
                    }
                    CodeGraph::Explain { symbol, file, head } => {
                        let result = match head {
                            Some(revision) => {
                                service.code_explain_head(&revision, &symbol, file.as_deref())?
                            }
                            None => service.code_explain(&symbol, file.as_deref())?,
                        };
                        output(result)
                    }
                    CodeGraph::Neighbors {
                        symbol,
                        file,
                        relation,
                        direction,
                        depth,
                        head,
                    } => {
                        let result = match head {
                            Some(revision) => service.code_neighbors_head(
                                &revision,
                                &symbol,
                                file.as_deref(),
                                &relation,
                                &direction,
                                depth,
                            )?,
                            None => service.code_neighbors(
                                &symbol,
                                file.as_deref(),
                                &relation,
                                &direction,
                                depth,
                            )?,
                        };
                        output(result)
                    }
                    CodeGraph::Impact {
                        symbol,
                        file,
                        depth,
                        head,
                    } => {
                        let result = match head {
                            Some(revision) => service.code_impact_head(
                                &revision,
                                &symbol,
                                file.as_deref(),
                                depth,
                            )?,
                            None => service.code_impact(&symbol, file.as_deref(), depth)?,
                        };
                        output(result)
                    }
                    CodeGraph::Commit { rev } => output(service.code_commit(&rev)?),
                    CodeGraph::Diff { base, head } => output(service.code_diff(&base, &head)?),
                    CodeGraph::Snapshot { head, profile } => {
                        let profile = profile.into();
                        let snapshot = match head {
                            Some(revision) => {
                                service.code_snapshot_head_profile(&revision, profile)?
                            }
                            None => service.code_snapshot_profile(profile)?,
                        };
                        print!("{snapshot}");
                        Ok(())
                    }
                    CodeGraph::Symbols {
                        file,
                        head,
                        profile,
                    } => {
                        let profile = profile.into();
                        let symbols = match head {
                            Some(revision) => service.code_symbols_head_profile(
                                &revision,
                                file.as_deref(),
                                profile,
                            )?,
                            None => service.code_symbols_profile(file.as_deref(), profile)?,
                        };
                        print!("{symbols}");
                        Ok(())
                    }
                    CodeGraph::Edges {
                        from,
                        to,
                        relation,
                        head,
                        profile,
                    } => {
                        let profile = profile.into();
                        let edges = match head {
                            Some(revision) => service.code_edges_head_profile(
                                &revision,
                                from.as_deref(),
                                to.as_deref(),
                                relation.as_deref(),
                                profile,
                            )?,
                            None => service.code_edges_profile(
                                from.as_deref(),
                                to.as_deref(),
                                relation.as_deref(),
                                profile,
                            )?,
                        };
                        print!("{edges}");
                        Ok(())
                    }
                    CodeGraph::Health => output(service.code_health()?),
                    CodeGraph::Capabilities => output(service.code_capabilities()),
                    CodeGraph::History { symbol } => output(service.code_history(&symbol, t)?),
                };
            }
            let query = query.context("provide a search query or a graph subcommand")?;
            let engine = service.engine();
            let options = memora::code::CodeOptions {
                limit,
                semantic: !lexical,
                history,
                expand: !no_expand,
                modules,
            };
            output(if refine {
                engine.code_refined(&query, options, t)?
            } else if rerank_full {
                engine.code_reranked_full(&query, options, t)?
            } else if let Some(mode) = rerank {
                #[cfg(feature = "jev")]
                if matches!(mode, RerankMode::Bilingual | RerankMode::Jev) {
                    return output(memora::jev::search(
                        &engine,
                        &query,
                        options,
                        t,
                        matches!(mode, RerankMode::Jev),
                    )?);
                }
                let policy = match mode {
                    #[cfg(feature = "jev")]
                    RerankMode::Bilingual | RerankMode::Jev => unreachable!(),
                    RerankMode::Always => memora::code::RerankPolicy::Always,
                    RerankMode::Laya => memora::code::RerankPolicy::Laya,
                    RerankMode::Gar => memora::code::RerankPolicy::Gar,
                    RerankMode::Auto => memora::code::RerankPolicy::Auto,
                };
                engine.code_with_rerank_policy(&query, options, t, policy)?
            } else {
                engine.code_with_options(&query, options, t)?
            })
        }
        Command::Search {
            query,
            limit,
            active,
        } => output(service.search(Some(&query), active.then_some(State::Active), limit, t)?),
        Command::Embed { history, english } => {
            let coverage = service.embed(history, t, |done, total| {
                eprintln!("Embedding {done}/{total}")
            })?;
            if english {
                let changed = service
                    .index_english(t, |n, total| eprintln!("English summaries {n}/{total}"))?;
                eprintln!("English summaries updated: {changed}");
            }
            output(coverage)
        }
        Command::Sources => output(service.counts()?),
        Command::Inbox { limit } => output(service.inbox(limit, t)?),
        Command::Recall {
            task,
            budget,
            files,
            symbols,
            trace,
        } => {
            let request = memora::ContextRequest {
                task,
                files,
                symbols,
                budget,
                limit: None,
            };
            if trace {
                output(service.engine().inspect(&request, t)?)
            } else {
                output(service.context(&request, t)?)
            }
        }
        Command::Sessions {
            query,
            agent,
            limit,
            offset,
        } => output(service.engine().search_sessions(
            &memora::session::SessionQuery {
                query: &query,
                agent: agent.as_deref(),
                kind: None,
                limit,
                offset,
            },
            t,
        )?),
        Command::Session {
            occurrence,
            before,
            after,
        } => output(service.engine().session_window(occurrence, before, after)?),
        Command::Explain { id } => output(service.explain(id, t)?),
        Command::Store {
            content,
            kind,
            topic,
            replaces,
            valid_until,
        } => output(service.propose(
            "local",
            Proposal {
                content,
                kind: kind.into(),
                topic,
                replaces,
                valid_until,
            },
            t,
        )?),
        Command::Review { id, action } => output(service.review(id, action.into(), "local", t)?),
        Command::Distill {
            content,
            observations,
            kind,
        } => output(service.distill("local", observations, content, kind.into(), t)?),
        #[cfg(feature = "web")]
        Command::Web { .. } => unreachable!(),
        Command::Consolidate { port } => output(
            service.consolidate_with_port(port, |i, n| eprintln!("Local inference {i}/{n}"))?,
        ),
        Command::Reindex => service.reindex(),
        Command::Mcp { agent, code } => mcp::serve_with_code(service.into(), agent, code),
        Command::Knowledge { command } => match command {
            KnowledgeCmd::Discover {
                scope,
                llm_port,
                model,
                limit,
                stage,
            } => output(service.knowledge_discover(&scope, llm_port, &model, limit, stage, t)?),
            KnowledgeCmd::Build => output(service.knowledge_build(t)?),
            KnowledgeCmd::Query {
                query,
                limit,
                candidates,
            } => output(service.knowledge_query(&query, candidates, limit, t)?),
            KnowledgeCmd::Inspect { id } => output(service.knowledge_inspect(&id, t)?),
            KnowledgeCmd::Expand {
                id,
                mode,
                candidates,
            } => output(service.knowledge_expand(
                &id,
                memora::knowledge::QueryMode::parse(&mode)?,
                candidates,
                t,
            )?),
            KnowledgeCmd::Review { id, action } => output(service.knowledge_review(
                &id,
                memora::knowledge::ReviewAction::parse(&action)?,
                "local",
                t,
            )?),
        },
        Command::ContextPack {
            query,
            mode,
            budget,
            candidates,
        } => {
            let mut request = memora::PackRequest::new(query);
            request.mode = Some(mode);
            request.budget = Some(budget);
            request.include_candidates = candidates;
            output(service.context_pack(&request, t)?)
        }
        Command::Checkpoint { action } => match action {
            CheckpointCmd::Create {
                intent,
                work_item,
                sessions,
                commits,
                pull_requests,
                validations,
                files,
                prompt,
                started,
                ended,
            } => output(service.checkpoint_create(
                memora::runtime::CheckpointCreate {
                    intent,
                    work_item_id: work_item,
                    sessions,
                    commits,
                    pull_requests,
                    validations,
                    files,
                    prompt,
                    started_at: started,
                    ended_at: ended,
                    ..Default::default()
                },
                "local",
                t,
            )?),
            CheckpointCmd::Correlate { range, limit } => {
                output(service.checkpoint_correlate(range.as_deref(), limit, "local", t)?)
            }
            CheckpointCmd::List { limit } => output(service.checkpoint_list(limit)?),
            CheckpointCmd::Show { id } => output(service.checkpoint_show(&id)?),
            CheckpointCmd::ForCommit { sha } => output(service.checkpoint_for_commit(&sha)?),
            CheckpointCmd::ForPr { number } => output(service.checkpoint_for_pr(number)?),
            CheckpointCmd::ForSymbol { symbol } => output(service.checkpoint_for_symbol(&symbol)?),
            CheckpointCmd::Review {
                id,
                approve,
                reject,
            } => {
                ensure!(approve || reject, "pass --approve or --reject");
                output(service.checkpoint_review(&id, approve, "local", t)?)
            }
            CheckpointCmd::ImportEntire => output(service.checkpoint_import_entire("local", t)?),
            CheckpointCmd::Trailer { id } => {
                println!("{}", service.checkpoint_trailer(&id)?);
                Ok(())
            }
        },
        Command::SessionConvert {
            from,
            provider,
            to,
            portable,
        } => {
            let text = std::fs::read_to_string(&from)?;
            print!(
                "{}",
                service.session_convert(
                    &text,
                    memora::portable_session::Provider::parse(&provider)?,
                    portable,
                    memora::portable_session::ExportTarget::parse(&to)?,
                )?
            );
            Ok(())
        }
        Command::Continue {
            from,
            provider,
            on,
            name,
            branch,
            dirty,
            include_uncommitted,
        } => output(service.continue_on(&memora::runtime::ContinueRequest {
            source: memora::runtime::ContinueSource::Path(from),
            provider: memora::portable_session::Provider::parse(&provider)?,
            target: memora::handoff::ContinueTarget::parse(&on)?,
            name,
            branch,
            dirty: memora::handoff::DirtyPolicy::parse(&dirty)?,
            include_uncommitted,
        })?),
        Command::Handoff { action } => match *action {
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
            HandoffCmd::Export { id, out } => {
                output(service.handoff_export(&id, out.as_deref(), t)?)
            }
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
            HandoffCmd::Consume { id, session } => {
                output(service.handoff_consume(&id, &session, t)?)
            }
            HandoffCmd::Cancel { id } => output(service.handoff_cancel(&id, t)?),
            HandoffCmd::Resume { id } => output(service.handoff_resume(&id, t)?),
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
            HandoffCmd::Context { id, section } => {
                output(service.work_handoff_context(&id, Some(&section), None, None, t)?)
            }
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
            HandoffCmd::Recover { id, actor } => {
                output(service.work_handoff_recover(&actor, &id, t)?)
            }
        },
        Command::Verify => output(service.verify("local", t)?),
        Command::Locus {
            id,
            path,
            stable_id,
            symbol,
            body_hash,
            file_digest,
            signature,
        } => {
            service.bind_locus(
                id,
                &memora::CodeLocus {
                    path,
                    stable_id: stable_id.unwrap_or_default(),
                    symbol_name: symbol.unwrap_or_default(),
                    body_hash: body_hash.unwrap_or_default(),
                    file_digest: file_digest.unwrap_or_default(),
                    signature: signature.unwrap_or_default(),
                },
            )?;
            output(service.loci(id)?)
        }
        Command::Hook { .. } => Ok(()),
    }
}

fn parse_handoff_status(value: &str) -> Result<memora::handoff::HandoffStatus> {
    memora::handoff::HandoffStatus::parse(value)
}
