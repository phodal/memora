use crate::model::{
    Handoff, HandoffDraft, HandoffOutcomeStatus, HandoffPayload, HandoffStatus, content_hash,
    new_portable_id,
};
use crate::validate;
use anyhow::{Context as _, Result, ensure};
use memora_storage::{Connection, add_column_if_missing, apply_sql};
use rusqlite::{OptionalExtension, params};
use serde::de::DeserializeOwned;
use serde_json::Value;

const SELECT: &str =
    "SELECT id,project,portable_id,source_session_id,source_agent_id,source_runtime,
        target_constraints,objective,summary,decisions,pending_steps,blockers,changed_files,
        artifact_refs,source_sequence,source_checkpoint,git_branch,base_commit,head_commit,
        content_hash,created_at,expires_at,status,accepted_at,accepted_by,successor_session_id,
        idempotency_key,context_pack_json,context_pack_digest,context_pack_created_at,
        outcome_status,outcome_json,outcome_at,outcome_by
     FROM session_handoff";

pub struct HandoffStore<'a> {
    db: &'a Connection,
    project: &'a str,
}

impl<'a> HandoffStore<'a> {
    pub fn ensure_schema(db: &Connection) -> Result<()> {
        apply_sql(db, include_str!("schema.sql"))?;
        add_column_if_missing(db, "session_handoff", "context_pack_json", "TEXT")?;
        add_column_if_missing(db, "session_handoff", "context_pack_digest", "TEXT")?;
        add_column_if_missing(db, "session_handoff", "context_pack_created_at", "INTEGER")?;
        add_column_if_missing(db, "session_handoff", "outcome_status", "TEXT")?;
        add_column_if_missing(db, "session_handoff", "outcome_json", "TEXT")?;
        add_column_if_missing(db, "session_handoff", "outcome_at", "INTEGER")?;
        add_column_if_missing(db, "session_handoff", "outcome_by", "TEXT")?;
        Ok(())
    }

    pub fn new(db: &'a Connection, project: &'a str) -> Result<Self> {
        Self::ensure_schema(db)?;
        ensure!(!project.trim().is_empty(), "project is required");
        Ok(Self { db, project })
    }

    pub fn create(&self, mut draft: HandoffDraft, now: i64) -> Result<Handoff> {
        draft.normalize();
        draft.validate()?;
        let hash = content_hash(&draft)?;
        if let Some(key) = draft.idempotency_key.as_deref()
            && let Some(existing) = self.get_by_idempotency_key(key)?
        {
            ensure!(
                existing.content_hash == hash,
                "idempotency key already used with different handoff content"
            );
            return self.expire_if_needed(existing, now);
        }
        let portable_id = new_portable_id(now, &draft, self.next_nonce()?)?;
        match self.insert(&portable_id, &draft, &hash, now, HandoffStatus::Open) {
            Ok(()) => {}
            Err(error) if unique_conflict(&error) => {
                if let Some(existing) =
                    self.recover_existing(&portable_id, draft.idempotency_key.as_deref(), &hash)?
                {
                    return self.expire_if_needed(existing, now);
                }
                return Err(error);
            }
            Err(error) => return Err(error),
        }
        let created = self
            .get_by_portable_id(&portable_id)?
            .context("created handoff disappeared")?;
        self.expire_if_needed(created, now)
    }

