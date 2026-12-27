//! MCP tool argument/reply schemas and request conversion helpers.

use super::guidance;
use crate::{Kind, Proposal};
use anyhow::{Result, ensure};
use memora_handoff::{
    ContextRequestInput, SessionProvider, SessionRefInput, validate_session_input,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::str::FromStr;
use std::time::UNIX_EPOCH;

#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum ContextReply {
    Navigation(crate::code::Navigation),
    Compact(crate::code::Compact),
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = guidance::optional_inputs)]
pub(super) struct ToolSearch {
    /// Exact tool name, namespace prefix, or catalog keywords. Omit for invocation.
    pub(super) query: Option<String>,
    /// Exact name from the current connection's callable results. Omit query and offset.
    pub(super) call: Option<String>,
    /// Target input object, required with call. Use {} for no arguments.
    pub(super) arguments: Option<serde_json::Map<String, serde_json::Value>>,
    /// Continue with next_offset.
    pub(super) offset: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = guidance::optional_inputs)]
pub(super) struct Search {
    pub(super) query: String,
    pub(super) limit: Option<usize>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = guidance::optional_inputs)]
pub(super) struct CodeSearch {
    pub(super) query: String,
    pub(super) limit: Option<usize>,
    /// Restore repeated snippets, generated matches and methods listed under secondary_matches.
    pub(super) full: Option<bool>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = guidance::optional_inputs)]
pub(super) struct Navigate {
    /// Required for a new context. Omit when continuing a context_id.
    pub(super) query: Option<String>,
    /// Same-session compact context to expand.
    pub(super) context_id: Option<String>,
    /// New page token cap for context_id, 128..32768.
    pub(super) additional_tokens: Option<usize>,
    /// Opt in to compact source ranges. Default navigation is unchanged.
    pub(super) compact: Option<bool>,
    /// Entire compact JSON in cl100k_base tokens (128..32768). Implies compact.
    pub(super) budget_tokens: Option<usize>,
    /// Number of distinct files, 1..24.
    pub(super) limit: Option<usize>,
    /// Navigation JSON bytes excluding diagnostics, 512..65536 (default 8192).
    pub(super) budget_bytes: Option<usize>,
    /// Source bytes shared across files, at most budget_bytes. Default 0.
    pub(super) excerpt_bytes: Option<usize>,
    /// Include one round of related graph and tracked text evidence.
    pub(super) supplement: Option<bool>,
    pub(super) lexical: Option<bool>,
    /// Explain up to 32 project-relative paths without affecting selection.
    pub(super) inspect: Option<Vec<String>>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = guidance::optional_inputs)]
pub(super) struct TaskQuery {
    pub(super) query: String,
    /// Return verified code locations and read handles without inline source.
    /// Fit locations and other evidence under the response budget.
    pub(super) locations_only: Option<bool>,
    /// auto, what, why or should.
    pub(super) intent: Option<String>,
    /// Compact JSON bytes, 1024..65536.
    pub(super) budget_bytes: Option<usize>,
    /// Optional whole-response cl100k_base limit, 512..32768.
    pub(super) budget_tokens: Option<usize>,
    /// Search 1..8 distinct authorized aliases together. Exclusive with workspace.
    pub(super) workspaces: Option<Vec<String>>,
    /// Host-approved alias, default if omitted.
    pub(super) workspace: Option<String>,
    pub(super) lexical: Option<bool>,
    /// Opt into versioned evidence with these sources: code, history, knowledge, approved_memory.
    /// Single workspace only. Omit to keep the original response shape.
    pub(super) sources: Option<Vec<String>>,
    /// Exact current Git commit required for a versioned evidence request.
    pub(super) expected_head: Option<String>,
    /// Exact ancestor commit. Requires expected_head, a clean tracked checkout and code/history/knowledge sources.
    pub(super) review_base: Option<String>,
}

