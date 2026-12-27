use crate::domain::{
    CaptureStatus, ContextPack, ContextPackContent, DEFAULT_LEASE_SECS, EvidenceRef, HandoffEvent,
    HandoffReason, HandoffResult, IdentityConfidence, PackFreshness, PackRevision, PrepareRequest,
    PrepareResult, SessionRef, SessionRefInput, WorkHandoff, WorkHandoffStatus, WorkHandoffView,
    WorkItem, WorkItemInput, WorkItemStatus, WorkSessionLink, bound_budget, canonical_digest,
    pack_summary, request_digest, validate_prepare, validate_result, validate_session_input,
};
use crate::error::{actor_mismatch, invalid, not_found, state_conflict};
use crate::identity::{SessionProvider, native_id_from_imported};
use crate::pack::{
    decode_cursor, encode_cursor, payload_digest, seal_pack, section_value, verify_pack_digest,
};
use crate::validate;
use anyhow::{Context as _, Result, ensure};
use memora_storage::{Connection, add_column_if_missing, apply_sql};
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Value, json};

pub struct WorkStore<'a> {
    db: &'a Connection,
    project: &'a str,
}

impl<'a> WorkStore<'a> {
    pub fn ensure_schema(db: &Connection) -> Result<()> {
        apply_sql(db, include_str!("schema.sql"))?;
        add_column_if_missing(db, "session_handoff", "work_item_id", "TEXT")?;
        crate::checkpoint::CheckpointStore::ensure_schema(db)?;
        Ok(())
    }

    pub fn new(db: &'a Connection, project: &'a str) -> Result<Self> {
        Self::ensure_schema(db)?;
        ensure!(!project.trim().is_empty(), "project is required");
        Ok(Self { db, project })
    }

    pub fn prepare(
        &self,
        actor: &str,
        request: &PrepareRequest,
        pack: ContextPackContent,
        now: i64,
    ) -> Result<PrepareResult> {
        validate::text(actor, "actor", 256, true)?;
        validate_prepare(request)?;
        let digest = request_digest(request)?;
        if let Some(key) = request.idempotency_key.as_deref()
            && let Some(existing) = self.handoff_by_idempotency(key)?
        {
            if existing.1.as_deref() != Some(digest.as_str()) {
                return Err(crate::error::HandoffError::IdempotencyConflict.into());
            }
            return self.prepare_result(&existing.0, now);
        }

        let tx = self.db.unchecked_transaction()?;
        let work_item = self.resolve_work_item(&tx, actor, &request.work_item, now)?;
        let from_session = match &request.source_session {
            Some(input) => Some(self.upsert_session(&tx, actor, input, now)?),
            None => Some(self.upsert_session(
                &tx,
                actor,
                &SessionRefInput {
                    provider: Some(SessionProvider::parse(actor).as_str().into()),
                    native_session_id: None,
                    imported_session_ref: None,
                    previous_native_session_id: None,
                },
                now,
            )?),
        };
        if let Some(session) = &from_session {
            self.link_session(&tx, &work_item.id, &session.id, "source", actor, now)?;
        }

        let handoff_id = self.new_id("ho_")?;
        let pack_id = self.new_id("cp_")?;
        let mut pack = pack;
        pack.id = pack_id.clone();
        pack.handoff_id = handoff_id.clone();
        pack.created_at = now;
        let budget = bound_budget(request.context_request.budget_bytes)?;
        let (pack, pack_digest, used, _) = seal_pack(pack, budget)?;
        let freshness = pack_freshness(&pack);
        let target_agent = request
            .target
            .as_ref()
            .and_then(|target| target.agent.clone())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let target_role = request
            .target
            .as_ref()
            .and_then(|target| target.role.clone())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());