    pub fn import_payload(&self, payload: HandoffPayload, now: i64) -> Result<Handoff> {
        payload.validate()?;
        let mut draft = payload.draft();
        draft.normalize();
        let hash = content_hash(&draft)?;
        if let Some(existing) = self.get_by_portable_id(&payload.portable_id)? {
            ensure!(
                existing.content_hash == hash || existing.content_hash == payload.content_hash,
                "imported handoff conflicts with an existing portable id"
            );
            return self.expire_if_needed(existing, now);
        }
        if let Some(key) = draft.idempotency_key.as_deref()
            && let Some(existing) = self.get_by_idempotency_key(key)?
        {
            ensure!(
                existing.content_hash == hash || existing.content_hash == payload.content_hash,
                "imported handoff conflicts with an existing idempotency key"
            );
            return self.expire_if_needed(existing, now);
        }
        match self.insert(
            &payload.portable_id,
            &draft,
            &hash,
            payload.created_at,
            HandoffStatus::Open,
        ) {
            Ok(()) => {}
            Err(error) if unique_conflict(&error) => {
                if let Some(existing) = self.recover_existing(
                    &payload.portable_id,
                    payload.idempotency_key.as_deref(),
                    &hash,
                )? {
                    return self.expire_if_needed(existing, now);
                }
                return Err(error);
            }
            Err(error) => return Err(error),
        }
        let imported = self
            .get_by_portable_id(&payload.portable_id)?
            .context("imported handoff disappeared")?;
        self.expire_if_needed(imported, now)
    }

    pub fn get(&self, id: i64, now: i64) -> Result<Option<Handoff>> {
        let found = self
            .db
            .query_row(
                &format!("{SELECT} WHERE project=?1 AND id=?2"),
                params![self.project, id],
                decode,
            )
            .optional()?;
        found
            .map(|handoff| self.expire_if_needed(handoff, now))
            .transpose()
    }

    pub fn resolve(&self, key: &str, now: i64) -> Result<Handoff> {
        validate::text(key, "handoff id", 256, true)?;
        if let Ok(id) = key.parse::<i64>()
            && let Some(handoff) = self.get(id, now)?
        {
            return Ok(handoff);
        }
        if let Some(handoff) = self.get_by_portable_id(key)? {
            return self.expire_if_needed(handoff, now);
        }
        if let Some(handoff) = self.get_by_idempotency_key(key)? {
            return self.expire_if_needed(handoff, now);
        }
        anyhow::bail!("handoff not found")
    }