#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum TaskReply {
    Legacy(crate::runtime::TaskContext),
    Evidence(crate::runtime::ContextEnvelope),
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = guidance::optional_inputs)]
pub(super) struct ReadSource {
    /// For code.task, use the same authorized alias.
    pub(super) workspace: Option<String>,
    pub(super) handle: String,
    /// UTF-8 byte offset returned by the previous page.
    pub(super) offset: Option<usize>,
    pub(super) max_bytes: Option<usize>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SymbolQuery {
    pub(super) symbol: String,
    pub(super) file: Option<String>,
    pub(super) revision: Option<String>,
    /// Requires a committed revision. Omit for the working tree and filter returned paths instead.
    pub(super) path_rules: Option<RevisionRuleQuery>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct NeighborQuery {
    pub(super) symbol: String,
    pub(super) file: Option<String>,
    pub(super) relation: Option<String>,
    /// in for callers, out for callees, both by default.
    #[schemars(transform = guidance::direction)]
    pub(super) direction: Option<String>,
    /// Hops from the root (max 4). Edge depth=1 is direct. For deeper edges via_id identifies the preceding symbol. Incoming edges point from symbol to via_id.
    pub(super) depth: Option<usize>,
    pub(super) revision: Option<String>,
    /// Requires a committed revision. Omit for the working tree and filter returned paths instead.
    pub(super) path_rules: Option<RevisionRuleQuery>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ArchitectureQuery {
    pub(super) revision: Option<String>,
    /// Community resolution (positive, defaults to 1).
    pub(super) resolution: Option<f64>,
    /// Weight of ambiguous call/import links (0 to 1, defaults to 0.5).
    pub(super) ambiguous_scale: Option<f64>,
    /// Optional degree percentile above which hubs are excluded from partitioning.
    pub(super) exclude_hubs_percentile: Option<f64>,
    /// Maximum communities, hubs and cycle witnesses returned (1 to 50).
    pub(super) limit: Option<usize>,
    /// Inspect the members and boundary links of a community from this revision.
    pub(super) community: Option<String>,
    pub(super) path_rules: Option<RevisionRuleQuery>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct PathQuery {
    pub(super) from: String,
    pub(super) to: String,
    pub(super) from_file: Option<String>,
    pub(super) to_file: Option<String>,
    pub(super) revision: Option<String>,
    pub(super) relation: Option<String>,
    /// Follow either direction only when explicitly requested.
    pub(super) undirected: Option<bool>,
    pub(super) max_hops: Option<usize>,
    pub(super) path_rules: Option<RevisionRuleQuery>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct OutlineQuery {
    pub(super) file: String,
    pub(super) revision: Option<String>,
    pub(super) path_rules: Option<RevisionRuleQuery>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CallerCoverageQuery {
    pub(super) symbol: String,
    pub(super) file: Option<String>,
    pub(super) revision: Option<String>,
    pub(super) limit: Option<usize>,
    pub(super) path_rules: Option<RevisionRuleQuery>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct PrOverlapQuery {
    pub(super) base: String,
    /// Two or more distinct locally available commit/branch refs.
    pub(super) heads: Vec<String>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ImpactQuery {
    pub(super) symbol: String,
    pub(super) file: Option<String>,
    /// Hops from the root (max 4). Edge depth=1 is direct. For deeper edges via_id identifies the preceding symbol. Incoming edges point from symbol to via_id.
    pub(super) depth: Option<usize>,
    pub(super) revision: Option<String>,
    /// Requires a committed revision. Omit for the working tree and filter returned paths instead.
    pub(super) path_rules: Option<RevisionRuleQuery>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CommitQuery {
    pub(super) rev: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct KnowledgeQuery {
    pub(super) query: String,
    pub(super) limit: Option<usize>,
    #[serde(default)]
    pub(super) include_candidates: bool,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct KnowledgeId {
    pub(super) id: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct KnowledgeExpand {
    pub(super) id: String,
    pub(super) mode: Option<String>,
    #[serde(default)]
    pub(super) include_candidates: bool,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct KnowledgePack {
    pub(super) query: String,
    pub(super) mode: Option<String>,
    pub(super) budget: Option<usize>,
    #[serde(default)]
    pub(super) files: Vec<String>,
    #[serde(default)]
    pub(super) symbols: Vec<String>,
    #[serde(default)]
    pub(super) include_candidates: bool,
    /// Return the compact schema with shared findings and evidence.
    #[serde(default)]
    pub(super) compact: bool,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DiffQuery {
    pub(super) base: String,
    pub(super) head: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SnapshotQuery {
    pub(super) revision: Option<String>,
    pub(super) path_rules: Option<RevisionRuleQuery>,
    pub(super) profile: Option<String>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SymbolsQuery {
    pub(super) file: Option<String>,
    pub(super) revision: Option<String>,
    pub(super) path_rules: Option<RevisionRuleQuery>,
    pub(super) profile: Option<String>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct EdgesQuery {
    pub(super) from: Option<String>,
    pub(super) to: Option<String>,
    pub(super) relation: Option<String>,
    pub(super) revision: Option<String>,
    pub(super) path_rules: Option<RevisionRuleQuery>,
    pub(super) profile: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct RevisionRuleQuery {
    /// Gitignore-style exclusion patterns, in order.
    #[serde(default)]
    pub(super) exclude: Vec<String>,
    /// Gitignore-style re-inclusion patterns, applied after exclusions.
    #[serde(default)]
    pub(super) include: Vec<String>,
}

pub(super) fn revision_rules(
    revision: Option<&str>,
    rules: Option<&RevisionRuleQuery>,
) -> Result<memora_context::code::RevisionPathRules> {
    ensure!(
        revision.is_some() || rules.is_none(),
        "path_rules requires a committed revision for graph navigation. For the working tree, omit path_rules and filter returned paths."
    );
    export_rules(rules)
}

pub(super) fn export_rules(
    rules: Option<&RevisionRuleQuery>,
) -> Result<memora_context::code::RevisionPathRules> {
    match rules {
        Some(rules) => {
            memora_context::code::RevisionPathRules::from_patterns(&rules.exclude, &rules.include)
        }
        None => Ok(memora_context::code::RevisionPathRules::default()),
    }
}

pub(super) fn parse_profile(
    value: Option<&str>,
) -> std::result::Result<memora_context::code::IndexProfile, String> {
    value
        .map(memora_context::code::IndexProfile::from_str)
        .transpose()
        .map(|profile| profile.unwrap_or_default())
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Recall {
    /// Include matching personal or group rules explicitly granted to this project for MCP.
    #[serde(default)]
    pub(super) shared: bool,
    pub(super) task: String,
    /// UTF-8 bytes of context (default 4096). Omit unless a byte limit is required.
    pub(super) budget: Option<usize>,
    /// Project-relative paths mentioned in applicable rules. Files are never opened.
    #[serde(default)]
    pub(super) files: Vec<String>,
    /// Exact identifiers, e.g. a class or function name.
    #[serde(default)]
    pub(super) symbols: Vec<String>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct List {
    pub(super) limit: Option<usize>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Id {
    pub(super) id: i64,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DependencyQuery {
    /// Existing memory whose bound code loci should be used as entries.
    pub(super) id: Option<i64>,
    /// Project-relative entry path when recommending before a memory is bound.
    pub(super) path: Option<String>,
    pub(super) stable_id: Option<String>,
    pub(super) symbol: Option<String>,
    pub(super) limit: Option<usize>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DependencyBinding {
    pub(super) path: String,
    pub(super) stable_id: Option<String>,
    pub(super) symbol: Option<String>,
    pub(super) body_hash: Option<String>,
    pub(super) file_digest: Option<String>,
    pub(super) signature: Option<String>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct BindDependencies {
    pub(super) id: i64,
    #[serde(default)]
    pub(super) dependencies: Vec<DependencyBinding>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Update {
    pub(super) id: i64,
    pub(super) content: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct HandoffCreate {
    pub(super) source_session_id: String,
    pub(super) source_agent_id: String,
    pub(super) source_runtime: Option<String>,
    #[serde(default)]
    pub(super) allowed_agent_ids: Vec<String>,
    #[serde(default)]
    pub(super) required_capabilities: Vec<String>,
    pub(super) objective: String,
    pub(super) summary: String,
    #[serde(default)]
    pub(super) decisions: Vec<String>,
    #[serde(default)]
    pub(super) pending_steps: Vec<String>,
    #[serde(default)]
    pub(super) blockers: Vec<String>,
    #[serde(default)]
    pub(super) changed_files: Vec<String>,
    #[serde(default)]
    pub(super) artifact_refs: Vec<String>,
    pub(super) source_sequence: i64,
    pub(super) source_checkpoint: Option<String>,
    pub(super) git_branch: Option<String>,
    pub(super) base_commit: Option<String>,
    pub(super) head_commit: Option<String>,
    pub(super) idempotency_key: Option<String>,
    pub(super) expires_at: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct HandoffList {
    pub(super) status: Option<String>,
    pub(super) limit: Option<usize>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CheckpointList {
    pub(super) limit: Option<usize>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CheckpointId {
    pub(super) id: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CheckpointCommitQuery {
    pub(super) sha: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CheckpointPrQuery {
    pub(super) number: i64,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CheckpointSymbolQuery {
    pub(super) symbol: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct GraphTraverse {
    pub(super) kind: Option<String>,
    pub(super) key: Option<String>,
    pub(super) stable_id: Option<String>,
    pub(super) path: Option<String>,
    pub(super) name: Option<String>,
    pub(super) depth: Option<usize>,
    #[serde(default)]
    pub(super) node_kinds: Vec<String>,
    #[serde(default)]
    pub(super) edge_kinds: Vec<String>,
    pub(super) limit: Option<usize>,
    /// Follow persisted links into other registered projects. Default is single-project isolation.
    #[serde(default)]
    pub(super) cross_repo: bool,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct AnchoredQuery {
    pub(super) path: Option<String>,
    pub(super) stable_id: Option<String>,
    pub(super) symbol: Option<String>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = guidance::optional_inputs)]
pub(super) struct DistillList {
    /// Show one distilled candidate by memory id.
    pub(super) id: Option<i64>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = guidance::optional_inputs)]
pub(super) struct LifecycleQuery {
    /// Show one confirmed memory by id.
    pub(super) id: Option<i64>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CheckpointCorrelate {
    pub(super) range: Option<String>,
    pub(super) limit: Option<usize>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CheckpointRecord {
    pub(super) intent: String,
    pub(super) id: Option<String>,
    pub(super) work_item_id: Option<String>,
    #[serde(default)]
    pub(super) sessions: Vec<String>,
    #[serde(default)]
    pub(super) files: Vec<String>,
    #[serde(default)]
    pub(super) commits: Vec<String>,
    #[serde(default)]
    pub(super) pull_requests: Vec<i64>,
    #[serde(default)]
    pub(super) validations: Vec<String>,
    pub(super) prompt: Option<String>,
    pub(super) started_at: Option<i64>,
    pub(super) ended_at: Option<i64>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CheckpointExport {
    pub(super) id: Option<String>,
    pub(super) commit: Option<String>,
    pub(super) pr: Option<String>,
    pub(super) branch: Option<String>,
    pub(super) limit: Option<usize>,
    #[serde(default)]
    pub(super) include_proposed: bool,
    pub(super) format: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct HandoffAccept {
    pub(super) id: String,
    pub(super) successor_session_id: String,
    #[serde(default)]
    pub(super) capabilities: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct HandoffId {
    pub(super) id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct HandoffResume {
    pub(super) id: String,
    /// Return the brief and workspace status without attaching conversation history.
    pub(super) brief_only: Option<bool>,
    /// Optional Continue On target: local, worktree, or bundle.
    pub(super) on: Option<String>,
    pub(super) name: Option<String>,
    pub(super) branch: Option<String>,
    pub(super) dirty: Option<String>,
    pub(super) include_uncommitted: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct HandoffConsume {
    pub(super) id: String,
    pub(super) successor_session_id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct HandoffImport {
    pub(super) envelope: serde_json::Value,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct HandoffPull {
    pub(super) id: Option<String>,
    pub(super) remote: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SessionConvert {
    /// Inline native or universal JSONL. Filesystem transcript paths are rejected.
    pub(super) content: String,
    pub(super) provider: Option<String>,
    pub(super) portable: Option<bool>,
    pub(super) export: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SessionContinue {
    /// Inline native or universal JSONL. Filesystem transcript paths are rejected.
    pub(super) content: String,
    pub(super) provider: Option<String>,
    /// local, worktree, or bundle.
    pub(super) on: Option<String>,
    pub(super) name: Option<String>,
    pub(super) branch: Option<String>,
    pub(super) dirty: Option<String>,
    pub(super) include_uncommitted: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct WorkItemArg {
    pub(super) id: Option<String>,
    pub(super) title: Option<String>,
    pub(super) goal: Option<String>,
    #[serde(default)]
    pub(super) acceptance_criteria: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct TargetArg {
    pub(super) agent: Option<String>,
    pub(super) role: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SessionArg {
    pub(super) provider: Option<String>,
    pub(super) native_session_id: Option<String>,
    pub(super) imported_session_ref: Option<String>,
    pub(super) previous_native_session_id: Option<String>,
}

#[derive(Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ProgressArg {
    #[serde(default)]
    pub(super) completed: Vec<String>,
    #[serde(default)]
    pub(super) in_progress: Vec<String>,
    #[serde(default)]
    pub(super) next_steps: Vec<String>,
    #[serde(default)]
    pub(super) blockers: Vec<String>,
    #[serde(default)]
    pub(super) open_questions: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DecisionArg {
    pub(super) summary: String,
    pub(super) rationale: Option<String>,
    #[serde(default)]
    pub(super) memory_ids: Vec<i64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct HistoricalValidationArg {
    pub(super) name: String,
    #[schemars(description = "Prior session reported passed, failed, or inconclusive.")]
    pub(super) reported_outcome: String,
    #[schemars(
        description = "An opaque execution identifier. Memora does not resolve or execute it."
    )]
    pub(super) execution_ref: Option<String>,
    #[schemars(
        description = "Full Git commit ID for the reported inputs. Requires execution_ref."
    )]
    pub(super) source_commit: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Optional tracked file paths relative to the repository. Empty compares the whole Git tree when a source commit is supplied."
    )]
    pub(super) input_paths: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct HistoricalSourceReadArg {
    /// Opaque identifier from the host's read event.
    pub(super) read_ref: String,
    /// Full Git commit ID at the source read. It must equal HEAD at prepare.
    pub(super) source_commit: String,
    pub(super) path: String,
    pub(super) start_line: usize,
    /// Contiguous complete lines from the read, without prefixes or line endings.
    pub(super) lines: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct WorkspaceArg {
    pub(super) branch: Option<String>,
    pub(super) base_commit: Option<String>,
    pub(super) working_tree_clean: Option<bool>,
    #[serde(default)]
    pub(super) changed_paths: Vec<String>,
    pub(super) capture_source: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ContextArg {
    pub(super) query: Option<String>,
    #[serde(default)]
    pub(super) files: Vec<String>,
    #[serde(default)]
    pub(super) symbols: Vec<String>,
    pub(super) include_memory: Option<bool>,
    pub(super) include_code: Option<bool>,
    pub(super) include_domain: Option<bool>,
    pub(super) include_sessions: Option<bool>,
    pub(super) budget_bytes: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct WorkPrepare {
    pub(super) work_item: WorkItemArg,
    pub(super) reason: String,
    pub(super) target: Option<TargetArg>,
    pub(super) source_session: Option<SessionArg>,
    #[serde(default)]
    pub(super) progress: ProgressArg,
    #[serde(default)]
    pub(super) decisions: Vec<DecisionArg>,
    #[serde(default)]
    pub(super) historical_validation: Vec<HistoricalValidationArg>,
    #[serde(default)]
    pub(super) source_reads: Vec<HistoricalSourceReadArg>,
    pub(super) workspace: Option<WorkspaceArg>,
    pub(super) context_request: Option<ContextArg>,
    pub(super) idempotency_key: Option<String>,
    pub(super) expires_at: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct WorkHandoffId {
    pub(super) handoff_id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct WorkAccept {
    pub(super) handoff_id: String,
    pub(super) expected_version: i64,
    pub(super) target_session: Option<SessionArg>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct WorkContext {
    pub(super) handoff_id: String,
    pub(super) section: Option<String>,
    pub(super) cursor: Option<String>,
    pub(super) max_bytes: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct VerificationArg {
    pub(super) name: String,
    pub(super) status: String,
    pub(super) execution_ref: Option<String>,
    pub(super) commit: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct EvidenceRefArg {
    pub(super) kind: String,
    pub(super) locator: serde_json::Value,
    pub(super) source_digest: Option<String>,
    pub(super) provenance: Option<String>,
    pub(super) freshness: Option<String>,
    pub(super) relation: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ResultArg {
    pub(super) summary: String,
    #[serde(default)]
    pub(super) completed: Vec<String>,
    #[serde(default)]
    pub(super) remaining: Vec<String>,
    #[serde(default)]
    pub(super) blockers: Vec<String>,
    #[serde(default)]
    pub(super) evidence_refs: Vec<EvidenceRefArg>,
    #[serde(default)]
    pub(super) verification: Vec<VerificationArg>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct WorkComplete {
    pub(super) handoff_id: String,
    pub(super) expected_version: i64,
    pub(super) outcome: String,
    pub(super) result: ResultArg,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct WorkList {
    pub(super) status: Option<String>,
    pub(super) work_item_id: Option<String>,
    pub(super) limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct WorkVersioned {
    pub(super) handoff_id: String,
    pub(super) expected_version: i64,
    pub(super) reason: Option<String>,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum KindInput {
    Episodic,
    Semantic,
    Procedural,
    Decision,
    Preference,
    Constraint,
    ClosedNegative,
}

impl From<KindInput> for Kind {
    fn from(value: KindInput) -> Self {
        match value {
            KindInput::Episodic => Self::Episodic,
            KindInput::Semantic => Self::Semantic,
            KindInput::Procedural => Self::Procedural,
            KindInput::Decision => Self::Decision,
            KindInput::Preference => Self::Preference,
            KindInput::Constraint => Self::Constraint,
            KindInput::ClosedNegative => Self::ClosedNegative,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ProposalInput {
    pub(super) kind: KindInput,
    pub(super) content: String,
    pub(super) topic: Option<String>,
    pub(super) valid_until: Option<i64>,
    pub(super) replaces: Option<i64>,
}

impl From<ProposalInput> for Proposal {
    fn from(value: ProposalInput) -> Self {
        Self {
            kind: value.kind.into(),
            content: value.content,
            topic: value.topic,
            valid_until: value.valid_until,
            replaces: value.replaces,
        }
    }
}

pub(super) fn redact_reason(reason: &str) -> String {
    if reason.contains('/') || reason.contains('\\') || reason.contains("source ") {
        "source_check_failed".into()
    } else {
        reason.to_owned()
    }
}

pub(super) fn redact_applicability(value: &mut serde_json::Value) {
    if let Some(reason) = value.get_mut("reason")
        && let Some(text) = reason.as_str()
    {
        *reason = serde_json::json!(redact_reason(text));
    }
    for key in ["stale", "unchecked"] {
        if let Some(items) = value.get_mut(key).and_then(|v| v.as_array_mut()) {
            for item in items {
                if let Some(text) = item.as_str() {
                    *item = serde_json::json!(redact_reason(text));
                }
            }
        }
    }
    if let Some(checked) = value.get_mut("checked").and_then(|v| v.as_array_mut()) {
        for locus in checked {
            if let Some(path) = locus.get_mut("path")
                && path
                    .as_str()
                    .is_some_and(|p| p.contains('/') || p.contains('\\'))
            {
                *path = serde_json::json!("redacted");
            }
        }
    }
}

pub(super) fn now() -> i64 {
    UNIX_EPOCH.elapsed().unwrap_or_default().as_secs() as i64
}

pub(super) fn session_input(session: SessionArg) -> SessionRefInput {
    SessionRefInput {
        provider: session.provider,
        native_session_id: session.native_session_id,
        imported_session_ref: session.imported_session_ref,
        previous_native_session_id: session.previous_native_session_id,
    }
}

/// Trim `--session` and drop blank values so they are treated as unset.
pub(super) fn normalize_bound_session(session_id: Option<String>) -> Result<Option<String>> {
    let Some(session_id) = session_id else {
        return Ok(None);
    };
    let trimmed = session_id.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    validate_session_input(&SessionRefInput {
        native_session_id: Some(trimmed.to_string()),
        ..Default::default()
    })?;
    Ok(Some(trimmed.to_string()))
}

/// Bind the process `--session` using the canonical provider for `--agent`.
/// Default `--agent mcp` maps to `other`; `claude` maps to `claude_code`.
pub(super) fn bound_session_ref(actor: &str, native_session_id: &str) -> SessionRefInput {
    SessionRefInput {
        provider: Some(SessionProvider::parse(actor).as_str().to_string()),
        native_session_id: Some(native_session_id.to_string()),
        ..Default::default()
    }
}

pub(super) fn context_input(request: ContextArg) -> ContextRequestInput {
    ContextRequestInput {
        query: request.query,
        files: request.files,
        symbols: request.symbols,
        include_memory: request.include_memory.unwrap_or(true),
        include_code: request.include_code.unwrap_or(false),
        include_domain: request.include_domain.unwrap_or(false),
        include_sessions: request.include_sessions.unwrap_or(false),
        budget_bytes: request.budget_bytes.unwrap_or(8192),
    }
}
