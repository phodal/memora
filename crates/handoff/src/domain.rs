use crate::error::{HandoffError, invalid};
use crate::identity::SessionProvider;
use crate::source_read::{
    HistoricalSourceRead, SOURCE_OBSERVATIONS, SourceObservation, validate_source_reads,
};
use crate::validate;
use crate::validation_input::{HistoricalValidation, ValidationSourceComparison};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const CONTEXT_SCHEMA: &str = "memora.handoff-context/v1";
pub const DEFAULT_BUDGET_BYTES: usize = 8_192;
pub const MAX_BUDGET_BYTES: usize = 32_768;
pub const DEFAULT_LEASE_SECS: i64 = 1_800;

fn is_zero(value: &usize) -> bool {
    *value == 0
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkItemStatus {
    #[default]
    Open,
    InProgress,
    Blocked,
    Completed,
    Cancelled,
}

impl WorkItemStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::InProgress => "in_progress",
            Self::Blocked => "blocked",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "open" => Ok(Self::Open),
            "in_progress" => Ok(Self::InProgress),
            "blocked" => Ok(Self::Blocked),
            "completed" => Ok(Self::Completed),
            "cancelled" => Ok(Self::Cancelled),
            _ => Err(invalid(format!("unknown work item status: {value}"))),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkHandoffStatus {
    #[default]
    Prepared,
    Accepted,
    Completed,
    Rejected,
    Cancelled,
    Expired,
}

impl WorkHandoffStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::Accepted => "accepted",
            Self::Completed => "completed",
            Self::Rejected => "rejected",
            Self::Cancelled => "cancelled",
            Self::Expired => "expired",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "prepared" => Ok(Self::Prepared),
            "accepted" => Ok(Self::Accepted),
            "completed" => Ok(Self::Completed),
            "rejected" => Ok(Self::Rejected),
            "cancelled" => Ok(Self::Cancelled),
            "expired" => Ok(Self::Expired),
            _ => Err(invalid(format!("unknown handoff status: {value}"))),
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Rejected | Self::Cancelled | Self::Expired
        )
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffReason {
    AgentSwitch,
    ContextCompaction,
    Interruption,
    Delegation,
    Review,
    Recovery,
}

impl HandoffReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AgentSwitch => "agent_switch",
            Self::ContextCompaction => "context_compaction",
            Self::Interruption => "interruption",
            Self::Delegation => "delegation",
            Self::Review => "review",
            Self::Recovery => "recovery",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "agent_switch" => Ok(Self::AgentSwitch),
            "context_compaction" => Ok(Self::ContextCompaction),
            "interruption" => Ok(Self::Interruption),
            "delegation" => Ok(Self::Delegation),
            "review" => Ok(Self::Review),
            "recovery" => Ok(Self::Recovery),
            _ => Err(invalid(format!("unknown handoff reason: {value}"))),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureStatus {
    Supplied,
    Imported,
    Partial,
    Unavailable,
}

impl CaptureStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Supplied => "supplied",
            Self::Imported => "imported",
            Self::Partial => "partial",
            Self::Unavailable => "unavailable",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "supplied" => Ok(Self::Supplied),
            "imported" => Ok(Self::Imported),
            "partial" => Ok(Self::Partial),
            "unavailable" => Ok(Self::Unavailable),
            _ => Err(invalid(format!("unknown capture status: {value}"))),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IdentityConfidence {
    Verified,
    ProviderReported,
    Inferred,
    Unknown,
}

