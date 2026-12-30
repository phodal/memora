//! Checkpoint domain values independent of persistence and correlation.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    Proposed,
    Confirmed,
    Rejected,
}

impl ReviewStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Proposed => "proposed",
            Self::Confirmed => "confirmed",
            Self::Rejected => "rejected",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "proposed" => Ok(Self::Proposed),
            "confirmed" | "approve" | "approved" => Ok(Self::Confirmed),
            "rejected" | "reject" => Ok(Self::Rejected),
            _ => anyhow::bail!("review status must be proposed, confirmed or rejected"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Low,
    Medium,
    High,
    Explicit,
}

impl Confidence {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Explicit => "explicit",
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "explicit" => Ok(Self::Explicit),
            "high" => Ok(Self::High),
            "medium" => Ok(Self::Medium),
            "low" => Ok(Self::Low),
            _ => anyhow::bail!("confidence must be explicit, high, medium or low"),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CheckpointSlice {
    pub session_id: String,
    pub agent: Option<String>,
    pub turn_id: Option<String>,
    pub turn_index: Option<i64>,
    pub prompt_text: Option<String>,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub evidence_path: Option<String>,
    pub evidence_position: Option<String>,
    pub evidence_hash: Option<String>,
    pub cwd: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CheckpointChange {
    pub path: String,
    pub hunk_digest: Option<String>,
    pub blob_digest: Option<String>,
    pub symbol_name: Option<String>,
    pub stable_id: Option<String>,
    pub change_kind: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CheckpointValidation {
    pub kind: String,
    pub command: Option<String>,
    pub check_identity: Option<String>,
    pub status: String,
    #[serde(default)]
    pub target_paths: Vec<String>,
    pub recorded_at: Option<i64>,
    pub evidence_ref: Option<String>,
}

/// Portable validation evidence projected from a work checkpoint.
///
/// Checkpoint validation records predate input binding. The projection keeps
/// the original result while making that missing binding explicit, so callers
/// cannot treat a historical `passed` result as proof for the current tree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationEvidence {
    pub kind: String,
    pub command_summary: Option<String>,
    pub check_identity: Option<String>,
    pub status: String,
    pub target_paths: Vec<String>,
    pub recorded_at: Option<i64>,
    pub report_ref: Option<String>,
    pub input_digest: Option<String>,
    pub input_binding: ValidationInputBinding,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValidationInputBinding {
    Bound,
    #[default]
    Unbound,
}

impl CheckpointValidation {
    /// Project the legacy checkpoint row into the shared evidence contract.
    /// Existing rows have no input digest, so they are always unbound.
    pub fn to_evidence(&self) -> ValidationEvidence {
        ValidationEvidence {
            kind: self.kind.clone(),
            command_summary: self.command.clone(),
            check_identity: self.check_identity.clone(),
            status: self.status.clone(),
            target_paths: self.target_paths.clone(),
            recorded_at: self.recorded_at,
            report_ref: self.evidence_ref.clone(),
            input_digest: None,
            input_binding: ValidationInputBinding::Unbound,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CheckpointCommit {
    pub commit_sha: String,
    pub repo: Option<String>,
    pub confidence: String,
    pub confidence_reason: Option<String>,
    pub trailer_key: Option<String>,
    pub review_status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CheckpointPr {
    pub provider: String,
    pub pr_number: i64,
    pub pr_url: Option<String>,
    pub title: Option<String>,
    pub state: Option<String>,
    pub head_branch: Option<String>,
    pub base_branch: Option<String>,
    pub head_sha: Option<String>,
    pub merge_commit_sha: Option<String>,
    pub confidence: String,
    pub review_status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CheckpointAudit {
    pub at: i64,
    pub actor: String,
    pub action: String,
    pub detail: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkCheckpoint {
    pub id: String,
    pub project: String,
    pub work_item_id: Option<String>,
    pub intent: String,
    pub branch: Option<String>,
    pub review_status: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub source: String,
    pub external_id: Option<String>,
    pub cwd: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CheckpointView {
    #[serde(flatten)]
    pub checkpoint: WorkCheckpoint,
    pub slices: Vec<CheckpointSlice>,
    pub changes: Vec<CheckpointChange>,
    pub validations: Vec<CheckpointValidation>,
    pub commits: Vec<CheckpointCommit>,
    pub pull_requests: Vec<CheckpointPr>,
    pub audit: Vec<CheckpointAudit>,
}

#[derive(Clone, Debug, Default)]
pub struct CheckpointDraft {
    pub id: Option<String>,
    pub work_item_id: Option<String>,
    pub intent: String,
    pub branch: Option<String>,
    pub source: String,
    pub external_id: Option<String>,
    pub cwd: Option<String>,
    pub slices: Vec<CheckpointSlice>,
    pub changes: Vec<CheckpointChange>,
    pub validations: Vec<CheckpointValidation>,
    pub commits: Vec<CheckpointCommit>,
    pub pull_requests: Vec<CheckpointPr>,
}

#[derive(Clone, Debug)]
pub struct CommitSnapshot {
    pub sha: String,
    pub timestamp: i64,
    pub message: String,
    pub files: Vec<String>,
    pub branch: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SessionCandidate {
    pub checkpoint_id: Option<String>,
    pub session_id: String,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub cwd: Option<String>,
    pub files: Vec<String>,
    pub intent: String,
    pub agent: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CorrelationHit {
    pub checkpoint_id: String,
    pub commit_sha: String,
    pub confidence: String,
    pub confidence_reason: String,
    pub trailer_key: Option<String>,
    pub review_status: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct CorrelateReport {
    pub scanned_commits: usize,
    pub created_checkpoints: usize,
    pub links: Vec<CorrelationHit>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct EntireImportReport {
    pub imported: Vec<String>,
    pub skipped_transcripts: usize,
    pub skipped: usize,
    pub refs: Vec<String>,
}