    pub fn list(
        &self,
        status: Option<HandoffStatus>,
        limit: usize,
        now: i64,
    ) -> Result<Vec<Handoff>> {
        ensure!((1..=100).contains(&limit), "limit must be 1..100");
        self.expire_due(now)?;
        let mut stmt = self.db.prepare(&format!(
            "{SELECT}
             WHERE project=?1 AND (?2 IS NULL OR status=?2)
             ORDER BY id DESC LIMIT ?3"
        ))?;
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
        capabilities: &[String],
        now: i64,
    ) -> Result<Handoff> {
        validate::text(actor, "accepting actor", 256, true)?;
        validate::text(successor_session_id, "successor session", 512, true)?;
        validate::items(capabilities, "capabilities", 64)?;
        let current = self.get(id, now)?.context("handoff not found")?;
        enforce_target(&current, actor, capabilities)?;
        match current.status {
            HandoffStatus::Open => {
                let updated = self.db.execute(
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
                let record = self.get(id, now)?.context("accepted handoff disappeared")?;
                if updated == 1 {
                    return Ok(record);
                }
                ensure!(
                    record.status == HandoffStatus::Accepted
                        && record.successor_session_id.as_deref()
                            == Some(successor_session_id.trim()),
                    "handoff already accepted by another successor"
                );
                Ok(record)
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

    pub fn consume(&self, id: i64, successor_session_id: &str, now: i64) -> Result<Handoff> {
        validate::text(successor_session_id, "successor session", 512, true)?;
        let current = self.get(id, now)?.context("handoff not found")?;
        if current.status == HandoffStatus::Consumed
            && current.successor_session_id.as_deref() == Some(successor_session_id.trim())
        {
            return Ok(current);
        }
        ensure!(
            current.status == HandoffStatus::Accepted,
            "handoff must be accepted first"
        );
        ensure!(
            current.successor_session_id.as_deref() == Some(successor_session_id.trim()),
            "successor session does not match the accepted handoff"
        );
        let updated = self.db.execute(
            "UPDATE session_handoff SET status='consumed' WHERE project=?1 AND id=?2 AND status='accepted'",
            params![self.project, id],
        )?;
        let record = self.get(id, now)?.context("consumed handoff disappeared")?;
        if updated == 1 {
            return Ok(record);
        }
        ensure!(
            record.status == HandoffStatus::Consumed
                && record.successor_session_id.as_deref() == Some(successor_session_id.trim()),
            "handoff changed state before it could be consumed"
        );
        Ok(record)
    }

    pub fn save_context_pack(&self, id: i64, context_pack: &Value, now: i64) -> Result<Handoff> {
        let handoff = self.get(id, now)?.context("handoff not found")?;
        let serialized = serde_json::to_vec(context_pack)?;
        validate_json_blob(&serialized, "context pack", 128_000)?;
        let digest = format!("blake3:{}", blake3::hash(&serialized).to_hex());
        self.db.execute(
            "UPDATE session_handoff
             SET context_pack_json=?1,context_pack_digest=?2,context_pack_created_at=?3
             WHERE project=?4 AND id=?5",
            params![
                String::from_utf8(serialized)?,
                digest,
                now,
                self.project,
                handoff.id
            ],
        )?;
        self.get(handoff.id, now)?
            .context("saved context pack disappeared")
    }

    pub fn complete(&self, id: i64, actor: &str, outcome: Value, now: i64) -> Result<Handoff> {
        validate::text(actor, "completing actor", 256, true)?;
        let current = self.get(id, now)?.context("handoff not found")?;
        let serialized = serde_json::to_vec(&outcome)?;
        validate_json_blob(&serialized, "handoff outcome", 64_000)?;
        if current.outcome_status == Some(HandoffOutcomeStatus::Completed) {
            ensure!(
                current.outcome.as_ref() == Some(&outcome),
                "handoff already completed with different result"
            );
            return Ok(current);
        }
        ensure!(
            current.outcome_status.is_none()
                && matches!(
                    current.status,
                    HandoffStatus::Accepted | HandoffStatus::Consumed
                ),
            "handoff must be accepted or consumed before completion"
        );
        self.db.execute(
            "UPDATE session_handoff
             SET outcome_status='completed',outcome_json=?1,outcome_at=?2,outcome_by=?3
             WHERE project=?4 AND id=?5 AND outcome_status IS NULL",
            params![
                String::from_utf8(serialized)?,
                now,
                actor.trim(),
                self.project,
                id
            ],
        )?;
        self.get(id, now)?.context("completed handoff disappeared")
    }

    pub fn reject(&self, id: i64, actor: &str, reason: &str, now: i64) -> Result<Handoff> {
        validate::text(actor, "rejecting actor", 256, true)?;
        validate::text(reason, "rejection reason", 8_000, true)?;
        let current = self.get(id, now)?.context("handoff not found")?;
        if current.outcome_status == Some(HandoffOutcomeStatus::Rejected) {
            return Ok(current);
        }
        ensure!(
            current.outcome_status.is_none(),
            "handoff already has an outcome"
        );
        ensure!(
            matches!(
                current.status,
                HandoffStatus::Open | HandoffStatus::Accepted
            ),
            "handoff cannot be rejected in its current state"
        );
        let outcome = serde_json::json!({"reason": reason.trim()});
        self.db.execute(
            "UPDATE session_handoff
             SET outcome_status='rejected',outcome_json=?1,outcome_at=?2,outcome_by=?3
             WHERE project=?4 AND id=?5 AND outcome_status IS NULL",
            params![
                serde_json::to_string(&outcome)?,
                now,
                actor.trim(),
                self.project,
                id
            ],
        )?;
        self.get(id, now)?.context("rejected handoff disappeared")
    }

    pub fn cancel(&self, id: i64, now: i64) -> Result<Handoff> {
        let current = self.get(id, now)?.context("handoff not found")?;
        match current.status {
            HandoffStatus::Cancelled => Ok(current),
            HandoffStatus::Open | HandoffStatus::Accepted => {
                let updated = self.db.execute(
                    "UPDATE session_handoff SET status='cancelled'
                     WHERE project=?1 AND id=?2 AND status IN ('open','accepted')",
                    params![self.project, id],
                )?;
                let record = self
                    .get(id, now)?
                    .context("cancelled handoff disappeared")?;
                if updated == 1 || record.status == HandoffStatus::Cancelled {
                    return Ok(record);
                }
                anyhow::bail!("handoff changed state before it could be cancelled")
            }
            HandoffStatus::Consumed => anyhow::bail!("consumed handoff cannot be cancelled"),
            HandoffStatus::Expired => anyhow::bail!("expired handoff cannot be cancelled"),
        }
    }

    fn insert(
        &self,
        portable_id: &str,
        draft: &HandoffDraft,
        hash: &str,
        created_at: i64,
        status: HandoffStatus,
    ) -> Result<()> {
        self.db.execute(
            "INSERT INTO session_handoff(
                project,portable_id,source_session_id,source_agent_id,source_runtime,target_constraints,
                objective,summary,decisions,pending_steps,blockers,changed_files,artifact_refs,
                source_sequence,source_checkpoint,git_branch,base_commit,head_commit,content_hash,
                created_at,expires_at,status,idempotency_key
             ) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                self.project,
                portable_id,
                draft.source_session_id.trim(),
                draft.source_agent_id.trim(),
                draft.source_runtime.as_deref().map(str::trim),
                serde_json::to_string(&draft.target)?,
                draft.objective.trim(),
                draft.summary.trim(),
                serde_json::to_string(&draft.decisions)?,
                serde_json::to_string(&draft.pending_steps)?,
                serde_json::to_string(&draft.blockers)?,
                serde_json::to_string(&draft.changed_files)?,
                serde_json::to_string(&draft.artifact_refs)?,
                draft.source_sequence,
                draft.source_checkpoint.as_deref().map(str::trim),
                draft.git_branch.as_deref().map(str::trim),
                draft.base_commit.as_deref().map(str::trim),
                draft.head_commit.as_deref().map(str::trim),
                hash,
                created_at,
                draft.expires_at,
                status.as_str(),
                draft.idempotency_key.as_deref(),
            ],
        )?;
        Ok(())
    }

    fn recover_existing(
        &self,
        portable_id: &str,
        idempotency_key: Option<&str>,
        hash: &str,
    ) -> Result<Option<Handoff>> {
        if let Some(existing) = self.get_by_portable_id(portable_id)? {
            ensure!(
                existing.content_hash == hash,
                "handoff conflicts with an existing portable id"
            );
            return Ok(Some(existing));
        }
        if let Some(key) = idempotency_key
            && let Some(existing) = self.get_by_idempotency_key(key)?
        {
            ensure!(
                existing.content_hash == hash,
                "handoff conflicts with an existing idempotency key"
            );
            return Ok(Some(existing));
        }
        Ok(None)
    }

    fn get_by_portable_id(&self, portable_id: &str) -> Result<Option<Handoff>> {
        self.db
            .query_row(
                &format!("{SELECT} WHERE project=?1 AND portable_id=?2"),
                params![self.project, portable_id],
                decode,
            )
            .optional()
            .map_err(Into::into)
    }

    fn get_by_idempotency_key(&self, key: &str) -> Result<Option<Handoff>> {
        self.db
            .query_row(
                &format!("{SELECT} WHERE project=?1 AND idempotency_key=?2"),
                params![self.project, key],
                decode,
            )
            .optional()
            .map_err(Into::into)
    }

    fn expire_due(&self, now: i64) -> Result<()> {
        self.db.execute(
            "UPDATE session_handoff SET status='expired'
             WHERE project=?1 AND status IN ('open','accepted')
               AND expires_at IS NOT NULL AND expires_at<=?2",
            params![self.project, now],
        )?;
        Ok(())
    }

    fn expire_if_needed(&self, handoff: Handoff, now: i64) -> Result<Handoff> {
        if matches!(
            handoff.status,
            HandoffStatus::Open | HandoffStatus::Accepted
        ) && handoff
            .expires_at
            .is_some_and(|expires_at| expires_at <= now)
        {
            self.db.execute(
                "UPDATE session_handoff SET status='expired'
                 WHERE project=?1 AND id=?2 AND status IN ('open','accepted')",
                params![self.project, handoff.id],
            )?;
            return self
                .get_raw(handoff.id)?
                .context("expired handoff disappeared");
        }
        Ok(handoff)
    }

    fn get_raw(&self, id: i64) -> Result<Option<Handoff>> {
        self.db
            .query_row(
                &format!("{SELECT} WHERE project=?1 AND id=?2"),
                params![self.project, id],
                decode,
            )
            .optional()
            .map_err(Into::into)
    }

    fn next_nonce(&self) -> Result<u64> {
        let count: i64 = self.db.query_row(
            "SELECT COUNT(*) FROM session_handoff WHERE project=?1",
            params![self.project],
            |row| row.get(0),
        )?;
        Ok(count as u64 + 1)
    }
}

fn enforce_target(handoff: &Handoff, actor: &str, capabilities: &[String]) -> Result<()> {
    if !handoff.target.allowed_agent_ids.is_empty() {
        ensure!(
            handoff
                .target
                .allowed_agent_ids
                .iter()
                .any(|allowed| allowed == actor.trim()),
            "actor is not allowed to accept this handoff"
        );
    }
    for required in &handoff.target.required_capabilities {
        ensure!(
            capabilities.iter().any(|capability| capability == required),
            "missing required capability: {required}"
        );
    }
    Ok(())
}

fn decode(row: &rusqlite::Row<'_>) -> rusqlite::Result<Handoff> {
    Ok(Handoff {
        id: row.get(0)?,
        project: row.get(1)?,
        portable_id: row.get(2)?,
        source_session_id: row.get(3)?,
        source_agent_id: row.get(4)?,
        source_runtime: row.get(5)?,
        target: json(row, 6)?,
        objective: row.get(7)?,
        summary: row.get(8)?,
        decisions: json(row, 9)?,
        pending_steps: json(row, 10)?,
        blockers: json(row, 11)?,
        changed_files: json(row, 12)?,
        artifact_refs: json(row, 13)?,
        source_sequence: row.get(14)?,
        source_checkpoint: row.get(15)?,
        git_branch: row.get(16)?,
        base_commit: row.get(17)?,
        head_commit: row.get(18)?,
        content_hash: row.get(19)?,
        created_at: row.get(20)?,
        expires_at: row.get(21)?,
        status: HandoffStatus::parse(&row.get::<_, String>(22)?).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(22, rusqlite::types::Type::Text, e.into())
        })?,
        accepted_at: row.get(23)?,
        accepted_by: row.get(24)?,
        successor_session_id: row.get(25)?,
        idempotency_key: row.get(26)?,
        context_pack: optional_json(row, 27)?,
        context_pack_digest: row.get(28)?,
        context_pack_created_at: row.get(29)?,
        outcome_status: optional_outcome(row, 30)?,
        outcome: optional_json(row, 31)?,
        outcome_at: row.get(32)?,
        outcome_by: row.get(33)?,
    })
}

fn unique_conflict(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<rusqlite::Error>()
            .is_some_and(|sqlite| {
                matches!(
                    sqlite,
                    rusqlite::Error::SqliteFailure(code, _)
                        if code.code == rusqlite::ErrorCode::ConstraintViolation
                )
            })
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

fn optional_json(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Option<Value>> {
    let value: Option<String> = row.get(index)?;
    value
        .map(|value| {
            serde_json::from_str(&value).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    index,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })
        })
        .transpose()
}

fn optional_outcome(
    row: &rusqlite::Row<'_>,
    index: usize,
) -> rusqlite::Result<Option<HandoffOutcomeStatus>> {
    let value: Option<String> = row.get(index)?;
    value
        .map(|value| {
            HandoffOutcomeStatus::parse(&value).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    index,
                    rusqlite::types::Type::Text,
                    error.into(),
                )
            })
        })
        .transpose()
}

fn validate_json_blob(bytes: &[u8], label: &str, max_bytes: usize) -> Result<()> {
    ensure!(bytes.len() <= max_bytes, "{label} is too large");
    let text = std::str::from_utf8(bytes).context("JSON blob is not UTF-8")?;
    validate::text(text, label, max_bytes, true)
}
