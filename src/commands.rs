use super::*;

#[derive(Clone, Copy, clap::ValueEnum)]
pub(super) enum KindArg {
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
pub(super) enum ReviewArg {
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
#[derive(Clone, Copy, clap::ValueEnum)]
pub(super) enum RerankMode {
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
pub(super) enum ProfileArg {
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
#[command(version, about)]
pub(super) struct Args {
    /// MAXSCORE lexical accelerator (on by default). Kept for compatibility.
    #[cfg(feature = "maxscore")]
    #[arg(long, global = true)]
    pub(super) maxscore: bool,
    /// Fall back to the SQLite FTS5 lexical path.
    #[cfg(feature = "maxscore")]
    #[arg(long, global = true)]
    pub(super) no_maxscore: bool,
    #[arg(long)]
    pub(super) project: Option<PathBuf>,
    #[arg(long)]
    pub(super) db: Option<PathBuf>,
    #[arg(long)]
    pub(super) home: Option<PathBuf>,
    #[command(subcommand)]
    pub(super) command: Command,
}
#[derive(Subcommand)]
pub(super) enum MemoryGuideCmd {
    /// Install project instructions for agents using Memora Memory.
    Setup(agent_guide::GuideArgs),
    /// Preview the Memora Memory agent instructions.
    AgentGuide(agent_guide::GuideArgs),
}

#[derive(Subcommand)]
pub(super) enum Command {
    /// Configure continuous memory and run initial maintenance for explicit sources.
    Init(crate::maintenance::Plan),
    /// Show maintenance, source, comparison and review counts.
    Status,
    /// Check project maintenance and suggest repairs.
    Doctor,
    /// Start, stop or run the configured maintenance plan once.
    Daemon {
        #[command(subcommand)]
        action: crate::maintenance::Action,
    },
    /// List source paths without persisting their contents.
    Discover {
        #[arg(long)]
        archives: bool,
    },
    /// Inspect legacy scan classification without modifying or upgrading the database.
    SourceInventory,
    /// Propose a live source document as a pending memory.
    ProposeSource {
        id: i64,
    },
    /// Import local history into the library without proposing memories.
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
    /// Configure project guidance for retrieving task context and prior decisions.
    Memory {
        #[command(subcommand)]
        action: MemoryGuideCmd,
    },
    /// Index tracked source files in the current Git working tree.
    CodeIndex {
        /// Keep the database journal mode instead of enabling WAL (e.g. on network storage).
        #[arg(long)]
        keep_journal_mode: bool,
        /// Merge definition and passage FTS segments across this database.
        #[arg(long)]
        optimize: bool,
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
    /// Preview or apply a project budget for approved automatic memories.
    Curate {
        /// Maximum automatic entries, default 96.
        #[arg(long, conflicts_with = "reset")]
        limit: Option<usize>,
        /// Ordinary entries per topic, plus one exception. Default 2.
        #[arg(long, conflicts_with = "reset")]
        per_topic: Option<usize>,
        #[arg(long, conflicts_with = "reset")]
        apply: bool,
        /// Remove the budget and restore all eligible records.
        #[arg(long)]
        reset: bool,
    },
    /// Queue metadata for signed, explicitly initiated delivery.
    Webhook {
        #[command(subcommand)]
        action: webhook::WebhookCmd,
    },
    /// Exchange reviewed group rules with a configured Git remote.
    Team {
        #[command(subcommand)]
        action: team_cli::TeamCmd,
    },
    /// Manage personal and project-group revisions and channel grants.
    Shared {
        #[command(subcommand)]
        action: shared_cli::SharedCmd,
    },
    Recall {
        /// Include specifically authorized personal and group rules.
        #[arg(long, conflicts_with = "trace")]
        shared: bool,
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
        /// Repository rules can be recalled by other linked Git worktrees after approval.
        #[arg(long, default_value = "worktree", value_parser = ["worktree", "repository"])]
        scope: String,
        #[arg(long, value_enum, default_value = "semantic")]
        kind: KindArg,
        #[arg(long)]
        topic: Option<String>,
        #[arg(long)]
        replaces: Option<i64>,
        #[arg(long)]
        valid_until: Option<i64>,
    },
    /// Review a proposal, or compare historical code claims with the current tree.
    Review {
        #[arg(
            required_unless_present = "against_memory",
            conflicts_with = "against_memory"
        )]
        id: Option<i64>,
        #[arg(
            required_unless_present = "against_memory",
            conflicts_with = "against_memory"
        )]
        action: Option<ReviewArg>,
        /// Report suspected regressions without a diff. Optionally filter by a task or identifier.
        #[arg(long, num_args = 0..=1, default_missing_value = "")]
        against_memory: Option<String>,
        /// Include unreviewed local session messages.
        #[arg(long, requires = "against_memory")]
        sessions: bool,
        /// Also flag missing writes where a read of the same field survives.
        #[arg(long, requires = "against_memory")]
        include_deleted: bool,
        /// Suppress both historical and current code in the report.
        #[arg(long, requires = "against_memory")]
        location_only: bool,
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
    /// Open the local workbench in the current Git worktree, or show all projects outside Git.
    #[cfg(feature = "web")]
    Web {
        /// Start in the project picker even when launched inside Git.
        #[arg(long)]
        all_projects: bool,
        #[arg(long, default_value_t = 0)]
        port: u16,
    },
    /// Serve project-scoped ACP over stdio for IDEs and coding agents.
    #[cfg(feature = "acp")]
    Acp,
    /// Serve project-scoped MCP over stdio. No scan or approval tools.
    Mcp {
        #[arg(long, default_value = "mcp")]
        agent: String,
        #[command(flatten)]
        tools: memora::mcp::ToolOptions,
        /// Provider-native session ID used to bind implicit handoff SessionRefs.
        #[arg(long)]
        session: Option<String>,
        /// Allow this client to search source excerpts in the selected Git project.
        #[arg(long)]
        code: bool,
    },
    /// Build, query, inspect, or review Domain IR, or assemble a task Context Pack.
    Knowledge {
        #[command(subcommand)]
        command: KnowledgeCmd,
    },
    /// Retrieve versioned implementation, tests, documentation, changes and approved rules.
    TaskContext {
        query: String,
        #[arg(long,default_value="auto",value_parser=["auto","what","why","should"])]
        intent: String,
        #[arg(long)]
        budget: Option<usize>,
        /// Also limit the whole response in cl100k_base tokens (512..32768).
        #[arg(long)]
        budget_tokens: Option<usize>,
        /// Include unreviewed local session excerpts. Never enabled for MCP.
        #[arg(long)]
        sessions: bool,
        #[arg(long)]
        lexical: bool,
        /// Opt into versioned evidence. Comma-separated code,history,knowledge,approved_memory.
        #[arg(long, value_delimiter = ',')]
        sources: Vec<String>,
        /// Fail if the current Git HEAD differs (requires --sources).
        #[arg(long, requires = "sources")]
        expected_head: Option<String>,
        /// Review this exact ancestor against --expected-head, on a clean tracked checkout.
        #[arg(long, requires_all = ["sources", "expected_head"])]
        review_base: Option<String>,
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
    /// Build and query the Markdown and code graph, or traverse project history.
    Graph {
        #[command(subcommand)]
        action: GraphCmd,
    },
    /// Distill recurring session and checkpoint patterns into pending review items.
    Patterns {
        #[command(subcommand)]
        action: PatternsCmd,
    },
    /// Compare rules and review explicitly staged suggestions.
    Reconcile {
        /// Compare one unapproved local proposal against approved rules without queueing it.
        #[arg(long, conflicts_with_all = ["inspect","dismiss"])]
        pending: Option<i64>,
        /// Inspect sources, linked commits and live code applicability for a pair.
        #[arg(long, conflicts_with = "dismiss")]
        inspect: Option<i64>,
        /// Preview with a loopback model. May include tracked code and pinned original records.
        #[arg(long, requires = "inspect", value_parser=clap::value_parser!(u16).range(1..))]
        chat_port: Option<u16>,
        /// Stop suggesting this pair for these revisions.
        #[arg(long)]
        dismiss: Option<i64>,
        /// Stage a verified preview for this locally owned memory. Does not apply it.
        #[arg(long, requires = "chat_port")]
        stage_for: Option<i64>,
        /// List pending suggestions with evidence and revision fingerprints.
        #[arg(long,conflicts_with_all=["pending","inspect","dismiss"])]
        suggestions: bool,
        /// Confirm a staged suggestion after checking its evidence again.
        #[arg(long,conflicts_with_all=["pending","inspect","dismiss","suggestions"])]
        approve_suggestion: Option<i64>,
        /// Ignore this suggestion until its evidence changes.
        #[arg(long,conflicts_with_all=["pending","inspect","dismiss","suggestions","approve_suggestion"])]
        reject_suggestion: Option<i64>,
    },
    /// Inspect or sweep confirmed-memory lifecycle health without deleting records.
    Lifecycle {
        #[command(subcommand)]
        action: LifecycleCmd,
    },
    /// List memories and decisions anchored to a file path or symbol.
    Anchored {
        #[arg(long)]
        path: Option<String>,
        #[arg(long)]
        stable_id: Option<String>,
        #[arg(long)]
        symbol: Option<String>,
        /// Include pending and inactive records. MCP returns approved records only.
        #[arg(long)]
        all: bool,
    },
    /// Preview dependencies of existing memory anchors, or apply an explicit selection.
    #[cfg(feature = "code")]
    Dependencies {
        id: i64,
        /// Preview revision. Required for any mutation.
        #[arg(long)]
        confirm: Option<String>,
        /// Stable ID from this preview. Repeat to select multiple dependencies.
        #[arg(long, requires = "confirm")]
        select: Vec<String>,
        /// Release a previously confirmed dependency by stable ID.
        #[arg(long, requires = "confirm")]
        remove: Vec<String>,
    },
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
        /// Opt this hook into matching rules granted to its project and channel.
        #[arg(long)]
        shared: bool,
        #[command(subcommand)]
        action: HookCmd,
    },
}

#[derive(Subcommand)]
pub(super) enum HookCmd {
    /// Supply reviewed Hook grants as UserPromptSubmit context for this exact project.
    PromptSubmit,
    /// Return approved memories relevant to an upcoming edit.
    PreEdit,
    /// Return approved failure-related memories after a command fails.
    PostFailure,
}

#[derive(Subcommand)]
pub(super) enum KnowledgeCmd {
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
pub(super) enum LifecycleCmd {
    /// Show lifecycle health, drift, vitality, and pending review items.
    Status {
        /// Show one confirmed memory by id.
        id: Option<i64>,
    },
    /// Flag drifted or critically stale confirmed memories for review.
    Sweep,
    /// List pending lifecycle review items.
    List,
}

#[derive(Subcommand)]
pub(super) enum PatternsCmd {
    /// Preview validation skills, install a reviewed digest, or attach a later checkpoint.
    Skills {
        /// A repeated_skill memory from patterns run.
        id: Option<i64>,
        /// Confirm installation of this exact preview in .agents/skills.
        #[arg(
            long,
            requires = "id",
            conflicts_with = "record",
            value_name = "DIGEST"
        )]
        install: Option<String>,
        /// Record the result of a new, confirmed checkpoint against an installed skill.
        #[arg(long, requires = "id", value_name = "CHECKPOINT")]
        record: Option<String>,
    },
    /// Detect recurring patterns and store pending candidates with evidence.
    Run,
    /// List distilled candidates and the sessions, checkpoints, and symbols that support them.
    List {
        /// Show one candidate by memory id.
        id: Option<i64>,
    },
}

#[derive(Subcommand)]
pub(super) enum GraphCmd {
    /// Match committed provider contracts to callers and tests in explicit peer worktrees.
    Contracts {
        #[arg(long, required = true)]
        peer: Vec<std::path::PathBuf>,
        #[arg(long)]
        base: Option<String>,
    },
    #[command(flatten)]
    Evidence(graph_cli::Command),
    /// Rebuild cross-domain nodes and edges from current domain tables.
    Backfill,
    /// Walk the cross-domain graph from a typed node.
    Traverse {
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        key: Option<String>,
        #[arg(long)]
        stable_id: Option<String>,
        #[arg(long)]
        path: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, default_value_t = 2)]
        depth: usize,
        #[arg(long = "node-kind")]
        node_kinds: Vec<String>,
        #[arg(long = "edge-kind")]
        edge_kinds: Vec<String>,
        #[arg(long, default_value_t = 64)]
        limit: usize,
        /// Follow persisted links into other registered projects in this database.
        #[arg(long)]
        cross_repo: bool,
    },
}
