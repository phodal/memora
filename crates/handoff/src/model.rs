use crate::validate;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

pub const ENVELOPE_SCHEMA: &str = "memora.handoff-envelope/v1";
pub const GIT_REF_PREFIX: &str = "refs/memora/handoffs/";

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HandoffStatus {
    #[default]
    Open,
    Accepted,
    Consumed,
    Cancelled,
    Expired,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HandoffOutcomeStatus {
    Completed,
    Rejected,
}

impl HandoffOutcomeStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Rejected => "rejected",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "completed" => Ok(Self::Completed),
            "rejected" => Ok(Self::Rejected),
            _ => anyhow::bail!("unknown handoff outcome: {value}"),
        }
    }
}

impl HandoffStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Accepted => "accepted",
            Self::Consumed => "consumed",
            Self::Cancelled => "cancelled",
            Self::Expired => "expired",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "open" => Ok(Self::Open),
            "accepted" => Ok(Self::Accepted),
            "consumed" => Ok(Self::Consumed),
            "cancelled" => Ok(Self::Cancelled),
            "expired" => Ok(Self::Expired),
            _ => anyhow::bail!("unknown handoff status: {value}"),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct TargetConstraints {
    #[serde(default)]
    pub allowed_agent_ids: Vec<String>,
    #[serde(default)]
    pub required_capabilities: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct HandoffDraft {
    pub source_session_id: String,
    pub source_agent_id: String,
    #[serde(default)]
    pub source_runtime: Option<String>,
    #[serde(default)]
    pub target: TargetConstraints,
    pub objective: String,
    pub summary: String,
    #[serde(default)]
    pub decisions: Vec<String>,
    #[serde(default)]
    pub pending_steps: Vec<String>,
    #[serde(default)]
    pub blockers: Vec<String>,
    #[serde(default)]
    pub changed_files: Vec<String>,
    #[serde(default)]
    pub artifact_refs: Vec<String>,
    pub source_sequence: i64,
    #[serde(default)]
    pub source_checkpoint: Option<String>,
    #[serde(default)]
    pub git_branch: Option<String>,
    #[serde(default)]
    pub base_commit: Option<String>,
    #[serde(default)]
    pub head_commit: Option<String>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(default)]
    pub expires_at: Option<i64>,
}

impl HandoffDraft {
    pub fn normalize(&mut self) {
        self.source_session_id = self.source_session_id.trim().to_string();
        self.source_agent_id = self.source_agent_id.trim().to_string();
        self.source_runtime = trim_opt(self.source_runtime.take());
        self.objective = self.objective.trim().to_string();
        self.summary = self.summary.trim().to_string();
        self.source_checkpoint = trim_opt(self.source_checkpoint.take());
        self.git_branch = trim_opt(self.git_branch.take());
        self.base_commit = trim_opt(self.base_commit.take());
        self.head_commit = trim_opt(self.head_commit.take());
        self.idempotency_key = trim_opt(self.idempotency_key.take());
    }

