//! Working-tree applicability for a memory, independent of review state.
use serde::{Deserialize, Serialize};

/// How a memory's claim was confirmed. This is independent from review state
/// and from whether its code anchors still match the current worktree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmationState {
    /// The claim has not been checked beyond ordinary proposal review.
    #[default]
    Unverified,
    /// The claim was observed in a source, session, or execution artifact.
    Observed,
    /// A user explicitly confirmed the claim.
    UserConfirmed,
}

impl ConfirmationState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unverified => "unverified",
            Self::Observed => "observed",
            Self::UserConfirmed => "user_confirmed",
        }
    }
}

/// Whether a memory still applies to the current working tree.
///
/// Review state (`active`, `pending`, …) answers whether a human accepted the
/// record. Applicability answers whether the code evidence it was bound to is
/// still present. Unanchored memories are [`Applicability::Unchecked`]: no code
/// locus was examined, so they must not be reported as code-verified `current`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Applicability {
    Current,
    Uncertain,
    Stale,
    #[default]
    Unchecked,
}

impl Applicability {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Uncertain => "uncertain",
            Self::Stale => "stale",
            Self::Unchecked => "unchecked",
        }
    }

    /// Default recall and hook injection withhold stale and unverifiable code-bound memories.
    pub fn withheld_from_default_recall(self) -> bool {
        matches!(self, Self::Stale | Self::Uncertain)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckedLocus {
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stable_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub symbol_name: String,
    pub kind: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryApplicability {
    pub id: i64,
    pub review_state: String,
    pub applicability: Applicability,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checked: Vec<CheckedLocus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unchecked: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stale: Vec<String>,
}

impl Default for MemoryApplicability {
    fn default() -> Self {
        Self::unchecked(0, "unknown")
    }
}

impl MemoryApplicability {
    pub fn unchecked(id: i64, review_state: impl Into<String>) -> Self {
        Self {
            id,
            review_state: review_state.into(),
            applicability: Applicability::Unchecked,
            reason: "no code locus was checked".into(),
            checked: Vec::new(),
            unchecked: vec!["memory has no code anchors".into()],
            stale: Vec::new(),
        }
    }
}