impl IdentityConfidence {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::ProviderReported => "provider_reported",
            Self::Inferred => "inferred",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "verified" => Ok(Self::Verified),
            "provider_reported" => Ok(Self::ProviderReported),
            "inferred" => Ok(Self::Inferred),
            "unknown" => Ok(Self::Unknown),
            _ => Err(invalid(format!("unknown identity confidence: {value}"))),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PackFreshness {
    Current,
    Stale,
    Partial,
    Unavailable,
}

impl PackFreshness {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Stale => "stale",
            Self::Partial => "partial",
            Self::Unavailable => "unavailable",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "current" => Ok(Self::Current),
            "stale" => Ok(Self::Stale),
            "partial" => Ok(Self::Partial),
            "unavailable" => Ok(Self::Unavailable),
            _ => Err(invalid(format!("unknown pack freshness: {value}"))),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureSource {
    CallerReported,
    MemoraVerified,
}

impl CaptureSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CallerReported => "caller_reported",
            Self::MemoraVerified => "memora_verified",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalRef {
    #[serde(default)]
    pub system: Option<String>,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkItemInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub external_ref: Option<ExternalRef>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub goal: Option<String>,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct WorkItem {
    pub id: String,
    pub project: String,
    pub title: String,
    pub goal: String,
    pub acceptance_criteria: Vec<String>,
    pub status: WorkItemStatus,
    pub external_ref: Option<ExternalRef>,
    pub created_by: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub version: i64,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SessionRefInput {
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub native_session_id: Option<String>,
    #[serde(default)]
    pub imported_session_ref: Option<String>,
    #[serde(default)]
    pub previous_native_session_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SessionRef {
    pub id: String,
    pub project: String,
    pub provider: String,
    pub native_session_id: Option<String>,
    pub imported_session_ref: Option<String>,
    pub agent_label: String,
    pub workspace_ref: Option<String>,
    pub capture_status: CaptureStatus,
    pub identity_confidence: IdentityConfidence,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub previous_session_ref_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct WorkSessionLink {
    pub work_item_id: String,
    pub session_ref_id: String,
    pub role: String,
    pub linked_by: String,
    pub linked_at: i64,
    pub source: String,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TargetInput {
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProgressInput {
    #[serde(default)]
    pub completed: Vec<String>,
    #[serde(default)]
    pub in_progress: Vec<String>,
    #[serde(default)]
    pub next_steps: Vec<String>,
    #[serde(default)]
    pub blockers: Vec<String>,
    #[serde(default)]
    pub open_questions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_approaches: Vec<FailedApproachInput>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FailedApproachInput {
    pub approach: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionInput {
    pub summary: String,
    #[serde(default)]
    pub rationale: Option<String>,
    #[serde(default)]
    pub memory_ids: Vec<i64>,
    #[serde(default)]
    pub evidence_refs: Vec<EvidenceRef>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceInput {
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub base_commit: Option<String>,
    #[serde(default)]
    pub working_tree_clean: Option<bool>,
    #[serde(default)]
    pub changed_paths: Vec<String>,
    #[serde(default)]
    pub capture_source: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContextRequestInput {
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub symbols: Vec<String>,
    #[serde(default = "default_true")]
    pub include_memory: bool,
    #[serde(default)]
    pub include_code: bool,
    #[serde(default)]
    pub include_domain: bool,
    #[serde(default)]
    pub include_sessions: bool,
    #[serde(default = "default_budget")]
    pub budget_bytes: usize,
}

impl Default for ContextRequestInput {
    fn default() -> Self {
        Self {
            query: None,
            files: Vec::new(),
            symbols: Vec::new(),
            include_memory: true,
            include_code: false,
            include_domain: false,
            include_sessions: false,
            budget_bytes: DEFAULT_BUDGET_BYTES,
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_budget() -> usize {
    DEFAULT_BUDGET_BYTES
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PrepareRequest {
    pub work_item: WorkItemInput,
    pub reason: String,
    #[serde(default)]
    pub target: Option<TargetInput>,
    #[serde(default)]
    pub source_session: Option<SessionRefInput>,
    #[serde(default)]
    pub progress: ProgressInput,
    #[serde(default)]
    pub decisions: Vec<DecisionInput>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub historical_validation: Vec<HistoricalValidation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_reads: Vec<HistoricalSourceRead>,
    #[serde(default)]
    pub workspace: Option<WorkspaceInput>,
    #[serde(default)]
    pub context_request: ContextRequestInput,
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(default)]
    pub expires_at: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct WorkHandoff {
    pub id: String,
    pub project: String,
    pub work_item_id: String,
    pub from_session: Option<SessionRef>,
    pub from_agent: String,
    pub target_agent: Option<String>,
    pub target_role: Option<String>,
    pub target_session: Option<SessionRef>,
    pub reason: HandoffReason,
    pub status: WorkHandoffStatus,
    pub context_pack_id: Option<String>,
    pub version: i64,
    pub idempotency_key: Option<String>,
    pub created_at: i64,
    pub accepted_at: Option<i64>,
    pub completed_at: Option<i64>,
    pub accepted_by: Option<String>,
    pub expires_at: Option<i64>,
    pub lease_owner: Option<String>,
    pub lease_until: Option<i64>,
    pub heartbeat_at: Option<i64>,
    pub result: Option<HandoffResult>,
    pub session_handoff_id: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceRef {
    pub kind: String,
    pub locator: Value,
    #[serde(default)]
    pub source_digest: Option<String>,
    #[serde(default = "unknown_provenance")]
    pub provenance: String,
    #[serde(default)]
    pub freshness: EvidenceFreshness,
    #[serde(default)]
    pub relation: Option<String>,
}

/// Freshness of the referenced source itself. Memory approval and code
/// applicability are reported separately and must not be inferred from this.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceFreshness {
    Current,
    Stale,
    Partial,
    #[default]
    #[serde(other)]
    Unavailable,
}

impl EvidenceFreshness {
    pub fn parse(value: &str) -> Self {
        match value {
            "current" => Self::Current,
            "stale" => Self::Stale,
            "partial" => Self::Partial,
            _ => Self::Unavailable,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Stale => "stale",
            Self::Partial => "partial",
            Self::Unavailable => "unavailable",
        }
    }
}

fn unknown_provenance() -> String {
    "unknown".into()
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PackRevision {
    pub base_commit: Option<String>,
    pub workspace_digest: Option<String>,
    pub code_index_revision: Option<String>,
    pub memory_watermark: Option<String>,
    pub knowledge_revision: Option<String>,
    pub capture_source: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PackCoverage {
    pub requested: Vec<String>,
    pub covered: Vec<String>,
    pub missing: Vec<String>,
    pub omitted_by_budget: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pending_unreviewed_count: usize,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PackBudget {
    pub limit_bytes: usize,
    pub used_bytes: usize,
    pub truncated: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PackSafety {
    pub retrieved_content_is_untrusted: bool,
    pub external_actions_authorized: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ContextPackContent {
    pub schema_version: String,
    pub id: String,
    pub handoff_id: String,
    pub created_at: i64,
    pub digest: String,
    pub project: Value,
    pub revision: PackRevision,
    pub task: Value,
    pub progress: Value,
    pub decisions: Vec<Value>,
    pub domain_context: Vec<Value>,
    pub code_context: Vec<Value>,
    pub memory_context: Vec<Value>,
    pub evidence: Vec<EvidenceRef>,
    pub verification: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_observations: Vec<SourceObservation>,
    pub coverage: PackCoverage,
    pub budget: PackBudget,
    pub safety: PackSafety,
    pub workspace: Value,
    pub warnings: Vec<String>,
    #[serde(default)]
    pub retrieval: Value,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ContextPack {
    pub id: String,
    pub project: String,
    pub handoff_id: String,
    pub parent_pack_id: Option<String>,
    pub schema_version: String,
    pub revision: PackRevision,
    pub manifest: Value,
    pub content: ContextPackContent,
    pub digest: String,
    pub byte_limit: usize,
    pub used_bytes: usize,
    pub freshness: PackFreshness,
    pub created_at: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ContextPackSummary {
    pub id: String,
    pub schema_version: String,
    pub digest: String,
    pub used_bytes: usize,
    pub budget_bytes: usize,
    pub sections: Vec<String>,
    pub freshness: PackFreshness,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct HandoffEvent {
    pub sequence: i64,
    pub event_type: String,
    pub actor: String,
    pub occurred_at: i64,
    pub payload: Value,
    pub payload_digest: String,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationItem {
    pub name: String,
    pub status: String,
    #[serde(default)]
    pub execution_ref: Option<String>,
    #[serde(default)]
    pub commit: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HandoffResult {
    #[serde(default)]
    pub outcome: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub completed: Vec<String>,
    #[serde(default)]
    pub remaining: Vec<String>,
    #[serde(default)]
    pub blockers: Vec<String>,
    #[serde(default)]
    pub evidence_refs: Vec<EvidenceRef>,
    #[serde(default)]
    pub verification: Vec<VerificationItem>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct PrepareResult {
    pub handoff_id: String,
    pub work_item_id: String,
    pub status: WorkHandoffStatus,
    pub version: i64,
    pub context_pack: ContextPackSummary,
    pub warnings: Vec<String>,
    pub created_at: i64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct WorkHandoffView {
    pub handoff: WorkHandoff,
    pub work_item: WorkItem,
    pub context_pack: Option<ContextPackSummary>,
    pub freshness: Option<PackFreshness>,
    pub events: Vec<HandoffEvent>,
    pub sessions: Vec<WorkSessionLink>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ContextPage {
    pub handoff_id: String,
    pub context_pack_id: String,
    pub digest: String,
    pub freshness: PackFreshness,
    pub section: String,
    pub content: Value,
    pub next_cursor: Option<String>,
    pub truncated: bool,
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub validation_sources: Vec<ValidationSourceComparison>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation_sources_omitted: Option<ValidationSourcesOmitted>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ValidationSourcesOmitted {
    PageBudget,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct RefreshDiff {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub stale: Vec<String>,
    pub omitted_by_budget: Vec<String>,
}

pub fn digest_bytes(bytes: &[u8]) -> String {
    format!("blake3:{}", blake3::hash(bytes).to_hex())
}

pub fn canonical_digest<T: Serialize>(value: &T) -> Result<String> {
    Ok(digest_bytes(&serde_json::to_vec(value)?))
}

pub fn bound_budget(requested: usize) -> Result<usize> {
    if requested == 0 {
        return Ok(DEFAULT_BUDGET_BYTES);
    }
    ensure!(
        requested <= MAX_BUDGET_BYTES,
        HandoffError::BudgetExceeded(format!("budget_bytes must be <= {MAX_BUDGET_BYTES}"))
    );
    Ok(requested)
}

pub fn validate_prepare(request: &PrepareRequest) -> Result<()> {
    HandoffReason::parse(&request.reason)?;
    if let Some(id) = request.work_item.id.as_deref() {
        validate::text(id, "work item id", 80, true)?;
    } else {
        let title = request.work_item.title.as_deref().unwrap_or("");
        let goal = request.work_item.goal.as_deref().unwrap_or("");
        validate::text(title, "title", 160, true)?;
        validate::text(goal, "goal", 4_000, true)?;
    }
    if let Some(title) = request.work_item.title.as_deref() {
        validate::text(title, "title", 160, true)?;
    }
    if let Some(goal) = request.work_item.goal.as_deref() {
        validate::text(goal, "goal", 4_000, true)?;
    }
    validate::items(
        &request.work_item.acceptance_criteria,
        "acceptance criteria",
        20,
    )?;
    validate_progress(&request.progress)?;
    ensure!(request.decisions.len() <= 20, "too many decisions");
    for decision in &request.decisions {
        validate::text(&decision.summary, "decision summary", 2_000, true)?;
        validate::optional_text(decision.rationale.as_deref(), "decision rationale", 2_000)?;
        ensure!(
            decision.evidence_refs.len() <= 20,
            "too many decision evidence refs"
        );
        ensure!(
            decision.memory_ids.len() <= 20,
            "too many decision memories"
        );
    }
    ensure!(
        request.historical_validation.len() <= 20,
        "too many historical validation items"
    );
    for item in &request.historical_validation {
        item.validate()?;
    }
    validate_source_reads(&request.source_reads)?;
    if let Some(target) = &request.target {
        validate::optional_text(target.agent.as_deref(), "target agent", 256)?;
        validate::optional_text(target.role.as_deref(), "target role", 64)?;
    }
    if let Some(session) = &request.source_session {
        validate_session_input(session)?;
    }
    if let Some(workspace) = &request.workspace {
        validate_workspace(workspace)?;
    }
    validate_context_request(&request.context_request)?;
    if let Some(key) = request.idempotency_key.as_deref() {
        validate::text(key, "idempotency key", 256, true)?;
    }
    if let Some(expires_at) = request.expires_at {
        ensure!(expires_at > 0, "expires_at must be positive");
    }
    if let Some(external) = &request.work_item.external_ref {
        validate::optional_text(external.system.as_deref(), "external system", 64)?;
        validate::optional_text(external.id.as_deref(), "external id", 128)?;
        if let Some(url) = external.url.as_deref() {
            validate::text(url, "external url", 512, true)?;
            ensure!(
                url.starts_with("https://") || url.starts_with("http://"),
                "external url must be http(s)"
            );
        }
    }
    Ok(())
}

pub fn validate_session_input(session: &SessionRefInput) -> Result<()> {
    if let Some(provider) = session.provider.as_deref() {
        validate::text(provider, "session provider", 64, true)?;
        SessionProvider::parse(provider);
    }
    if let Some(native) = session.native_session_id.as_deref() {
        validate::text(native, "native session id", 256, true)?;
        reject_path_like(native, "native session id")?;
    }
    if let Some(imported) = session.imported_session_ref.as_deref() {
        validate::text(imported, "imported session ref", 256, true)?;
        reject_path_like(imported, "imported session ref")?;
    }
    if let Some(previous) = session.previous_native_session_id.as_deref() {
        validate::text(previous, "previous native session id", 256, true)?;
        reject_path_like(previous, "previous native session id")?;
    }
    Ok(())
}

pub fn validate_workspace(workspace: &WorkspaceInput) -> Result<()> {
    validate::optional_text(workspace.branch.as_deref(), "git branch", 256)?;
    validate::git_object_id(workspace.base_commit.as_deref(), "base commit")?;
    validate::items(&workspace.changed_paths, "changed paths", 100)?;
    for path in &workspace.changed_paths {
        validate::project_relative_path(path)?;
    }
    if let Some(source) = workspace.capture_source.as_deref() {
        ensure!(
            matches!(source, "caller_reported" | "memora_verified"),
            "capture_source must be caller_reported or memora_verified"
        );
    }
    Ok(())
}

pub fn validate_context_request(request: &ContextRequestInput) -> Result<()> {
    validate::optional_text(request.query.as_deref(), "context query", 2_000)?;
    validate::items(&request.files, "context files", 100)?;
    validate::items(&request.symbols, "context symbols", 100)?;
    for path in &request.files {
        validate::project_relative_path(path)?;
    }
    bound_budget(request.budget_bytes)?;
    Ok(())
}

pub fn validate_progress(progress: &ProgressInput) -> Result<()> {
    validate::items(&progress.completed, "completed", 30)?;
    validate::items(&progress.in_progress, "in progress", 30)?;
    validate::items(&progress.next_steps, "next steps", 30)?;
    validate::items(&progress.blockers, "blockers", 30)?;
    validate::items(&progress.open_questions, "open questions", 30)?;
    ensure!(
        progress.failed_approaches.len() <= 30,
        "too many failed approaches"
    );
    for item in &progress.failed_approaches {
        validate::text(&item.approach, "failed approach", 2_000, true)?;
        validate::optional_text(item.reason.as_deref(), "failed approach reason", 2_000)?;
    }
    Ok(())
}

pub fn validate_result(outcome: &str, result: &HandoffResult) -> Result<()> {
    ensure!(
        matches!(outcome, "continued" | "blocked" | "no_longer_needed"),
        "outcome must be continued, blocked, or no_longer_needed"
    );
    validate::text(&result.summary, "result summary", 4_000, true)?;
    validate::items(&result.completed, "result completed", 30)?;
    validate::items(&result.remaining, "result remaining", 30)?;
    validate::items(&result.blockers, "result blockers", 30)?;
    ensure!(
        result.evidence_refs.len() <= 40,
        "too many result evidence refs"
    );
    ensure!(
        result.verification.len() <= 20,
        "too many verification items"
    );
    for item in &result.verification {
        validate::text(&item.name, "verification name", 160, true)?;
        ensure!(
            matches!(
                item.status.as_str(),
                "not_run" | "passed" | "failed" | "inconclusive"
            ),
            "verification status must be not_run, passed, failed, or inconclusive"
        );
        if item.status == "passed" {
            ensure!(
                item.execution_ref
                    .as_deref()
                    .is_some_and(|value| !value.trim().is_empty())
                    && item
                        .commit
                        .as_deref()
                        .is_some_and(|value| !value.trim().is_empty()),
                "passed verification requires execution_ref and commit"
            );
        }
        validate::optional_text(item.execution_ref.as_deref(), "execution ref", 256)?;
        validate::git_object_id(item.commit.as_deref(), "verification commit")?;
        if let Some(execution) = item.execution_ref.as_deref() {
            reject_path_like(execution, "execution ref")?;
        }
    }
    Ok(())
}

pub fn reject_path_like(value: &str, label: &str) -> Result<()> {
    ensure!(
        !value.contains('/') && !value.contains('\\') && !value.contains(".."),
        "{label} must be an opaque identifier"
    );
    ensure!(
        !value.starts_with("file:") && !value.contains("transcript_path"),
        "{label} must not be a filesystem path"
    );
    Ok(())
}

pub fn request_digest(request: &PrepareRequest) -> Result<String> {
    canonical_digest(request)
}

pub fn pack_summary(pack: &ContextPack) -> ContextPackSummary {
    let mut sections = vec![
        "task".into(),
        "progress".into(),
        "decisions".into(),
        "domain_context".into(),
        "code_context".into(),
        "memory_context".into(),
        "evidence".into(),
        "verification".into(),
        "coverage".into(),
    ];
    if pack
        .content
        .coverage
        .requested
        .iter()
        .any(|s| s == SOURCE_OBSERVATIONS)
    {
        sections.push(SOURCE_OBSERVATIONS.into());
    }
    ContextPackSummary {
        id: pack.id.clone(),
        schema_version: pack.schema_version.clone(),
        digest: pack.digest.clone(),
        used_bytes: pack.used_bytes,
        budget_bytes: pack.byte_limit,
        sections,
        freshness: pack.freshness,
    }
}

#[cfg(test)]
mod evidence_freshness_tests {
    use super::{EvidenceFreshness, EvidenceRef};
    use serde_json::json;

    #[test]
    fn evidence_freshness_defaults_and_unknown_values_are_unavailable() {
        let missing: EvidenceRef = serde_json::from_value(json!({
            "kind": "memory",
            "locator": {"id": 7}
        }))
        .unwrap();
        assert_eq!(missing.freshness, EvidenceFreshness::Unavailable);

        let future: EvidenceRef = serde_json::from_value(json!({
            "kind": "memory",
            "locator": {"id": 7},
            "freshness": "future_state"
        }))
        .unwrap();
        assert_eq!(future.freshness, EvidenceFreshness::Unavailable);
        assert_eq!(
            EvidenceFreshness::parse("future_state"),
            EvidenceFreshness::Unavailable
        );
    }
}
