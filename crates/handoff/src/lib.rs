//! Structured, project-scoped handoffs between agent sessions.
//!
//! A handoff carries task intent and safe references. It deliberately does not
//! carry provider credentials, MCP configuration, environment variables, or a
//! raw transcript. A successor runtime must authenticate and assemble its own
//! capabilities before accepting one.

use anyhow::{Context as _, Result, ensure};
use memora_storage::{Connection, apply_sql, sensitive};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::path::{Component, Path};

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

impl HandoffStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Accepted => "accepted",
            Self::Consumed => "consumed",
            Self::Cancelled => "cancelled",
            Self::Expired => "expired",
        }
    }

    fn from_str(value: &str) -> Result<Self> {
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

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct HandoffDraft {
    pub source_session_id: String,
    pub source_agent_id: String,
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
    pub source_checkpoint: Option<String>,
    pub idempotency_key: Option<String>,
}

impl HandoffDraft {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.source_session_id.trim().is_empty(),
            "source session is required"
        );
        ensure!(
            !self.source_agent_id.trim().is_empty(),
            "source agent is required"
        );
        ensure!(
            self.source_sequence >= 0,
            "source sequence must be non-negative"
        );
        ensure!(!self.objective.trim().is_empty(), "objective is required");
        ensure!(!self.summary.trim().is_empty(), "summary is required");
        ensure!(
            self.objective.chars().count() <= 8_000,
            "objective is too long"
        );
        ensure!(
            self.summary.chars().count() <= 16_000,
            "summary is too long"
        );
        ensure!(
            self.source_session_id.chars().count() <= 512,
            "source session is too long"
        );
        ensure!(
            self.source_agent_id.chars().count() <= 256,
            "source agent is too long"
        );
        for text in [&self.source_session_id, &self.source_agent_id] {
            ensure!(!text.contains('\0'), "handoff identifier contains NUL");
            ensure!(!sensitive(text), "possible secret in handoff identifier");
        }
        if let Some(checkpoint) = &self.source_checkpoint {
            ensure!(
                !checkpoint.trim().is_empty(),
                "source checkpoint must not be empty"
            );
            ensure!(
                checkpoint.chars().count() <= 512,
                "source checkpoint is too long"
            );
            ensure!(!checkpoint.contains('\0'), "source checkpoint contains NUL");
            ensure!(
                !sensitive(checkpoint),
                "possible secret in source checkpoint"
            );
        }
        ensure!(self.decisions.len() <= 64, "too many decisions");
        ensure!(self.pending_steps.len() <= 64, "too many pending steps");
        ensure!(self.blockers.len() <= 64, "too many blockers");
        ensure!(self.changed_files.len() <= 256, "too many changed files");
        ensure!(
            self.artifact_refs.len() <= 256,
            "too many artifact references"
        );
        ensure!(
            self.target.allowed_agent_ids.len() <= 64,
            "too many allowed agents"
        );
        ensure!(
            self.target.required_capabilities.len() <= 64,
            "too many capabilities"
        );

        for text in [&self.objective, &self.summary] {
            ensure!(!text.contains('\0'), "handoff text contains NUL");
            ensure!(!sensitive(text), "possible secret in handoff text");
        }
        for item in self
            .decisions
            .iter()
            .chain(&self.pending_steps)
            .chain(&self.blockers)
            .chain(&self.changed_files)
            .chain(&self.artifact_refs)
            .chain(&self.target.allowed_agent_ids)
            .chain(&self.target.required_capabilities)
        {
            ensure!(
                !item.trim().is_empty(),
                "handoff list items must not be empty"
            );
            ensure!(
                item.chars().count() <= 2_000,
                "handoff list item is too long"
            );
            ensure!(!item.contains('\0'), "handoff list item contains NUL");
            ensure!(!sensitive(item), "possible secret in handoff list item");
        }
        for path in &self.changed_files {
            ensure!(
                !Path::new(path).is_absolute(),
                "changed files must be project-relative"
            );
            ensure!(
                !Path::new(path).components().any(|component| {
                    matches!(
                        component,
                        Component::ParentDir | Component::RootDir | Component::Prefix(_)
                    )
                }),
                "changed files must stay within the project"
            );
        }
        if let Some(key) = &self.idempotency_key {
            ensure!(!key.trim().is_empty(), "idempotency key must not be empty");
            ensure!(key.chars().count() <= 256, "idempotency key is too long");
            ensure!(!key.contains('\0'), "idempotency key contains NUL");
            ensure!(!sensitive(key), "possible secret in idempotency key");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Handoff {
    pub id: i64,
    pub project: String,
    pub source_session_id: String,
    pub source_agent_id: String,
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
    pub created_at: i64,
    pub status: HandoffStatus,
    pub accepted_at: Option<i64>,
    pub accepted_by: Option<String>,
    pub successor_session_id: Option<String>,
}

pub struct HandoffStore<'a> {
    db: &'a Connection,
    project: &'a str,
}

impl<'a> HandoffStore<'a> {
    pub fn ensure_schema(db: &Connection) -> Result<()> {
        apply_sql(db, include_str!("schema.sql"))
    }

    pub fn new(db: &'a Connection, project: &'a str) -> Result<Self> {
        Self::ensure_schema(db)?;
        ensure!(!project.trim().is_empty(), "project is required");
        Ok(Self { db, project })
    }

    pub fn create(&self, draft: HandoffDraft, now: i64) -> Result<Handoff> {
        draft.validate()?;
        let target = serde_json::to_string(&draft.target)?;
        let decisions = serde_json::to_string(&draft.decisions)?;
        let pending_steps = serde_json::to_string(&draft.pending_steps)?;
        let blockers = serde_json::to_string(&draft.blockers)?;
        let changed_files = serde_json::to_string(&draft.changed_files)?;
        let artifact_refs = serde_json::to_string(&draft.artifact_refs)?;
        let changed = self.db.execute(
            "INSERT OR IGNORE INTO session_handoff(
                project,source_session_id,source_agent_id,target_constraints,objective,summary,
                decisions,pending_steps,blockers,changed_files,artifact_refs,source_sequence,
                source_checkpoint,created_at,idempotency_key
             ) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                self.project,
                draft.source_session_id.trim(),
                draft.source_agent_id.trim(),
                target,
                draft.objective.trim(),
                draft.summary.trim(),
                decisions,
                pending_steps,
                blockers,
                changed_files,
                artifact_refs,
                draft.source_sequence,
                draft.source_checkpoint,
                now,
                draft.idempotency_key.as_deref().map(str::trim),
            ],
        )?;
        let id = if changed == 0 {
            self.db
                .query_row(
                    "SELECT id FROM session_handoff WHERE project=?1 AND idempotency_key=?2",
                    params![
                        self.project,
                        draft.idempotency_key.as_deref().map(str::trim)
                    ],
                    |row| row.get(0),
                )
                .context("handoff idempotency key collision")?
        } else {
            self.db.last_insert_rowid()
        };
        self.get(id)?.context("created handoff disappeared")
    }

    pub fn get(&self, id: i64) -> Result<Option<Handoff>> {
        self.db
            .query_row(
                "SELECT id,project,source_session_id,source_agent_id,target_constraints,objective,
                    summary,decisions,pending_steps,blockers,changed_files,artifact_refs,
                    source_sequence,source_checkpoint,created_at,status,accepted_at,accepted_by,
                    successor_session_id
                 FROM session_handoff WHERE project=?1 AND id=?2",
                params![self.project, id],
                decode,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn list(&self, status: Option<HandoffStatus>, limit: usize) -> Result<Vec<Handoff>> {
        ensure!((1..=100).contains(&limit), "limit must be 1..100");
        let mut stmt = self.db.prepare(
            "SELECT id,project,source_session_id,source_agent_id,target_constraints,objective,
                summary,decisions,pending_steps,blockers,changed_files,artifact_refs,
                source_sequence,source_checkpoint,created_at,status,accepted_at,accepted_by,
                successor_session_id
             FROM session_handoff
             WHERE project=?1 AND (?2 IS NULL OR status=?2)
             ORDER BY id DESC LIMIT ?3",
        )?;
        Ok(stmt
            .query_map(
                params![
                    self.project,
                    status.map(HandoffStatus::as_str),
                    limit as i64
                ],
                decode,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn accept(
        &self,
        id: i64,
        actor: &str,
        successor_session_id: &str,
        now: i64,
    ) -> Result<Handoff> {
        ensure!(!actor.trim().is_empty(), "accepting actor is required");
        ensure!(
            !successor_session_id.trim().is_empty(),
            "successor session is required"
        );
        ensure!(!actor.contains('\0'), "accepting actor contains NUL");
        ensure!(
            !successor_session_id.contains('\0'),
            "successor session contains NUL"
        );
        ensure!(!sensitive(actor), "possible secret in accepting actor");
        ensure!(
            !sensitive(successor_session_id),
            "possible secret in successor session"
        );
        let current = self.get(id)?.context("handoff not found")?;
        match current.status {
            HandoffStatus::Open => {
                let changed = self.db.execute(
                    "UPDATE session_handoff
                     SET status='accepted',accepted_at=?1,accepted_by=?2,successor_session_id=?3
                     WHERE project=?4 AND id=?5 AND status='open'",
                    params![
                        now,
                        actor.trim(),
                        successor_session_id.trim(),
                        self.project,
                        id
                    ],
                )?;
                if changed == 0 {
                    let observed = self.get(id)?.context("accepted handoff disappeared")?;
                    if observed.status == HandoffStatus::Accepted
                        && observed.successor_session_id.as_deref()
                            == Some(successor_session_id.trim())
                    {
                        Ok(observed)
                    } else {
                        anyhow::bail!("handoff already accepted by another successor")
                    }
                } else {
                    self.get(id)?.context("accepted handoff disappeared")
                }
            }
            HandoffStatus::Accepted
                if current.successor_session_id.as_deref() == Some(successor_session_id.trim()) =>
            {
                Ok(current)
            }
            HandoffStatus::Accepted => {
                anyhow::bail!("handoff already accepted by another successor")
            }
            HandoffStatus::Consumed => anyhow::bail!("handoff already consumed"),
            HandoffStatus::Cancelled => anyhow::bail!("handoff is cancelled"),
            HandoffStatus::Expired => anyhow::bail!("handoff is expired"),
        }
    }

    pub fn consume(&self, id: i64, successor_session_id: &str) -> Result<Handoff> {
        ensure!(
            !successor_session_id.trim().is_empty(),
            "successor session is required"
        );
        ensure!(
            !successor_session_id.contains('\0'),
            "successor session contains NUL"
        );
        ensure!(
            !sensitive(successor_session_id),
            "possible secret in successor session"
        );
        let current = self.get(id)?.context("handoff not found")?;
        ensure!(
            current.status == HandoffStatus::Accepted,
            "handoff must be accepted first"
        );
        ensure!(
            current.successor_session_id.as_deref() == Some(successor_session_id.trim()),
            "successor session does not match the accepted handoff"
        );
        self.db.execute(
            "UPDATE session_handoff SET status='consumed' WHERE project=?1 AND id=?2 AND status='accepted'",
            params![self.project, id],
        )?;
        self.get(id)?.context("consumed handoff disappeared")
    }
}

fn decode(row: &rusqlite::Row<'_>) -> rusqlite::Result<Handoff> {
    Ok(Handoff {
        id: row.get(0)?,
        project: row.get(1)?,
        source_session_id: row.get(2)?,
        source_agent_id: row.get(3)?,
        target: json(row, 4)?,
        objective: row.get(5)?,
        summary: row.get(6)?,
        decisions: json(row, 7)?,
        pending_steps: json(row, 8)?,
        blockers: json(row, 9)?,
        changed_files: json(row, 10)?,
        artifact_refs: json(row, 11)?,
        source_sequence: row.get(12)?,
        source_checkpoint: row.get(13)?,
        created_at: row.get(14)?,
        status: HandoffStatus::from_str(&row.get::<_, String>(15)?).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(15, rusqlite::types::Type::Text, e.into())
        })?,
        accepted_at: row.get(16)?,
        accepted_by: row.get(17)?,
        successor_session_id: row.get(18)?,
    })
}

fn json<T: DeserializeOwned>(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<T> {
    let value: String = row.get(index)?;
    serde_json::from_str(&value).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use memora_storage::open_in_memory;

    fn draft() -> HandoffDraft {
        HandoffDraft {
            source_session_id: "session-1".into(),
            source_agent_id: "codex".into(),
            target: TargetConstraints {
                allowed_agent_ids: vec!["claude".into()],
                required_capabilities: vec!["code".into()],
            },
            objective: "Finish the rate limiter".into(),
            summary: "API and cache layers are updated".into(),
            decisions: vec!["Keep the existing Redis key format".into()],
            pending_steps: vec!["Add concurrency tests".into()],
            blockers: vec![],
            changed_files: vec!["src/lib.rs".into()],
            artifact_refs: vec!["report://review/2".into()],
            source_sequence: 42,
            source_checkpoint: Some("checkpoint-7".into()),
            idempotency_key: Some("handoff-1".into()),
        }
    }

    #[test]
    fn creates_lists_and_accepts_idempotently() -> Result<()> {
        let db = open_in_memory()?;
        let store = HandoffStore::new(&db, "/tmp/project")?;
        let created = store.create(draft(), 100)?;
        assert_eq!(created.status, HandoffStatus::Open);
        assert_eq!(store.create(draft(), 200)?.id, created.id);
        assert_eq!(store.list(Some(HandoffStatus::Open), 10)?.len(), 1);
        let accepted = store.accept(created.id, "reviewer", "successor-1", 300)?;
        assert_eq!(accepted.status, HandoffStatus::Accepted);
        assert_eq!(
            store.accept(created.id, "other", "successor-1", 400)?,
            accepted
        );
        assert!(
            store
                .accept(created.id, "other", "successor-2", 400)
                .is_err()
        );
        let consumed = store.consume(created.id, "successor-1")?;
        assert_eq!(consumed.status, HandoffStatus::Consumed);
        Ok(())
    }

    #[test]
    fn rejects_absolute_paths_and_secrets() -> Result<()> {
        let db = open_in_memory()?;
        let store = HandoffStore::new(&db, "/tmp/project")?;
        let mut bad = draft();
        bad.changed_files = vec!["/etc/passwd".into()];
        assert!(store.create(bad, 1).is_err());
        let mut secret = draft();
        secret.summary = "Authorization: Bearer abc".into();
        assert!(store.create(secret, 1).is_err());
        Ok(())
    }

    #[test]
    fn rejects_scalar_secrets_and_parent_paths() -> Result<()> {
        let db = open_in_memory()?;
        let store = HandoffStore::new(&db, "/tmp/project")?;

        let mut scalar_secret = draft();
        scalar_secret.source_session_id = "Authorization: Bearer secret".into();
        assert!(store.create(scalar_secret, 100).is_err());

        let mut checkpoint_secret = draft();
        checkpoint_secret.source_checkpoint = Some("api_key=secret".into());
        assert!(store.create(checkpoint_secret, 100).is_err());

        let mut escaping_path = draft();
        escaping_path.changed_files = vec!["src/../secrets.txt".into()];
        assert!(store.create(escaping_path, 100).is_err());
        Ok(())
    }
}
