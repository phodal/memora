use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Episodic,
    Semantic,
    Procedural,
    Decision,
    Preference,
    Constraint,
    ClosedNegative,
}

impl Kind {
    pub fn infer(text: &str) -> Self {
        let t = text.to_lowercase();
        for (kind, clues) in [
            (
                Self::ClosedNegative,
                &[
                    "do not retry",
                    "rejected approach",
                    "closed negative",
                    "不再尝试",
                    "已否决",
                ][..],
            ),
            (
                Self::Constraint,
                &["must not", "do not ", "禁止", "不允许", "必须"][..],
            ),
            (Self::Preference, &["prefer ", "偏好", "习惯用"]),
            (
                Self::Decision,
                &["decided", "decision:", "决定", "采用", "迁移到"],
            ),
            (
                Self::Procedural,
                &["how to ", "cargo test", "go test", "步骤", "运行测试"],
            ),
        ] {
            if clues.iter().any(|s| t.contains(s)) {
                return kind;
            }
        }
        Self::Episodic
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    pub kind: Kind,
    pub content: String,
    /// Stable, single-valued property, e.g. build.toolchain
    pub topic: Option<String>,
    pub valid_until: Option<i64>,
    pub replaces: Option<i64>,
}

impl Proposal {
    pub(crate) fn validate(&self, now: i64) -> Result<()> {
        ensure!(
            !self.content.trim().is_empty() && self.content.len() <= 65536,
            "expected 1..65536 bytes"
        );
        ensure!(
            self.topic.as_ref().is_none_or(|s| !s.trim().is_empty()),
            "empty topic"
        );
        ensure!(self.valid_until.is_none_or(|t| t > now), "already expired");
        ensure!(!sensitive(&self.content), "possible secret");
        Ok(())
    }
}
pub use memora_storage::sensitive;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// Unreviewed source material in the local library projection.
    Source,
    Pending,
    Active,
    Superseded,
    Rejected,
    Revoked,
    Stale,
    Expired,
    /// Approved, but `valid_from` is still after the query time.
    Future,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Review {
    Approve,
    Reject,
    Revoke,
    Reopen,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Memory {
    pub id: i64,
    pub kind: Kind,
    pub content: String,
    pub topic: Option<String>,
    pub state: State,
    pub observed_at: i64,
    pub valid_from: Option<i64>,
    pub valid_until: Option<i64>,
    pub replaces: Option<i64>,
    pub sources: usize,
}
impl Memory {
    pub fn context_line(&self) -> String {
        format!("[#{}] {}\n", self.id, self.content)
    }
    pub(crate) fn transition(&self, action: Review, current: Option<i64>) -> Result<State> {
        use State::*;
        match (self.state, action) {
            (Pending, Review::Approve) => {
                ensure!(
                    current == self.replaces,
                    "topic conflict or obsolete replacement, current={current:?}"
                );
                Ok(Active)
            }
            (Pending, Review::Reject) => Ok(Rejected),
            (Active, Review::Revoke) => Ok(Revoked),
            (Rejected | Revoked, Review::Reopen) => Ok(Pending),
            _ => anyhow::bail!("invalid review of {:?}", self.state),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Evidence {
    pub agent: String,
    pub path: String,
    pub position: String,
    pub role: String,
    pub event_time: Option<String>,
    pub hash: String,
    pub live: bool,
}
#[derive(Debug, Serialize)]
pub struct Explanation {
    pub scope: &'static str,
    pub strength: crate::Strength,
    pub memory: Memory,
    pub evidence: Vec<Evidence>,
    pub audit: Vec<(i64, String, String)>,
    pub successors: Vec<i64>,
    pub observations: Vec<i64>,
    pub current_topic_owner: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<crate::LifecycleSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applicability: Option<crate::MemoryApplicability>,
}
// FTS unicode61 treats unspaced Chinese as one token. Index each Han character
// separately and use a phrase on lookup so adjacent characters stay adjacent.
pub(crate) fn tokens(s: &str) -> String {
    let mut t = String::new();
    for c in s.chars() {
        if ('\u{3400}'..='\u{9fff}').contains(&c) {
            t.extend([' ', c, ' ']);
        } else if c.is_alphanumeric() {
            t.push(c);
        } else {
            t.push(' ');
        }
    }
    t
}
pub fn query(s: &str) -> Result<String> {
    let parts: Vec<_> = s
        .split_whitespace()
        .map(tokens)
        .filter(|s| !s.trim().is_empty())
        .take(32)
        .map(|s| format!("\"{s}\""))
        .collect();
    ensure!(!parts.is_empty(), "no searchable words");
    Ok(parts.join(" OR "))
}