    pub fn validate(&self) -> Result<()> {
        validate::text(&self.source_session_id, "source session", 512, true)?;
        validate::text(&self.source_agent_id, "source agent", 256, true)?;
        validate::optional_text(self.source_runtime.as_deref(), "source runtime", 128)?;
        ensure!(
            self.source_sequence >= 0,
            "source sequence must be non-negative"
        );
        validate::text(&self.objective, "objective", 8_000, true)?;
        validate::text(&self.summary, "summary", 16_000, true)?;
        validate::items(&self.decisions, "decisions", 64)?;
        validate::items(&self.pending_steps, "pending steps", 64)?;
        validate::items(&self.blockers, "blockers", 64)?;
        validate::items(&self.changed_files, "changed files", 256)?;
        validate::items(&self.artifact_refs, "artifact references", 256)?;
        validate::items(&self.target.allowed_agent_ids, "allowed agents", 64)?;
        validate::items(&self.target.required_capabilities, "capabilities", 64)?;
        for path in &self.changed_files {
            validate::project_relative_path(path)?;
        }
        validate::optional_text(self.source_checkpoint.as_deref(), "source checkpoint", 256)?;
        validate::optional_text(self.git_branch.as_deref(), "git branch", 256)?;
        validate::git_object_id(self.base_commit.as_deref(), "base commit")?;
        validate::git_object_id(self.head_commit.as_deref(), "head commit")?;
        if let Some(key) = &self.idempotency_key {
            validate::text(key, "idempotency key", 256, true)?;
        }
        if let Some(expires_at) = self.expires_at {
            ensure!(expires_at > 0, "expires_at must be positive");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Handoff {
    pub id: i64,
    pub project: String,
    pub portable_id: String,
    pub source_session_id: String,
    pub source_agent_id: String,
    pub source_runtime: Option<String>,
    pub target: TargetConstraints,
    pub objective: String,
    pub summary: String,
    pub decisions: Vec<String>,
    pub pending_steps: Vec<String>,
    pub blockers: Vec<String>,
    pub changed_files: Vec<String>,
    pub artifact_refs: Vec<String>,
    pub source_sequence: i64,
    pub source_checkpoint: Option<String>,
    pub git_branch: Option<String>,
    pub base_commit: Option<String>,
    pub head_commit: Option<String>,
    pub content_hash: String,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub status: HandoffStatus,
    pub accepted_at: Option<i64>,
    pub accepted_by: Option<String>,
    pub successor_session_id: Option<String>,
    pub idempotency_key: Option<String>,
    pub context_pack: Option<serde_json::Value>,
    pub context_pack_digest: Option<String>,
    pub context_pack_created_at: Option<i64>,
    pub outcome_status: Option<HandoffOutcomeStatus>,
    pub outcome: Option<serde_json::Value>,
    pub outcome_at: Option<i64>,
    pub outcome_by: Option<String>,
}

impl Handoff {
    pub fn payload(&self) -> HandoffPayload {
        HandoffPayload {
            portable_id: self.portable_id.clone(),
            source_session_id: self.source_session_id.clone(),
            source_agent_id: self.source_agent_id.clone(),
            source_runtime: self.source_runtime.clone(),
            target: self.target.clone(),
            objective: self.objective.clone(),
            summary: self.summary.clone(),
            decisions: self.decisions.clone(),
            pending_steps: self.pending_steps.clone(),
            blockers: self.blockers.clone(),
            changed_files: self.changed_files.clone(),
            artifact_refs: self.artifact_refs.clone(),
            source_sequence: self.source_sequence,
            source_checkpoint: self.source_checkpoint.clone(),
            git_branch: self.git_branch.clone(),
            base_commit: self.base_commit.clone(),
            head_commit: self.head_commit.clone(),
            content_hash: self.content_hash.clone(),
            created_at: self.created_at,
            expires_at: self.expires_at,
            idempotency_key: self.idempotency_key.clone(),
        }
    }

    pub fn draft(&self) -> HandoffDraft {
        HandoffDraft {
            source_session_id: self.source_session_id.clone(),
            source_agent_id: self.source_agent_id.clone(),
            source_runtime: self.source_runtime.clone(),
            target: self.target.clone(),
            objective: self.objective.clone(),
            summary: self.summary.clone(),
            decisions: self.decisions.clone(),
            pending_steps: self.pending_steps.clone(),
            blockers: self.blockers.clone(),
            changed_files: self.changed_files.clone(),
            artifact_refs: self.artifact_refs.clone(),
            source_sequence: self.source_sequence,
            source_checkpoint: self.source_checkpoint.clone(),
            git_branch: self.git_branch.clone(),
            base_commit: self.base_commit.clone(),
            head_commit: self.head_commit.clone(),
            idempotency_key: self.idempotency_key.clone(),
            expires_at: self.expires_at,
        }
    }
}

/// Portable handoff body. Local SQLite ids and absolute project paths stay out.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct HandoffPayload {
    pub portable_id: String,
    pub source_session_id: String,
    pub source_agent_id: String,
    #[serde(default)]
    pub source_runtime: Option<String>,
    #[serde(default)]
    pub target: TargetConstraints,
    pub objective: String,
    pub summary: String,
    #[serde(default)]
    pub decisions: Vec<String>,
    #[serde(default)]
    pub pending_steps: Vec<String>,
    #[serde(default)]
    pub blockers: Vec<String>,
    #[serde(default)]
    pub changed_files: Vec<String>,
    #[serde(default)]
    pub artifact_refs: Vec<String>,
    pub source_sequence: i64,
    #[serde(default)]
    pub source_checkpoint: Option<String>,
    #[serde(default)]
    pub git_branch: Option<String>,
    #[serde(default)]
    pub base_commit: Option<String>,
    #[serde(default)]
    pub head_commit: Option<String>,
    pub content_hash: String,
    pub created_at: i64,
    #[serde(default)]
    pub expires_at: Option<i64>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

impl HandoffPayload {
    pub fn draft(&self) -> HandoffDraft {
        HandoffDraft {
            source_session_id: self.source_session_id.clone(),
            source_agent_id: self.source_agent_id.clone(),
            source_runtime: self.source_runtime.clone(),
            target: self.target.clone(),
            objective: self.objective.clone(),
            summary: self.summary.clone(),
            decisions: self.decisions.clone(),
            pending_steps: self.pending_steps.clone(),
            blockers: self.blockers.clone(),
            changed_files: self.changed_files.clone(),
            artifact_refs: self.artifact_refs.clone(),
            source_sequence: self.source_sequence,
            source_checkpoint: self.source_checkpoint.clone(),
            git_branch: self.git_branch.clone(),
            base_commit: self.base_commit.clone(),
            head_commit: self.head_commit.clone(),
            idempotency_key: self.idempotency_key.clone(),
            expires_at: self.expires_at,
        }
    }

    pub fn validate(&self) -> Result<()> {
        validate::portable_id(&self.portable_id)?;
        self.draft().validate()?;
        validate::text(&self.content_hash, "content hash", 80, true)?;
        ensure!(self.created_at > 0, "created_at must be positive");
        let expected = content_hash(&self.draft())?;
        ensure!(
            self.content_hash == expected,
            "handoff content hash mismatch"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct HandoffEnvelope {
    pub schema_version: String,
    pub digest: String,
    pub payload: HandoffPayload,
}

pub fn content_hash(draft: &HandoffDraft) -> Result<String> {
    let canonical = serde_json::to_vec(&CanonicalDraft::from(draft))?;
    Ok(format!("blake3:{}", blake3::hash(&canonical).to_hex()))
}

pub fn envelope_digest(payload: &HandoffPayload) -> Result<String> {
    let canonical = serde_json::to_vec(payload)?;
    Ok(format!("blake3:{}", blake3::hash(&canonical).to_hex()))
}

#[derive(Serialize)]
struct CanonicalDraft<'a> {
    source_session_id: &'a str,
    source_agent_id: &'a str,
    source_runtime: &'a Option<String>,
    target: &'a TargetConstraints,
    objective: &'a str,
    summary: &'a str,
    decisions: &'a [String],
    pending_steps: &'a [String],
    blockers: &'a [String],
    changed_files: &'a [String],
    artifact_refs: &'a [String],
    source_sequence: i64,
    source_checkpoint: &'a Option<String>,
    git_branch: &'a Option<String>,
    base_commit: &'a Option<String>,
    head_commit: &'a Option<String>,
    idempotency_key: &'a Option<String>,
    expires_at: Option<i64>,
}

impl<'a> From<&'a HandoffDraft> for CanonicalDraft<'a> {
    fn from(draft: &'a HandoffDraft) -> Self {
        Self {
            source_session_id: draft.source_session_id.trim(),
            source_agent_id: draft.source_agent_id.trim(),
            source_runtime: &draft.source_runtime,
            target: &draft.target,
            objective: draft.objective.trim(),
            summary: draft.summary.trim(),
            decisions: &draft.decisions,
            pending_steps: &draft.pending_steps,
            blockers: &draft.blockers,
            changed_files: &draft.changed_files,
            artifact_refs: &draft.artifact_refs,
            source_sequence: draft.source_sequence,
            source_checkpoint: &draft.source_checkpoint,
            git_branch: &draft.git_branch,
            base_commit: &draft.base_commit,
            head_commit: &draft.head_commit,
            idempotency_key: &draft.idempotency_key,
            expires_at: draft.expires_at,
        }
    }
}

fn trim_opt(value: Option<String>) -> Option<String> {
    value
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
}

pub fn new_portable_id(now: i64, draft: &HandoffDraft, nonce: u64) -> Result<String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&now.to_le_bytes());
    hasher.update(&nonce.to_le_bytes());
    hasher.update(draft.source_session_id.as_bytes());
    hasher.update(draft.objective.as_bytes());
    hasher.update(content_hash(draft)?.as_bytes());
    Ok(format!("ho_{}", &hasher.finalize().to_hex()[..32]))
}