        tx.execute(
            "INSERT INTO handoff(
                id,project,work_item_id,from_session_ref_id,from_agent,target_agent,target_role,
                reason,status,context_pack_id,version,idempotency_key,request_digest,created_at,expires_at
             ) VALUES(?,?,?,?,?,?,?,?, 'prepared', ?, 1, ?, ?, ?, ?)",
            params![
                handoff_id,
                self.project,
                work_item.id,
                from_session.as_ref().map(|session| session.id.as_str()),
                actor.trim(),
                target_agent,
                target_role,
                HandoffReason::parse(&request.reason)?.as_str(),
                pack_id,
                request.idempotency_key.as_deref(),
                digest,
                now,
                request.expires_at,
            ],
        )?;
        self.insert_pack(
            &tx,
            PackInsert {
                pack_id: &pack_id,
                handoff_id: &handoff_id,
                parent: None,
                pack: &pack,
                digest: &pack_digest,
                budget,
                used,
                freshness,
                now,
            },
        )?;
        self.insert_evidence(&tx, &handoff_id, &pack_id, &pack.evidence)?;
        self.append_event(
            &tx,
            &handoff_id,
            "prepared",
            actor,
            now,
            json!({"work_item_id": work_item.id, "context_pack_id": pack_id}),
        )?;
        tx.commit()?;
        self.prepare_result(&handoff_id, now)
    }

    pub fn get(&self, handoff_id: &str, now: i64) -> Result<WorkHandoffView> {
        self.recover_due(now)?;
        let handoff = self.load_handoff(handoff_id, now)?;
        let work_item = self.load_work_item(&handoff.work_item_id)?;
        let pack = handoff
            .context_pack_id
            .as_deref()
            .map(|id| self.load_pack(id))
            .transpose()?;
        Ok(WorkHandoffView {
            freshness: pack.as_ref().map(|pack| pack.freshness),
            context_pack: pack.as_ref().map(pack_summary),
            events: self.recent_events(handoff_id, 20)?,
            sessions: self.work_sessions(&handoff.work_item_id)?,
            work_item,
            handoff,
        })
    }

    pub fn list(
        &self,
        status: Option<WorkHandoffStatus>,
        work_item_id: Option<&str>,
        limit: usize,
        now: i64,
    ) -> Result<Vec<WorkHandoff>> {
        ensure!((1..=100).contains(&limit), "limit must be 1..100");
        self.recover_due(now)?;
        let mut stmt = self.db.prepare(
            "SELECT id FROM handoff
             WHERE project=?1
               AND (?2 IS NULL OR status=?2)
               AND (?3 IS NULL OR work_item_id=?3)
             ORDER BY created_at DESC, id DESC LIMIT ?4",
        )?;
        let ids = stmt
            .query_map(
                params![
                    self.project,
                    status.map(WorkHandoffStatus::as_str),
                    work_item_id,
                    limit as i64
                ],
                |row| row.get::<_, String>(0),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.into_iter()
            .map(|id| self.load_handoff(&id, now))
            .collect()
    }

    pub fn accept(
        &self,
        actor: &str,
        handoff_id: &str,
        expected_version: i64,
        target_session: Option<&SessionRefInput>,
        now: i64,
    ) -> Result<WorkHandoff> {
        validate::text(actor, "actor", 256, true)?;
        if let Some(session) = target_session {
            validate_session_input(session)?;
            if let Some(provider) = session.provider.as_deref()
                && !SessionProvider::parse(provider).compatible_with_actor(actor)
            {
                return Err(invalid(
                    "target session provider is incompatible with actor",
                ));
            }
        }
        self.recover_due(now)?;
        let current = self.load_handoff(handoff_id, now)?;
        self.require_version(&current, expected_version)?;
        if current.status == WorkHandoffStatus::Accepted
            && current.accepted_by.as_deref() == Some(actor.trim())
        {
            return Ok(current);
        }
        if current.status != WorkHandoffStatus::Prepared {
            return Err(state_conflict("handoff must be prepared before accept"));
        }
        if let Some(target) = current.target_agent.as_deref()
            && target != actor.trim()
        {
            return Err(actor_mismatch("actor is not the target agent"));
        }
        let tx = self.db.unchecked_transaction()?;
        let session = match target_session {
            Some(input) => Some(self.upsert_session(&tx, actor, input, now)?),
            None => Some(self.upsert_session(
                &tx,
                actor,
                &SessionRefInput {
                    provider: Some(SessionProvider::parse(actor).as_str().into()),
                    ..SessionRefInput::default()
                },
                now,
            )?),
        };
        if let Some(session) = &session {
            self.link_session(
                &tx,
                &current.work_item_id,
                &session.id,
                "target",
                actor,
                now,
            )?;
        }
        let lease_until = now + DEFAULT_LEASE_SECS;
        let updated = tx.execute(
            "UPDATE handoff
             SET status='accepted', accepted_by=?1, accepted_at=?2, target_session_ref_id=?3,
                 lease_owner=?1, lease_until=?4, heartbeat_at=?2, version=version+1
             WHERE project=?5 AND id=?6 AND status='prepared' AND version=?7",
            params![
                actor.trim(),
                now,
                session.as_ref().map(|session| session.id.as_str()),
                lease_until,
                self.project,
                handoff_id,
                expected_version
            ],
        )?;
        if updated != 1 {
            return Err(self.conflict_after_write(handoff_id, expected_version, now)?);
        }
        self.append_event(
            &tx,
            handoff_id,
            "accepted",
            actor,
            now,
            json!({"lease_until": lease_until}),
        )?;
        tx.commit()?;
        self.load_handoff(handoff_id, now)
    }

    pub fn complete(
        &self,
        actor: &str,
        handoff_id: &str,
        expected_version: i64,
        outcome: &str,
        mut result: HandoffResult,
        now: i64,
    ) -> Result<WorkHandoffView> {
        result.outcome = outcome.into();
        validate_result(outcome, &result)?;
        self.recover_due(now)?;
        let current = self.load_handoff(handoff_id, now)?;
        self.require_version(&current, expected_version)?;
        if current.status != WorkHandoffStatus::Accepted {
            return Err(state_conflict("only an accepted handoff can be completed"));
        }
        self.require_lease_owner(&current, actor, now)?;
        let tx = self.db.unchecked_transaction()?;
        let updated = tx.execute(
            "UPDATE handoff
             SET status='completed', completed_at=?1, result_json=?2, lease_until=NULL, version=version+1
             WHERE project=?3 AND id=?4 AND status='accepted' AND version=?5 AND lease_owner=?6",
            params![
                now,
                serde_json::to_string(&result)?,
                self.project,
                handoff_id,
                expected_version,
                actor.trim()
            ],
        )?;
        if updated != 1 {
            return Err(self.conflict_after_write(handoff_id, expected_version, now)?);
        }
        self.append_event(
            &tx,
            handoff_id,
            "completed",
            actor,
            now,
            json!({"outcome": outcome, "work_item_closed": false}),
        )?;
        tx.commit()?;
        self.get(handoff_id, now)
    }

    pub fn reject(
        &self,
        actor: &str,
        handoff_id: &str,
        expected_version: i64,
        reason: Option<&str>,
        now: i64,
    ) -> Result<WorkHandoff> {
        validate::optional_text(reason, "reject reason", 2_000)?;
        self.transition_prepared(
            actor,
            handoff_id,
            expected_version,
            PreparedTransition {
                status: WorkHandoffStatus::Rejected,
                event: "rejected",
                payload: json!({"reason": reason}),
                now,
                check_target: true,
            },
        )
    }

    pub fn cancel(
        &self,
        actor: &str,
        handoff_id: &str,
        expected_version: i64,
        now: i64,
    ) -> Result<WorkHandoff> {
        self.recover_due(now)?;
        let current = self.load_handoff(handoff_id, now)?;
        self.require_version(&current, expected_version)?;
        if !matches!(
            current.status,
            WorkHandoffStatus::Prepared | WorkHandoffStatus::Accepted
        ) {
            return Err(state_conflict(
                "only prepared or accepted handoffs can be cancelled",
            ));
        }
        if current.status == WorkHandoffStatus::Accepted {
            self.require_lease_owner(&current, actor, now)?;
        } else if current.from_agent != actor.trim()
            && current.target_agent.as_deref() != Some(actor.trim())
        {
            return Err(actor_mismatch("only the source or target actor can cancel"));
        }
        let tx = self.db.unchecked_transaction()?;
        let updated = tx.execute(
            "UPDATE handoff SET status='cancelled', lease_until=NULL, version=version+1
             WHERE project=?1 AND id=?2 AND version=?3 AND status IN ('prepared','accepted')",
            params![self.project, handoff_id, expected_version],
        )?;
        if updated != 1 {
            return Err(self.conflict_after_write(handoff_id, expected_version, now)?);
        }
        self.append_event(&tx, handoff_id, "cancelled", actor, now, json!({}))?;
        tx.commit()?;
        self.load_handoff(handoff_id, now)
    }

    pub fn renew(
        &self,
        actor: &str,
        handoff_id: &str,
        expected_version: i64,
        now: i64,
    ) -> Result<WorkHandoff> {
        self.recover_due(now)?;
        let current = self.load_handoff(handoff_id, now)?;
        self.require_version(&current, expected_version)?;
        if current.status != WorkHandoffStatus::Accepted {
            return Err(state_conflict(
                "only an accepted handoff lease can be renewed",
            ));
        }
        self.require_lease_owner(&current, actor, now)?;
        let lease_until = now + DEFAULT_LEASE_SECS;
        let tx = self.db.unchecked_transaction()?;
        let updated = tx.execute(
            "UPDATE handoff SET lease_until=?1, heartbeat_at=?2, version=version+1
             WHERE project=?3 AND id=?4 AND status='accepted' AND version=?5 AND lease_owner=?6",
            params![
                lease_until,
                now,
                self.project,
                handoff_id,
                expected_version,
                actor.trim()
            ],
        )?;
        if updated != 1 {
            return Err(self.conflict_after_write(handoff_id, expected_version, now)?);
        }
        self.append_event(
            &tx,
            handoff_id,
            "lease_renewed",
            actor,
            now,
            json!({"lease_until": lease_until}),
        )?;
        tx.commit()?;
        self.load_handoff(handoff_id, now)
    }

    pub fn refresh(
        &self,
        actor: &str,
        handoff_id: &str,
        expected_version: i64,
        pack: ContextPackContent,
        now: i64,
    ) -> Result<(WorkHandoffView, crate::domain::RefreshDiff)> {
        self.recover_due(now)?;
        let current = self.load_handoff(handoff_id, now)?;
        self.require_version(&current, expected_version)?;
        if !matches!(
            current.status,
            WorkHandoffStatus::Prepared | WorkHandoffStatus::Accepted
        ) {
            return Err(state_conflict(
                "only prepared or accepted handoffs can refresh context",
            ));
        }
        if current.status == WorkHandoffStatus::Accepted {
            self.require_lease_owner(&current, actor, now)?;
        } else {
            self.require_refresh_actor(&current, actor)?;
        }
        let previous = current
            .context_pack_id
            .as_deref()
            .map(|id| self.load_pack(id))
            .transpose()?;
        let pack_id = self.new_id("cp_")?;
        let mut pack = pack;
        pack.id = pack_id.clone();
        pack.handoff_id = handoff_id.into();
        pack.created_at = now;
        let budget = previous
            .as_ref()
            .map(|pack| pack.byte_limit)
            .unwrap_or(crate::domain::DEFAULT_BUDGET_BYTES);
        let (pack, digest, used, _) = seal_pack(pack, budget)?;
        let freshness = pack_freshness(&pack);
        let diff = pack_diff(previous.as_ref(), &pack);
        let tx = self.db.unchecked_transaction()?;
        self.insert_pack(
            &tx,
            PackInsert {
                pack_id: &pack_id,
                handoff_id,
                parent: previous.as_ref().map(|pack| pack.id.as_str()),
                pack: &pack,
                digest: &digest,
                budget,
                used,
                freshness,
                now,
            },
        )?;
        self.insert_evidence(&tx, handoff_id, &pack_id, &pack.evidence)?;
        let updated = tx.execute(
            "UPDATE handoff SET context_pack_id=?1, version=version+1
             WHERE project=?2 AND id=?3 AND version=?4 AND status IN ('prepared','accepted')",
            params![pack_id, self.project, handoff_id, expected_version],
        )?;
        if updated != 1 {
            return Err(self.conflict_after_write(handoff_id, expected_version, now)?);
        }
        self.append_event(
            &tx,
            handoff_id,
            "refreshed",
            actor,
            now,
            json!({"context_pack_id": pack_id, "parent_pack_id": previous.as_ref().map(|pack| pack.id.clone())}),
        )?;
        tx.commit()?;
        Ok((self.get(handoff_id, now)?, diff))
    }

    pub fn recover(&self, actor: &str, handoff_id: &str, now: i64) -> Result<WorkHandoff> {
        self.recover_due(now)?;
        let current = self.load_handoff(handoff_id, now)?;
        if current.status == WorkHandoffStatus::Prepared {
            return Ok(current);
        }
        if current.status == WorkHandoffStatus::Accepted
            && current.lease_until.is_some_and(|until| until <= now)
        {
            self.release_expired_lease(&current, actor, now)?;
            return self.load_handoff(handoff_id, now);
        }
        Err(state_conflict(
            "handoff is not recoverable from its current lease state",
        ))
    }

    pub fn context(
        &self,
        handoff_id: &str,
        section: Option<&str>,
        cursor: Option<&str>,
        max_bytes: Option<usize>,
        now: i64,
    ) -> Result<crate::domain::ContextPage> {
        self.recover_due(now)?;
        let handoff = self.load_handoff(handoff_id, now)?;
        let pack_id = handoff.context_pack_id.as_deref().ok_or_else(not_found)?;
        let pack = self.load_pack(pack_id)?;
        verify_pack_digest(&pack)?;
        let section = section.unwrap_or("all");
        let value = section_value(&pack.content, section)?;
        let encoded = serde_json::to_vec(&value)?;
        let limit = bound_budget(max_bytes.unwrap_or(pack.byte_limit))?;
        let offset = match cursor {
            Some(cursor) => decode_cursor(cursor, handoff_id, pack_id, &pack.digest, section)?,
            None => 0,
        };
        if offset > encoded.len() {
            return Err(invalid("context cursor is past the end of this pack"));
        }
        let offset = floor_char_boundary(&encoded, offset);
        let mut end = floor_char_boundary(&encoded, (offset + limit).min(encoded.len()));
        if end == offset && offset < encoded.len() {
            end = ceil_char_boundary(&encoded, offset + 1);
        }
        let slice = &encoded[offset..end];
        let text = std::str::from_utf8(slice)
            .map_err(|_| invalid("context page is not valid UTF-8"))?
            .to_string();
        let truncated = end < encoded.len();
        let next_cursor =
            truncated.then(|| encode_cursor(handoff_id, pack_id, &pack.digest, section, end));
        let content = if truncated || offset > 0 {
            json!({
                "encoding": "utf-8-slice",
                "offset": offset,
                "text": text,
            })
        } else {
            value
        };
        Ok(crate::domain::ContextPage {
            handoff_id: handoff_id.into(),
            context_pack_id: pack_id.into(),
            digest: pack.digest,
            freshness: pack.freshness,
            section: section.into(),
            content,
            next_cursor,
            truncated,
            warnings: pack.content.warnings,
            validation_sources: Vec::new(),
            validation_sources_omitted: None,
        })
    }

    pub fn persist_session_pack(
        &self,
        session_handoff_id: i64,
        pack: ContextPackContent,
        now: i64,
    ) -> Result<ContextPack> {
        let pack_id = self.new_id("cp_")?;
        let handoff_id = format!("sh_{session_handoff_id}");
        let mut pack = pack;
        pack.id = pack_id.clone();
        pack.handoff_id = handoff_id.clone();
        pack.created_at = now;
        let budget = pack
            .budget
            .limit_bytes
            .max(crate::domain::DEFAULT_BUDGET_BYTES);
        let budget = bound_budget(budget)?;
        let (pack, digest, used, _) = seal_pack(pack, budget)?;
        let freshness = pack_freshness(&pack);
        let tx = self.db.unchecked_transaction()?;
        self.insert_pack(
            &tx,
            PackInsert {
                pack_id: &pack_id,
                handoff_id: &handoff_id,
                parent: None,
                pack: &pack,
                digest: &digest,
                budget,
                used,
                freshness,
                now,
            },
        )?;
        tx.commit()?;
        self.load_pack(&pack_id)
    }

    pub fn link_session_handoff(&self, session_id: i64, work_item_id: &str) -> Result<()> {
        self.load_work_item(work_item_id)?;
        self.db.execute(
            "UPDATE session_handoff SET work_item_id=?1 WHERE project=?2 AND id=?3",
            params![work_item_id, self.project, session_id],
        )?;
        Ok(())
    }

    pub fn work_item(&self, id: &str) -> Result<WorkItem> {
        self.load_work_item(id)
    }

    pub fn pack(&self, id: &str) -> Result<ContextPack> {
        self.load_pack(id)
    }

    pub fn session_lineage(&self, work_item_id: &str) -> Result<Vec<SessionRef>> {
        self.load_work_item(work_item_id)?;
        let mut stmt = self.db.prepare(
            "SELECT s.id FROM handoff_work_session w
             JOIN handoff_session_ref s ON s.id=w.session_ref_id
             WHERE s.project=?1 AND w.work_item_id=?2
             ORDER BY w.linked_at, s.id",
        )?;
        let ids = stmt
            .query_map(params![self.project, work_item_id], |row| {
                row.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.into_iter().map(|id| self.load_session(&id)).collect()
    }

    fn prepare_result(&self, handoff_id: &str, now: i64) -> Result<PrepareResult> {
        let view = self.get(handoff_id, now)?;
        let pack = view
            .context_pack
            .clone()
            .context("prepared handoff is missing a context pack")?;
        let warnings = view
            .handoff
            .context_pack_id
            .as_deref()
            .map(|id| self.load_pack(id))
            .transpose()?
            .map(|pack| pack.content.warnings)
            .unwrap_or_default();
        Ok(PrepareResult {
            handoff_id: view.handoff.id,
            work_item_id: view.work_item.id,
            status: view.handoff.status,
            version: view.handoff.version,
            context_pack: pack,
            warnings,
            created_at: view.handoff.created_at,
        })
    }

    fn resolve_work_item(
        &self,
        tx: &Transaction<'_>,
        actor: &str,
        input: &WorkItemInput,
        now: i64,
    ) -> Result<WorkItem> {
        if let Some(id) = input.id.as_deref() {
            let item = self.load_work_item(id)?;
            if let Some(goal) = input.goal.as_deref()
                && goal != item.goal
            {
                return Err(invalid(
                    "prepare cannot overwrite an existing work item goal",
                ));
            }
            if !input.acceptance_criteria.is_empty()
                && input.acceptance_criteria != item.acceptance_criteria
            {
                return Err(invalid(
                    "prepare cannot overwrite existing acceptance criteria",
                ));
            }
            return Ok(item);
        }
        let title = input.title.clone().unwrap_or_default();
        let goal = input.goal.clone().unwrap_or_default();
        let id = self.new_id("wi_")?;
        tx.execute(
            "INSERT INTO handoff_work_item(
                id,project,title,goal,acceptance_json,status,external_ref_json,created_by,created_at,updated_at,version
             ) VALUES(?,?,?,?,?,'open',?,?,?,?,1)",
            params![
                id,
                self.project,
                title.trim(),
                goal.trim(),
                serde_json::to_string(&input.acceptance_criteria)?,
                input
                    .external_ref
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?,
                actor.trim(),
                now,
                now
            ],
        )?;
        self.load_work_item_tx(tx, &id)
    }

    fn upsert_session(
        &self,
        tx: &Transaction<'_>,
        actor: &str,
        input: &SessionRefInput,
        now: i64,
    ) -> Result<SessionRef> {
        let provider = SessionProvider::parse(input.provider.as_deref().unwrap_or(actor));
        let mut native = input
            .native_session_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        let imported = input
            .imported_session_ref
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        if native.is_none()
            && let Some(imported) = imported.as_deref()
        {
            native = native_id_from_imported(provider, imported);
        }
        if let Some(native) = native.as_deref()
            && let Some(existing) = self.session_by_native(provider.as_str(), native)?
        {
            return Ok(existing);
        }
        let (capture, confidence) = match (&native, &imported) {
            (Some(_), Some(_)) => (
                CaptureStatus::Imported,
                IdentityConfidence::ProviderReported,
            ),
            (Some(_), None) => (
                CaptureStatus::Supplied,
                IdentityConfidence::ProviderReported,
            ),
            (None, Some(_)) => (CaptureStatus::Partial, IdentityConfidence::Inferred),
            (None, None) => (CaptureStatus::Unavailable, IdentityConfidence::Unknown),
        };
        let previous = match input.previous_native_session_id.as_deref() {
            Some(previous) => self
                .session_by_native(provider.as_str(), previous)?
                .map(|session| session.id),
            None => None,
        };
        let id = self.new_id("sr_")?;
        tx.execute(
            "INSERT INTO handoff_session_ref(
                id,project,provider,native_session_id,imported_session_ref,agent_label,workspace_ref,
                capture_status,identity_confidence,started_at,previous_session_ref_id,metadata_json
             ) VALUES(?,?,?,?,?,?,NULL,?,?,?,?, '{}')",
            params![
                id,
                self.project,
                provider.as_str(),
                native,
                imported,
                actor.trim(),
                capture.as_str(),
                confidence.as_str(),
                now,
                previous
            ],
        )?;
        self.load_session_tx(tx, &id)
    }

    fn link_session(
        &self,
        tx: &Transaction<'_>,
        work_item_id: &str,
        session_ref_id: &str,
        role: &str,
        actor: &str,
        now: i64,
    ) -> Result<()> {
        tx.execute(
            "INSERT OR IGNORE INTO handoff_work_session(
                work_item_id,session_ref_id,role,linked_by,linked_at,source,metadata_json
             ) VALUES(?,?,?,?,?,'handoff','{}')",
            params![work_item_id, session_ref_id, role, actor.trim(), now],
        )?;
        Ok(())
    }

    fn insert_pack(&self, tx: &Transaction<'_>, insert: PackInsert<'_>) -> Result<()> {
        let PackInsert {
            pack_id,
            handoff_id,
            parent,
            pack,
            digest,
            budget,
            used,
            freshness,
            now,
        } = insert;
        let revision = serde_json::to_string(&pack.revision)?;
        let manifest = json!({
            "sections": ["task","progress","decisions","domain_context","code_context","memory_context","evidence","verification","coverage"],
            "coverage": pack.coverage,
            "warnings": pack.warnings,
        });
        tx.execute(
            "INSERT INTO handoff_context_pack(
                id,project,handoff_id,parent_pack_id,schema_version,revision_json,manifest_json,
                content_json,digest,byte_limit,used_bytes,freshness,created_at
             ) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                pack_id,
                self.project,
                handoff_id,
                parent,
                pack.schema_version,
                revision,
                serde_json::to_string(&manifest)?,
                serde_json::to_string(pack)?,
                digest,
                budget as i64,
                used as i64,
                freshness.as_str(),
                now
            ],
        )?;
        Ok(())
    }

    fn insert_evidence(
        &self,
        tx: &Transaction<'_>,
        handoff_id: &str,
        pack_id: &str,
        evidence: &[EvidenceRef],
    ) -> Result<()> {
        for item in evidence {
            tx.execute(
                "INSERT INTO handoff_evidence(
                    project,handoff_id,context_pack_id,role,section,kind,locator_json,source_digest,
                    provenance,freshness,included,omission_reason
                 ) VALUES(?,?,?,'pack',NULL,?,?,?,?,?,1,NULL)",
                params![
                    self.project,
                    handoff_id,
                    pack_id,
                    item.kind,
                    serde_json::to_string(&item.locator)?,
                    item.source_digest,
                    item.provenance,
                    item.freshness.as_str()
                ],
            )?;
        }
        Ok(())
    }

    fn append_event(
        &self,
        tx: &Transaction<'_>,
        handoff_id: &str,
        event_type: &str,
        actor: &str,
        now: i64,
        payload: Value,
    ) -> Result<()> {
        let sequence: i64 = tx.query_row(
            "SELECT COALESCE(MAX(sequence),0)+1 FROM handoff_event WHERE handoff_id=?1",
            params![handoff_id],
            |row| row.get(0),
        )?;
        tx.execute(
            "INSERT INTO handoff_event(
                project,handoff_id,sequence,event_type,actor,occurred_at,payload_json,payload_digest
             ) VALUES(?,?,?,?,?,?,?,?)",
            params![
                self.project,
                handoff_id,
                sequence,
                event_type,
                actor.trim(),
                now,
                serde_json::to_string(&payload)?,
                payload_digest(&payload)
            ],
        )?;
        Ok(())
    }

    fn recover_due(&self, now: i64) -> Result<()> {
        let mut stmt = self.db.prepare(
            "SELECT id FROM handoff
             WHERE project=?1 AND status IN ('prepared','accepted')
               AND expires_at IS NOT NULL AND expires_at<=?2",
        )?;
        let expired = stmt
            .query_map(params![self.project, now], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in expired {
            let tx = self.db.unchecked_transaction()?;
            let updated = tx.execute(
                "UPDATE handoff SET status='expired', lease_until=NULL, version=version+1
                 WHERE project=?1 AND id=?2 AND status IN ('prepared','accepted')",
                params![self.project, id],
            )?;
            if updated == 1 {
                self.append_event(&tx, &id, "expired", "memora", now, json!({}))?;
            }
            tx.commit()?;
        }

        let mut stmt = self.db.prepare(
            "SELECT id FROM handoff
             WHERE project=?1 AND status='accepted'
               AND lease_until IS NOT NULL AND lease_until<=?2",
        )?;
        let stale = stmt
            .query_map(params![self.project, now], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in stale {
            if let Ok(current) = self.load_handoff_raw(&id) {
                self.release_expired_lease(&current, "memora", now)?;
            }
        }
        Ok(())
    }

    fn release_expired_lease(&self, current: &WorkHandoff, actor: &str, now: i64) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        let updated = tx.execute(
            "UPDATE handoff
             SET status='prepared', accepted_by=NULL, accepted_at=NULL, target_session_ref_id=NULL,
                 lease_owner=NULL, lease_until=NULL, heartbeat_at=NULL, version=version+1
             WHERE project=?1 AND id=?2 AND status='accepted' AND lease_until IS NOT NULL AND lease_until<=?3",
            params![self.project, current.id, now],
        )?;
        if updated == 1 {
            self.append_event(
                &tx,
                &current.id,
                "lease_expired",
                actor,
                now,
                json!({"previous_owner": current.lease_owner}),
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn transition_prepared(
        &self,
        actor: &str,
        handoff_id: &str,
        expected_version: i64,
        transition: PreparedTransition,
    ) -> Result<WorkHandoff> {
        let PreparedTransition {
            status,
            event,
            payload,
            now,
            check_target,
        } = transition;
        self.recover_due(now)?;
        let current = self.load_handoff(handoff_id, now)?;
        self.require_version(&current, expected_version)?;
        if current.status != WorkHandoffStatus::Prepared {
            return Err(state_conflict("handoff must be prepared"));
        }
        if check_target
            && let Some(target) = current.target_agent.as_deref()
            && target != actor.trim()
        {
            return Err(actor_mismatch("actor is not the target agent"));
        }
        let tx = self.db.unchecked_transaction()?;
        let updated = tx.execute(
            "UPDATE handoff SET status=?1, version=version+1
             WHERE project=?2 AND id=?3 AND status='prepared' AND version=?4",
            params![status.as_str(), self.project, handoff_id, expected_version],
        )?;
        if updated != 1 {
            return Err(self.conflict_after_write(handoff_id, expected_version, now)?);
        }
        self.append_event(&tx, handoff_id, event, actor, now, payload)?;
        tx.commit()?;
        self.load_handoff(handoff_id, now)
    }

    fn require_version(&self, handoff: &WorkHandoff, expected: i64) -> Result<()> {
        if handoff.version != expected {
            return Err(crate::error::HandoffError::VersionConflict {
                expected,
                actual: handoff.version,
            }
            .into());
        }
        Ok(())
    }

    fn require_refresh_actor(&self, handoff: &WorkHandoff, actor: &str) -> Result<()> {
        let actor = actor.trim();
        if handoff.from_agent == actor {
            return Ok(());
        }
        if handoff.target_agent.as_deref() == Some(actor) {
            return Ok(());
        }
        Err(actor_mismatch(
            "only the source actor or target actor can refresh this handoff",
        ))
    }

    fn require_lease_owner(&self, handoff: &WorkHandoff, actor: &str, now: i64) -> Result<()> {
        if handoff.accepted_by.as_deref() != Some(actor.trim())
            || handoff.lease_owner.as_deref() != Some(actor.trim())
        {
            return Err(actor_mismatch("actor is not the lease owner"));
        }
        if handoff.lease_until.is_some_and(|until| until <= now) {
            return Err(state_conflict("lease has expired"));
        }
        Ok(())
    }

    fn conflict_after_write(
        &self,
        handoff_id: &str,
        expected_version: i64,
        now: i64,
    ) -> Result<anyhow::Error> {
        match self.load_handoff(handoff_id, now) {
            Ok(current) if current.version != expected_version => {
                Ok(crate::error::HandoffError::VersionConflict {
                    expected: expected_version,
                    actual: current.version,
                }
                .into())
            }
            Ok(_) => Ok(state_conflict(
                "handoff changed state before the write completed",
            )),
            Err(_) => Ok(not_found()),
        }
    }

    fn load_handoff(&self, id: &str, now: i64) -> Result<WorkHandoff> {
        self.recover_due(now)?;
        self.load_handoff_raw(id)
    }

    fn load_handoff_raw(&self, id: &str) -> Result<WorkHandoff> {
        validate::text(id, "handoff id", 80, true)?;
        let row = self
            .db
            .query_row(
                "SELECT id,project,work_item_id,from_session_ref_id,from_agent,target_agent,target_role,
                        target_session_ref_id,reason,status,context_pack_id,version,idempotency_key,
                        accepted_by,created_at,accepted_at,completed_at,expires_at,lease_owner,lease_until,
                        heartbeat_at,result_json,session_handoff_id
                 FROM handoff WHERE project=?1 AND id=?2",
                params![self.project, id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, Option<String>>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, String>(9)?,
                        row.get::<_, Option<String>>(10)?,
                        row.get::<_, i64>(11)?,
                        row.get::<_, Option<String>>(12)?,
                        row.get::<_, Option<String>>(13)?,
                        row.get::<_, i64>(14)?,
                        row.get::<_, Option<i64>>(15)?,
                        row.get::<_, Option<i64>>(16)?,
                        row.get::<_, Option<i64>>(17)?,
                        row.get::<_, Option<String>>(18)?,
                        row.get::<_, Option<i64>>(19)?,
                        row.get::<_, Option<i64>>(20)?,
                        row.get::<_, Option<String>>(21)?,
                        row.get::<_, Option<i64>>(22)?,
                    ))
                },
            )
            .optional()?
            .ok_or_else(not_found)?;
        Ok(WorkHandoff {
            from_session: row
                .3
                .as_deref()
                .map(|id| self.load_session(id))
                .transpose()?,
            target_session: row
                .7
                .as_deref()
                .map(|id| self.load_session(id))
                .transpose()?,
            reason: HandoffReason::parse(&row.8)?,
            status: WorkHandoffStatus::parse(&row.9)?,
            result: row.21.as_deref().map(serde_json::from_str).transpose()?,
            id: row.0,
            project: row.1,
            work_item_id: row.2,
            from_agent: row.4,
            target_agent: row.5,
            target_role: row.6,
            context_pack_id: row.10,
            version: row.11,
            idempotency_key: row.12,
            accepted_by: row.13,
            created_at: row.14,
            accepted_at: row.15,
            completed_at: row.16,
            expires_at: row.17,
            lease_owner: row.18,
            lease_until: row.19,
            heartbeat_at: row.20,
            session_handoff_id: row.22,
        })
    }

    fn load_work_item(&self, id: &str) -> Result<WorkItem> {
        self.load_work_item_conn(self.db, id)
    }

    fn load_work_item_tx(&self, tx: &Transaction<'_>, id: &str) -> Result<WorkItem> {
        self.load_work_item_conn(tx, id)
    }

    fn load_work_item_conn(&self, db: &Connection, id: &str) -> Result<WorkItem> {
        db.query_row(
            "SELECT id,project,title,goal,acceptance_json,status,external_ref_json,created_by,created_at,updated_at,version
             FROM handoff_work_item WHERE project=?1 AND id=?2",
            params![self.project, id],
            |row| {
                Ok(WorkItem {
                    id: row.get(0)?,
                    project: row.get(1)?,
                    title: row.get(2)?,
                    goal: row.get(3)?,
                    acceptance_criteria: serde_json::from_str(&row.get::<_, String>(4)?).unwrap_or_default(),
                    status: WorkItemStatus::parse(&row.get::<_, String>(5)?).unwrap_or_default(),
                    external_ref: row
                        .get::<_, Option<String>>(6)?
                        .and_then(|value| serde_json::from_str(&value).ok()),
                    created_by: row.get(7)?,
                    created_at: row.get(8)?,
                    updated_at: row.get(9)?,
                    version: row.get(10)?,
                })
            },
        )
        .optional()?
        .ok_or_else(not_found)
    }

    fn load_session(&self, id: &str) -> Result<SessionRef> {
        self.load_session_conn(self.db, id)
    }

    fn load_session_tx(&self, tx: &Transaction<'_>, id: &str) -> Result<SessionRef> {
        self.load_session_conn(tx, id)
    }

    fn load_session_conn(&self, db: &Connection, id: &str) -> Result<SessionRef> {
        db.query_row(
            "SELECT id,project,provider,native_session_id,imported_session_ref,agent_label,workspace_ref,
                    capture_status,identity_confidence,started_at,ended_at,previous_session_ref_id
             FROM handoff_session_ref WHERE project=?1 AND id=?2",
            params![self.project, id],
            |row| {
                Ok(SessionRef {
                    id: row.get(0)?,
                    project: row.get(1)?,
                    provider: row.get(2)?,
                    native_session_id: row.get(3)?,
                    imported_session_ref: row.get(4)?,
                    agent_label: row.get(5)?,
                    workspace_ref: row.get(6)?,
                    capture_status: CaptureStatus::parse(&row.get::<_, String>(7)?)
                        .unwrap_or(CaptureStatus::Unavailable),
                    identity_confidence: IdentityConfidence::parse(&row.get::<_, String>(8)?)
                        .unwrap_or(IdentityConfidence::Unknown),
                    started_at: row.get(9)?,
                    ended_at: row.get(10)?,
                    previous_session_ref_id: row.get(11)?,
                })
            },
        )
        .optional()?
        .ok_or_else(not_found)
    }

    fn session_by_native(&self, provider: &str, native: &str) -> Result<Option<SessionRef>> {
        let id = self
            .db
            .query_row(
                "SELECT id FROM handoff_session_ref
                 WHERE project=?1 AND provider=?2 AND native_session_id=?3",
                params![self.project, provider, native],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        id.map(|id| self.load_session(&id)).transpose()
    }

    fn load_pack(&self, id: &str) -> Result<ContextPack> {
        self.db
            .query_row(
                "SELECT id,project,handoff_id,parent_pack_id,schema_version,revision_json,manifest_json,
                        content_json,digest,byte_limit,used_bytes,freshness,created_at
                 FROM handoff_context_pack WHERE project=?1 AND id=?2",
                params![self.project, id],
                |row| {
                    let revision: PackRevision =
                        serde_json::from_str(&row.get::<_, String>(5)?).unwrap_or(PackRevision {
                            base_commit: None,
                            workspace_digest: None,
                            code_index_revision: None,
                            memory_watermark: None,
                            knowledge_revision: None,
                            capture_source: "caller_reported".into(),
                        });
                    let content: ContextPackContent =
                        serde_json::from_str(&row.get::<_, String>(7)?).map_err(|error| {
                            rusqlite::Error::FromSqlConversionFailure(
                                7,
                                rusqlite::types::Type::Text,
                                Box::new(error),
                            )
                        })?;
                    Ok(ContextPack {
                        id: row.get(0)?,
                        project: row.get(1)?,
                        handoff_id: row.get(2)?,
                        parent_pack_id: row.get(3)?,
                        schema_version: row.get(4)?,
                        revision,
                        manifest: serde_json::from_str(&row.get::<_, String>(6)?).unwrap_or(json!({})),
                        content,
                        digest: row.get(8)?,
                        byte_limit: row.get::<_, i64>(9)? as usize,
                        used_bytes: row.get::<_, i64>(10)? as usize,
                        freshness: PackFreshness::parse(&row.get::<_, String>(11)?)
                            .unwrap_or(PackFreshness::Unavailable),
                        created_at: row.get(12)?,
                    })
                },
            )
            .optional()?
            .ok_or_else(not_found)
    }

    fn recent_events(&self, handoff_id: &str, limit: usize) -> Result<Vec<HandoffEvent>> {
        let mut stmt = self.db.prepare(
            "SELECT sequence,event_type,actor,occurred_at,payload_json,payload_digest
             FROM handoff_event WHERE project=?1 AND handoff_id=?2
             ORDER BY sequence DESC LIMIT ?3",
        )?;
        let mut events = stmt
            .query_map(params![self.project, handoff_id, limit as i64], |row| {
                Ok(HandoffEvent {
                    sequence: row.get(0)?,
                    event_type: row.get(1)?,
                    actor: row.get(2)?,
                    occurred_at: row.get(3)?,
                    payload: serde_json::from_str(&row.get::<_, String>(4)?).unwrap_or(json!({})),
                    payload_digest: row.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        events.reverse();
        Ok(events)
    }

    fn work_sessions(&self, work_item_id: &str) -> Result<Vec<WorkSessionLink>> {
        let mut stmt = self.db.prepare(
            "SELECT work_item_id,session_ref_id,role,linked_by,linked_at,source
             FROM handoff_work_session WHERE work_item_id=?1 ORDER BY linked_at, role",
        )?;
        Ok(stmt
            .query_map(params![work_item_id], |row| {
                Ok(WorkSessionLink {
                    work_item_id: row.get(0)?,
                    session_ref_id: row.get(1)?,
                    role: row.get(2)?,
                    linked_by: row.get(3)?,
                    linked_at: row.get(4)?,
                    source: row.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    fn handoff_by_idempotency(&self, key: &str) -> Result<Option<(String, Option<String>)>> {
        self.db
            .query_row(
                "SELECT id, request_digest FROM handoff WHERE project=?1 AND idempotency_key=?2",
                params![self.project, key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(Into::into)
    }

    // Primary keys are global across projects. Per-project row counts
    // and second-resolution timestamps can collide even in one transaction.
    fn new_id(&self, prefix: &str) -> Result<String> {
        Ok(self
            .db
            .query_row("SELECT ?1 || lower(hex(randomblob(16)))", [prefix], |r| {
                r.get(0)
            })?)
    }
}

struct PackInsert<'a> {
    pack_id: &'a str,
    handoff_id: &'a str,
    parent: Option<&'a str>,
    pack: &'a ContextPackContent,
    digest: &'a str,
    budget: usize,
    used: usize,
    freshness: PackFreshness,
    now: i64,
}

struct PreparedTransition {
    status: WorkHandoffStatus,
    event: &'static str,
    payload: Value,
    now: i64,
    check_target: bool,
}

fn floor_char_boundary(bytes: &[u8], index: usize) -> usize {
    let mut index = index.min(bytes.len());
    while index > 0 && index < bytes.len() && !is_char_boundary(bytes, index) {
        index -= 1;
    }
    index
}

fn ceil_char_boundary(bytes: &[u8], index: usize) -> usize {
    let mut index = index.min(bytes.len());
    while index < bytes.len() && !is_char_boundary(bytes, index) {
        index += 1;
    }
    index
}

fn is_char_boundary(bytes: &[u8], index: usize) -> bool {
    index == 0 || index == bytes.len() || (bytes[index] & 0b1100_0000) != 0b1000_0000
}

fn pack_freshness(pack: &ContextPackContent) -> PackFreshness {
    if pack
        .warnings
        .iter()
        .any(|warning| warning.contains("stale"))
    {
        PackFreshness::Stale
    } else if !pack.warnings.is_empty()
        || pack
            .coverage
            .missing
            .iter()
            .any(|item| item != "domain_context")
    {
        PackFreshness::Partial
    } else {
        PackFreshness::Current
    }
}

fn pack_diff(
    previous: Option<&ContextPack>,
    next: &ContextPackContent,
) -> crate::domain::RefreshDiff {
    let previous_ids = previous
        .map(|pack| evidence_keys(&pack.content))
        .unwrap_or_default();
    let next_ids = evidence_keys(next);
    crate::domain::RefreshDiff {
        added: next_ids
            .iter()
            .filter(|item| !previous_ids.contains(item))
            .cloned()
            .collect(),
        removed: previous_ids
            .iter()
            .filter(|item| !next_ids.contains(item))
            .cloned()
            .collect(),
        stale: next
            .evidence
            .iter()
            .filter(|item| item.freshness == crate::EvidenceFreshness::Stale)
            .map(|item| item.kind.clone())
            .collect(),
        omitted_by_budget: next.coverage.omitted_by_budget.clone(),
    }
}

fn evidence_keys(pack: &ContextPackContent) -> Vec<String> {
    pack.evidence
        .iter()
        .map(|item| format!("{}:{}", item.kind, item.locator))
        .collect()
}

#[allow(dead_code)]
fn _digest_marker(value: &str) -> String {
    canonical_digest(&value).unwrap_or_default()
}
