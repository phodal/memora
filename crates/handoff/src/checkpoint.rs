//! Native work checkpoints: intent, session slices, changes, validations, commits and PRs.
//!
//! These tables are independent of the memory scan-offset `checkpoint` table.
//! Full transcripts are never stored.

use crate::git::{self, git_stdout};
use crate::validate;
use anyhow::{Context as _, Result, ensure};
use memora_storage::{Connection, apply_sql};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const PROMPT_LIMIT: usize = 2_000;
const INTENT_LIMIT: usize = 2_000;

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

pub struct CheckpointStore<'a> {
    db: &'a Connection,
    project: &'a str,
}

impl<'a> CheckpointStore<'a> {
    pub fn ensure_schema(db: &Connection) -> Result<()> {
        apply_sql(db, include_str!("checkpoint_schema.sql"))?;
        Ok(())
    }

    pub fn new(db: &'a Connection, project: &'a str) -> Result<Self> {
        Self::ensure_schema(db)?;
        ensure!(!project.trim().is_empty(), "project is required");
        Ok(Self { db, project })
    }

    pub fn create(
        &self,
        mut draft: CheckpointDraft,
        actor: &str,
        now: i64,
    ) -> Result<CheckpointView> {
        normalize_draft(&mut draft)?;
        let id = match draft.id.clone() {
            Some(id) => id,
            None => self.new_id("wc_")?,
        };
        if let Some(existing) = self.load_checkpoint(&id)? {
            return self.record(&existing.id, draft, actor, now);
        }
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO work_checkpoint(
                id,project,work_item_id,intent,branch,review_status,created_at,updated_at,source,external_id,cwd
             ) VALUES(?,?,?,?,?,'proposed',?,?,?,?,?)",
            params![
                id,
                self.project,
                draft.work_item_id,
                draft.intent,
                draft.branch,
                now,
                now,
                draft.source,
                draft.external_id,
                draft.cwd,
            ],
        )?;
        insert_children(&tx, self.project, &id, &draft, now)?;
        append_audit(
            &tx,
            self.project,
            &id,
            actor,
            "proposed",
            json!({"source": draft.source}),
            now,
        )?;
        tx.commit()?;
        self.show(&id)
    }

    pub fn record(
        &self,
        id: &str,
        mut draft: CheckpointDraft,
        actor: &str,
        now: i64,
    ) -> Result<CheckpointView> {
        normalize_draft(&mut draft)?;
        let existing = self
            .load_checkpoint(id)?
            .with_context(|| format!("checkpoint {id} was not found"))?;
        ensure!(
            existing.review_status != "rejected",
            "rejected checkpoints cannot be updated"
        );
        let id = existing.id.clone();
        let tx = self.db.unchecked_transaction()?;
        let fields_changed = draft.intent != existing.intent
            || draft
                .work_item_id
                .as_ref()
                .is_some_and(|value| existing.work_item_id.as_ref() != Some(value))
            || draft
                .branch
                .as_ref()
                .is_some_and(|value| existing.branch.as_ref() != Some(value))
            || draft
                .cwd
                .as_ref()
                .is_some_and(|value| existing.cwd.as_ref() != Some(value));
        tx.execute(
            "UPDATE work_checkpoint SET
                work_item_id=COALESCE(?, work_item_id),
                intent=?,
                branch=COALESCE(?, branch),
                cwd=COALESCE(?, cwd),
                updated_at=?
             WHERE project=? AND id=?",
            params![
                draft.work_item_id,
                draft.intent,
                draft.branch,
                draft.cwd,
                now,
                self.project,
                id
            ],
        )?;
        let children_changed = insert_children(&tx, self.project, &id, &draft, now)?;
        if existing.review_status == "confirmed" && (fields_changed || children_changed) {
            tx.execute(
                "UPDATE work_checkpoint SET review_status='proposed', updated_at=? WHERE project=? AND id=?",
                params![now, self.project, id],
            )?;
            append_audit(
                &tx,
                self.project,
                &id,
                actor,
                "reopened",
                json!({"from": "confirmed", "to": "proposed", "reason": "new evidence"}),
                now,
            )?;
        }
        append_audit(
            &tx,
            self.project,
            &id,
            actor,
            "recorded",
            json!({"source": draft.source}),
            now,
        )?;
        tx.commit()?;
        self.show(&id)
    }

    pub fn list(&self, limit: usize) -> Result<Vec<WorkCheckpoint>> {
        let limit = limit.clamp(1, 100) as i64;
        let mut stmt = self.db.prepare(
            "SELECT id,project,work_item_id,intent,branch,review_status,created_at,updated_at,source,external_id,cwd
             FROM work_checkpoint WHERE project=? ORDER BY updated_at DESC, id DESC LIMIT ?",
        )?;
        let rows = stmt.query_map(params![self.project, limit], checkpoint_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn list_all(&self) -> Result<Vec<WorkCheckpoint>> {
        let mut stmt = self.db.prepare(
            "SELECT id,project,work_item_id,intent,branch,review_status,created_at,updated_at,source,external_id,cwd
             FROM work_checkpoint WHERE project=? ORDER BY updated_at DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![self.project], checkpoint_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn show(&self, id: &str) -> Result<CheckpointView> {
        let checkpoint = self
            .load_checkpoint(id)?
            .with_context(|| format!("checkpoint {id} was not found"))?;
        let canonical = checkpoint.id.clone();
        Ok(CheckpointView {
            slices: self.load_slices(&canonical)?,
            changes: self.load_changes(&canonical)?,
            validations: self.load_validations(&canonical)?,
            commits: self.load_commits(&canonical)?,
            pull_requests: self.load_prs(&canonical)?,
            audit: self.load_audit(&canonical)?,
            checkpoint,
        })
    }

    /// Read checkpoint validations through the shared evidence contract.
    pub fn validation_evidence(&self, id: &str) -> Result<Vec<ValidationEvidence>> {
        Ok(self
            .show(id)?
            .validations
            .iter()
            .map(CheckpointValidation::to_evidence)
            .collect())
    }

    pub fn review(&self, id: &str, approve: bool, actor: &str, now: i64) -> Result<CheckpointView> {
        validate::text(actor, "actor", 256, true)?;
        let existing = self
            .load_checkpoint(id)?
            .with_context(|| format!("checkpoint {id} was not found"))?;
        let id = existing.id.clone();
        let pending_links = self.has_proposed_links(&id)?;
        ensure!(
            existing.review_status == "proposed" || pending_links,
            "only proposed checkpoints or newly added proposed links can be reviewed"
        );
        let status = if approve { "confirmed" } else { "rejected" };
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "UPDATE work_checkpoint SET review_status=?, updated_at=? WHERE project=? AND id=?",
            params![status, now, self.project, id],
        )?;
        tx.execute(
            "UPDATE work_checkpoint_commit SET review_status=? WHERE project=? AND checkpoint_id=? AND review_status='proposed'",
            params![status, self.project, id],
        )?;
        tx.execute(
            "UPDATE work_checkpoint_pr SET review_status=? WHERE project=? AND checkpoint_id=? AND review_status='proposed'",
            params![status, self.project, id],
        )?;
        append_audit(
            &tx,
            self.project,
            &id,
            actor,
            status,
            json!({"from": existing.review_status, "to": status}),
            now,
        )?;
        tx.commit()?;
        self.show(&id)
    }

    pub fn for_commit(&self, sha: &str) -> Result<Vec<CheckpointView>> {
        validate::git_object_id(Some(sha), "commit")?;
        let mut stmt = self.db.prepare(
            "SELECT DISTINCT checkpoint_id FROM work_checkpoint_commit
             WHERE project=? AND (commit_sha=? OR commit_sha LIKE ?)
             ORDER BY checkpoint_id",
        )?;
        let ids = stmt
            .query_map(params![self.project, sha, format!("{sha}%")], |row| {
                row.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.into_iter().map(|id| self.show(&id)).collect()
    }

    pub fn for_pr(&self, number: i64) -> Result<Vec<CheckpointView>> {
        ensure!(number > 0, "pull request number must be positive");
        let mut stmt = self.db.prepare(
            "SELECT DISTINCT checkpoint_id FROM work_checkpoint_pr
             WHERE project=? AND pr_number=? ORDER BY checkpoint_id",
        )?;
        let ids = stmt
            .query_map(params![self.project, number], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.into_iter().map(|id| self.show(&id)).collect()
    }

    pub fn for_symbol(&self, symbol: &str) -> Result<Vec<CheckpointView>> {
        validate::text(symbol, "symbol", 256, true)?;
        let mut stmt = self.db.prepare(
            "SELECT DISTINCT checkpoint_id FROM work_checkpoint_change
             WHERE project=? AND (symbol_name=? OR stable_id=? OR symbol_name LIKE ? ESCAPE '\\')
             ORDER BY checkpoint_id",
        )?;
        let ids = stmt
            .query_map(
                params![
                    self.project,
                    symbol,
                    symbol,
                    format!("%{}%", like_escape(symbol))
                ],
                |row| row.get::<_, String>(0),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.into_iter().map(|id| self.show(&id)).collect()
    }

    pub fn for_session(&self, session_id: &str) -> Result<Vec<CheckpointView>> {
        validate::text(session_id, "session", 256, true)?;
        let mut stmt = self.db.prepare(
            "SELECT DISTINCT checkpoint_id FROM work_checkpoint_slice
             WHERE project=? AND session_id=? ORDER BY checkpoint_id",
        )?;
        let ids = stmt
            .query_map(params![self.project, session_id], |row| {
                row.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.into_iter().map(|id| self.show(&id)).collect()
    }

    pub fn for_branch(&self, branch: &str) -> Result<Vec<CheckpointView>> {
        validate::optional_text(Some(branch), "branch", 256)?;
        let mut stmt = self.db.prepare(
            "SELECT id FROM work_checkpoint
             WHERE project=? AND branch=? ORDER BY updated_at DESC, id DESC",
        )?;
        let ids = stmt
            .query_map(params![self.project, branch], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.into_iter().map(|id| self.show(&id)).collect()
    }

    pub fn find_by_external(&self, source: &str, external_id: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row(
                "SELECT id FROM work_checkpoint WHERE project=? AND source=? AND external_id=?",
                params![self.project, source, external_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub(crate) fn publishable_commit_links(&self) -> Result<Vec<(String, String)>> {
        let mut stmt = self.db.prepare(
            "SELECT c.checkpoint_id,c.commit_sha FROM work_checkpoint_commit c
             JOIN work_checkpoint w ON w.id=c.checkpoint_id AND w.project=c.project
             LEFT JOIN work_checkpoint_publication p ON p.checkpoint_id=w.id
             WHERE c.project=? AND c.review_status='confirmed' AND w.review_status='confirmed'
               AND w.source!='entire_import' AND p.checkpoint_id IS NULL
             ORDER BY c.checkpoint_id,c.commit_sha",
        )?;
        let rows = stmt.query_map([self.project], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub(crate) fn published_checkpoint(&self, id: &str) -> Result<Option<(String, String)>> {
        Ok(self.db.query_row(
            "SELECT checkpoint_id, revision FROM work_checkpoint_publication WHERE project=? AND published_id=?",
            params![self.project, id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?)
    }

    pub(crate) fn is_imported_checkpoint(&self, id: &str) -> Result<bool> {
        Ok(self
            .db
            .prepare(
                "SELECT 1 FROM work_checkpoint_publication WHERE project=? AND checkpoint_id=?",
            )?
            .exists(params![self.project, id])?)
    }

    pub(crate) fn import_published(
        &self,
        publication: crate::checkpoint_sync::Publication<'_>,
        mut draft: CheckpointDraft,
        actor: &str,
        now: i64,
    ) -> Result<String> {
        normalize_draft(&mut draft)?;
        validate::text(actor, "actor", 256, true)?;
        let current = rusqlite::Transaction::new_unchecked(
            self.db,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let previous = self.published_checkpoint(publication.id)?;
        ensure!(
            previous.as_ref().map(|(_, revision)| revision.as_str()) == publication.previous,
            "checkpoint import changed concurrently; retry the pull"
        );
        let local_id = if let Some((id, _)) = previous {
            let existing = self
                .load_checkpoint(&id)?
                .context("imported checkpoint is missing")?;
            ensure!(
                existing.review_status != "rejected",
                "rejected checkpoints cannot be updated"
            );
            let changed = insert_children(&current, self.project, &id, &draft, now)?
                || existing.intent != draft.intent
                || existing.branch != draft.branch;
            current.execute(
                "UPDATE work_checkpoint SET intent=?,branch=?,review_status=?,updated_at=? WHERE project=? AND id=?",
                params![draft.intent, draft.branch, if changed { "proposed" } else { &existing.review_status }, now, self.project, id],
            )?;
            id
        } else {
            ensure!(
                self.load_checkpoint(publication.id)?.is_none(),
                "a local checkpoint already uses this published identifier"
            );
            let taken = current
                .prepare("SELECT 1 FROM work_checkpoint WHERE id=?")?
                .exists([publication.id])?;
            let id = if taken {
                self.new_id("wc_")?
            } else {
                publication.id.to_owned()
            };
            current.execute(
                "INSERT INTO work_checkpoint(id,project,intent,branch,created_at,updated_at,source,external_id)
                 VALUES(?,?,?,?,?,?,'native',?)",
                params![id, self.project, draft.intent, draft.branch, now, now, publication.id],
            )?;
            insert_children(&current, self.project, &id, &draft, now)?;
            id
        };
        current.execute(
            "INSERT INTO work_checkpoint_publication(project,published_id,checkpoint_id,revision) VALUES(?,?,?,?)
             ON CONFLICT(project,published_id) DO UPDATE SET revision=excluded.revision",
            params![self.project, publication.id, local_id, publication.revision],
        )?;
        append_audit(
            &current,
            self.project,
            &local_id,
            actor,
            "pulled_checkpoint",
            json!({"published_id":publication.id,"revision":publication.revision}),
            now,
        )?;
        current.commit()?;
        Ok(local_id)
    }

    pub fn link_commit(
        &self,
        checkpoint_id: &str,
        commit: CheckpointCommit,
        now: i64,
    ) -> Result<()> {
        let existing = self
            .load_checkpoint(checkpoint_id)?
            .with_context(|| format!("checkpoint {checkpoint_id} was not found"))?;
        if existing.review_status == "rejected" {
            return Ok(());
        }
        let checkpoint_id = existing.id;
        let tx = self.db.unchecked_transaction()?;
        let mutated = insert_commit(&tx, self.project, &checkpoint_id, &commit)?;
        if mutated {
            tx.execute(
                "UPDATE work_checkpoint SET updated_at=? WHERE project=? AND id=?",
                params![now, self.project, checkpoint_id],
            )?;
            if existing.review_status == "confirmed" {
                tx.execute(
                    "UPDATE work_checkpoint SET review_status='proposed', updated_at=? WHERE project=? AND id=?",
                    params![now, self.project, checkpoint_id],
                )?;
                append_audit(
                    &tx,
                    self.project,
                    &checkpoint_id,
                    "correlate",
                    "reopened",
                    json!({"from": "confirmed", "to": "proposed", "reason": "new commit link"}),
                    now,
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn candidates(&self) -> Result<Vec<SessionCandidate>> {
        let mut out = Vec::new();
        for checkpoint in self.list_all()? {
            if checkpoint.review_status == "rejected" {
                continue;
            }
            let slices = self.load_slices(&checkpoint.id)?;
            let files = self
                .load_changes(&checkpoint.id)?
                .into_iter()
                .map(|change| change.path)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>();
            if slices.is_empty() {
                out.push(SessionCandidate {
                    checkpoint_id: Some(checkpoint.id.clone()),
                    session_id: checkpoint.id.clone(),
                    started_at: Some(checkpoint.created_at),
                    ended_at: Some(checkpoint.updated_at),
                    cwd: checkpoint.cwd.clone(),
                    files,
                    intent: checkpoint.intent,
                    agent: None,
                });
                continue;
            }
            for slice in slices {
                out.push(SessionCandidate {
                    checkpoint_id: Some(checkpoint.id.clone()),
                    session_id: slice.session_id,
                    started_at: slice.started_at.or(Some(checkpoint.created_at)),
                    ended_at: slice.ended_at.or(Some(checkpoint.updated_at)),
                    cwd: slice.cwd.clone().or(checkpoint.cwd.clone()),
                    files: files.clone(),
                    intent: slice
                        .prompt_text
                        .clone()
                        .unwrap_or_else(|| checkpoint.intent.clone()),
                    agent: slice.agent,
                });
            }
        }
        Ok(out)
    }

    fn load_checkpoint(&self, id: &str) -> Result<Option<WorkCheckpoint>> {
        if let Some(found) = self
            .db
            .query_row(
                "SELECT id,project,work_item_id,intent,branch,review_status,created_at,updated_at,source,external_id,cwd
                 FROM work_checkpoint WHERE project=? AND id=?",
                params![self.project, id],
                checkpoint_row,
            )
            .optional()?
        {
            return Ok(Some(found));
        }
        Ok(self
            .db
            .query_row(
                "SELECT id,project,work_item_id,intent,branch,review_status,created_at,updated_at,source,external_id,cwd
                 FROM work_checkpoint WHERE project=? AND external_id=?",
                params![self.project, id],
                checkpoint_row,
            )
            .optional()?)
    }

    fn has_proposed_links(&self, id: &str) -> Result<bool> {
        let commits: i64 = self.db.query_row(
            "SELECT count(*) FROM work_checkpoint_commit WHERE project=? AND checkpoint_id=? AND review_status='proposed'",
            params![self.project, id],
            |row| row.get(0),
        )?;
        let prs: i64 = self.db.query_row(
            "SELECT count(*) FROM work_checkpoint_pr WHERE project=? AND checkpoint_id=? AND review_status='proposed'",
            params![self.project, id],
            |row| row.get(0),
        )?;
        Ok(commits + prs > 0)
    }

    fn load_slices(&self, id: &str) -> Result<Vec<CheckpointSlice>> {
        let mut stmt = self.db.prepare(
            "SELECT session_id,agent,turn_id,turn_index,prompt_text,started_at,ended_at,
                    evidence_path,evidence_position,evidence_hash,cwd
             FROM work_checkpoint_slice WHERE project=? AND checkpoint_id=?
             ORDER BY turn_index, id",
        )?;
        let rows = stmt.query_map(params![self.project, id], |row| {
            Ok(CheckpointSlice {
                session_id: row.get(0)?,
                agent: row.get(1)?,
                turn_id: row.get(2)?,
                turn_index: row.get(3)?,
                prompt_text: row.get(4)?,
                started_at: row.get(5)?,
                ended_at: row.get(6)?,
                evidence_path: row.get(7)?,
                evidence_position: row.get(8)?,
                evidence_hash: row.get(9)?,
                cwd: row.get(10)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    fn load_changes(&self, id: &str) -> Result<Vec<CheckpointChange>> {
        let mut stmt = self.db.prepare(
            "SELECT path,hunk_digest,blob_digest,symbol_name,stable_id,change_kind
             FROM work_checkpoint_change WHERE project=? AND checkpoint_id=? ORDER BY id",
        )?;
        let rows = stmt.query_map(params![self.project, id], |row| {
            Ok(CheckpointChange {
                path: row.get(0)?,
                hunk_digest: row.get(1)?,
                blob_digest: row.get(2)?,
                symbol_name: row.get(3)?,
                stable_id: row.get(4)?,
                change_kind: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    fn load_validations(&self, id: &str) -> Result<Vec<CheckpointValidation>> {
        let mut stmt = self.db.prepare(
            "SELECT kind,command,check_identity,status,target_paths,recorded_at,evidence_ref
             FROM work_checkpoint_validation WHERE project=? AND checkpoint_id=? ORDER BY id",
        )?;
        let rows = stmt.query_map(params![self.project, id], |row| {
            let paths: String = row.get(4)?;
            Ok(CheckpointValidation {
                kind: row.get(0)?,
                command: row.get(1)?,
                check_identity: row.get(2)?,
                status: row.get(3)?,
                target_paths: serde_json::from_str(&paths).unwrap_or_default(),
                recorded_at: row.get(5)?,
                evidence_ref: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    fn load_commits(&self, id: &str) -> Result<Vec<CheckpointCommit>> {
        let mut stmt = self.db.prepare(
            "SELECT commit_sha,repo,confidence,confidence_reason,trailer_key,review_status
             FROM work_checkpoint_commit WHERE project=? AND checkpoint_id=? ORDER BY id",
        )?;
        let rows = stmt.query_map(params![self.project, id], |row| {
            Ok(CheckpointCommit {
                commit_sha: row.get(0)?,
                repo: row.get(1)?,
                confidence: row.get(2)?,
                confidence_reason: row.get(3)?,
                trailer_key: row.get(4)?,
                review_status: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    fn load_prs(&self, id: &str) -> Result<Vec<CheckpointPr>> {
        let mut stmt = self.db.prepare(
            "SELECT provider,pr_number,pr_url,title,state,head_branch,base_branch,head_sha,
                    merge_commit_sha,confidence,review_status
             FROM work_checkpoint_pr WHERE project=? AND checkpoint_id=? ORDER BY id",
        )?;
        let rows = stmt.query_map(params![self.project, id], |row| {
            Ok(CheckpointPr {
                provider: row.get(0)?,
                pr_number: row.get(1)?,
                pr_url: row.get(2)?,
                title: row.get(3)?,
                state: row.get(4)?,
                head_branch: row.get(5)?,
                base_branch: row.get(6)?,
                head_sha: row.get(7)?,
                merge_commit_sha: row.get(8)?,
                confidence: row.get(9)?,
                review_status: row.get(10)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    fn load_audit(&self, id: &str) -> Result<Vec<CheckpointAudit>> {
        let mut stmt = self.db.prepare(
            "SELECT at,actor,action,detail FROM work_checkpoint_audit
             WHERE project=? AND checkpoint_id=? ORDER BY id",
        )?;
        let rows = stmt.query_map(params![self.project, id], |row| {
            let detail: String = row.get(3)?;
            Ok(CheckpointAudit {
                at: row.get(0)?,
                actor: row.get(1)?,
                action: row.get(2)?,
                detail: serde_json::from_str(&detail).unwrap_or(Value::Null),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    fn new_id(&self, prefix: &str) -> Result<String> {
        Ok(self
            .db
            .query_row("SELECT ?1 || lower(hex(randomblob(16)))", [prefix], |r| {
                r.get(0)
            })?)
    }
}

pub fn trailer_line(id: &str) -> Result<String> {
    validate_checkpoint_id(id)?;
    Ok(format!("Memora-Checkpoint: {id}"))
}

pub fn scan_trailers(message: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for line in message.lines() {
        let trimmed = line.trim();
        for key in ["Memora-Checkpoint", "Harness-Session", "Entire-Checkpoint"] {
            if let Some(value) = trailer_value(trimmed, key) {
                found.push((key.to_string(), value));
            }
        }
    }
    found
}

pub fn timestamps_overlap(commit_at: i64, started_at: Option<i64>, ended_at: Option<i64>) -> bool {
    let start = started_at.or(ended_at);
    let end = ended_at.or(started_at);
    match (start, end) {
        (Some(start), Some(end)) => {
            let lo = start.min(end) - 300;
            let hi = start.max(end) + 7_200;
            commit_at >= lo && commit_at <= hi
        }
        _ => false,
    }
}

pub fn score_correlation(
    commit: &CommitSnapshot,
    candidate: &SessionCandidate,
    project: &str,
) -> Option<(Confidence, String)> {
    if !timestamps_overlap(commit.timestamp, candidate.started_at, candidate.ended_at) {
        return None;
    }
    let overlap = file_overlap(&commit.files, &candidate.files);
    if overlap {
        return Some((
            Confidence::High,
            "timestamp overlap and at least one shared changed path".into(),
        ));
    }
    if cwd_matches(candidate.cwd.as_deref(), project) {
        return Some((
            Confidence::Medium,
            "timestamp overlap and matching project worktree".into(),
        ));
    }
    Some((Confidence::Low, "timestamp overlap only".into()))
}

pub fn list_commits(repo: &Path, range: Option<&str>, limit: usize) -> Result<Vec<CommitSnapshot>> {
    ensure!(
        git::is_work_tree(repo),
        "checkpoint correlation requires a Git working tree"
    );
    let limit = limit.clamp(1, 200).to_string();
    let mut args = vec![
        "log".to_string(),
        "-n".to_string(),
        limit,
        "--format=%H%x00%at%x00%B%x1e".to_string(),
    ];
    if let Some(range) = range {
        validate_rev(range)?;
        args.push(range.to_string());
    }
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let raw = git_stdout(repo, &arg_refs)?;
    let text = String::from_utf8(raw).context("git log is not UTF-8")?;
    let branch = git::detect_branch(repo)?;
    let mut commits = Vec::new();
    for record in text.split('\u{1e}').filter(|item| !item.trim().is_empty()) {
        let mut parts = record.splitn(3, '\0');
        let sha = parts.next().unwrap_or_default().trim().to_string();
        let timestamp = parts
            .next()
            .unwrap_or_default()
            .trim()
            .parse::<i64>()
            .unwrap_or(0);
        let message = parts.next().unwrap_or_default().to_string();
        if sha.is_empty() {
            continue;
        }
        commits.push(CommitSnapshot {
            files: commit_files(repo, &sha)?,
            sha,
            timestamp,
            message,
            branch: branch.clone(),
        });
    }
    Ok(commits)
}

pub fn commit_files(repo: &Path, sha: &str) -> Result<Vec<String>> {
    validate::git_object_id(Some(sha), "commit")?;
    let raw = git_stdout(
        repo,
        &[
            "diff-tree",
            "--no-commit-id",
            "--name-only",
            "-r",
            "-m",
            "--root",
            sha,
        ],
    )?;
    let text = String::from_utf8(raw).context("git diff-tree is not UTF-8")?;
    let mut files = BTreeSet::new();
    for line in text.lines() {
        let path = line.trim();
        if !path.is_empty() {
            files.insert(path.to_string());
        }
    }
    Ok(files.into_iter().collect())
}

pub fn import_entire(
    store: &CheckpointStore<'_>,
    repo: &Path,
    actor: &str,
    now: i64,
) -> Result<EntireImportReport> {
    if !git::is_work_tree(repo) {
        return Ok(EntireImportReport::default());
    }
    import_entire_from(store, repo, repo, actor, now)
}

pub fn import_entire_remote(
    store: &CheckpointStore<'_>,
    repo: &Path,
    remote: &str,
    actor: &str,
    now: i64,
) -> Result<EntireImportReport> {
    let fetched = git::fetch_entire_checkpoint_refs(repo, remote)?;
    import_entire_from(store, fetched.path(), repo, actor, now)
}

fn import_entire_from(
    store: &CheckpointStore<'_>,
    checkpoint_repo: &Path,
    project_repo: &Path,
    actor: &str,
    now: i64,
) -> Result<EntireImportReport> {
    let mut refs = Vec::new();
    if rev_exists(checkpoint_repo, "entire/checkpoints/v1") {
        refs.push("entire/checkpoints/v1".to_string());
    }
    if rev_exists(checkpoint_repo, "refs/heads/entire/checkpoints/v1") {
        refs.push("refs/heads/entire/checkpoints/v1".to_string());
    }
    let listed = git_stdout(
        checkpoint_repo,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/entire/checkpoints",
        ],
    )
    .unwrap_or_default();
    for line in String::from_utf8_lossy(&listed).lines() {
        let name = line.trim();
        if !name.is_empty() {
            refs.push(name.to_string());
        }
    }
    refs.sort();
    refs.dedup();
    let mut report = EntireImportReport {
        refs: refs.clone(),
        ..EntireImportReport::default()
    };
    for reference in refs {
        import_entire_ref(store, checkpoint_repo, &reference, actor, now, &mut report)?;
    }
    link_entire_trailers(store, project_repo, now)?;
    Ok(report)
}

pub fn redact_mcp(mut view: CheckpointView) -> CheckpointView {
    view.checkpoint.cwd = None;
    view.checkpoint.project = String::new();
    for slice in &mut view.slices {
        slice.evidence_path = None;
        slice.cwd = None;
    }
    for commit in &mut view.commits {
        if commit
            .repo
            .as_deref()
            .is_some_and(|repo| repo.contains('/') || repo.contains('\\'))
        {
            commit.repo = None;
        }
    }
    for validation in &mut view.validations {
        if validation
            .command
            .as_deref()
            .is_some_and(looks_like_local_path)
        {
            validation.command = Some("redacted_local_path".into());
        }
        if validation
            .evidence_ref
            .as_deref()
            .is_some_and(looks_like_local_path)
        {
            validation.evidence_ref = Some("redacted_local_path".into());
        }
    }
    view
}

pub(crate) fn looks_like_local_path(value: &str) -> bool {
    contains_local_fs_path(value)
}

pub(crate) fn contains_local_fs_path(value: &str) -> bool {
    if value.contains(":\\") {
        return true;
    }
    let bytes = value.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if is_windows_drive_path(bytes, index) {
            return true;
        }
        if is_home_path(bytes, index) && unix_path_boundary(bytes, index) {
            return true;
        }
        if bytes[index] == b'/'
            && unix_path_boundary(bytes, index)
            && unix_absolute_path(bytes, index)
        {
            return true;
        }
        index += 1;
    }
    false
}

fn is_home_path(bytes: &[u8], index: usize) -> bool {
    index + 1 < bytes.len() && bytes[index] == b'~' && bytes[index + 1] == b'/'
}

fn unix_path_boundary(bytes: &[u8], index: usize) -> bool {
    if index == 0 {
        return true;
    }
    let previous = bytes[index - 1];
    if previous == b'/' {
        return false;
    }
    if index >= 2 && bytes[index - 1] == b'/' && bytes[index - 2] == b':' {
        return false;
    }
    !(previous.is_ascii_alphanumeric() || matches!(previous, b'.' | b'_' | b'-' | b':'))
}

fn unix_absolute_path(bytes: &[u8], index: usize) -> bool {
    let rest = &bytes[index + 1..];
    let mut saw_segment = false;
    let mut saw_slash = false;
    for byte in rest {
        if *byte == b'/' {
            if saw_segment {
                saw_slash = true;
            }
            continue;
        }
        if byte.is_ascii_whitespace()
            || matches!(*byte, b'"' | b'\'' | b'`' | b',' | b';' | b')' | b']')
        {
            break;
        }
        saw_segment = true;
        if saw_slash {
            return true;
        }
    }
    saw_segment
}

fn is_windows_drive_path(bytes: &[u8], index: usize) -> bool {
    index + 2 < bytes.len()
        && bytes[index].is_ascii_alphabetic()
        && bytes[index + 1] == b':'
        && matches!(bytes[index + 2], b'\\' | b'/')
        && (index == 0 || !bytes[index - 1].is_ascii_alphanumeric())
}

fn import_entire_ref(
    store: &CheckpointStore<'_>,
    repo: &Path,
    reference: &str,
    actor: &str,
    now: i64,
    report: &mut EntireImportReport,
) -> Result<()> {
    let files = list_tree(repo, reference)?;
    report.skipped_transcripts += files
        .iter()
        .filter(|path| {
            path.ends_with("transcript.jsonl")
                || path.ends_with("full.jsonl")
                || path.ends_with("content_hash.txt")
        })
        .count();
    let roots = checkpoint_roots(&files);
    for root in roots {
        match import_entire_checkpoint(store, repo, reference, &root, &files, actor, now) {
            Ok(Some(id)) => report.imported.push(id),
            Ok(None) => {}
            Err(_) => report.skipped += 1,
        }
    }
    Ok(())
}

fn import_entire_checkpoint(
    store: &CheckpointStore<'_>,
    repo: &Path,
    reference: &str,
    root: &str,
    files: &[String],
    actor: &str,
    now: i64,
) -> Result<Option<String>> {
    let metadata_path = join_root(root, "metadata.json");
    if !files.iter().any(|path| path == &metadata_path) {
        return Ok(None);
    }
    let metadata = read_json(repo, reference, &metadata_path)?;
    let external_id = metadata
        .get("checkpoint_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            if root.is_empty() {
                "entire-root".into()
            } else {
                root.replace('/', "")
            }
        });
    validate_checkpoint_id(&external_id)?;
    validate_checkpoint_id(&format!("entire_{external_id}"))?;
    if store
        .find_by_external("entire_import", &external_id)?
        .is_some()
    {
        return Ok(None);
    }
    let intent = summary_intent(&metadata)
        .or_else(|| first_prompt(repo, reference, root, files).ok().flatten())
        .unwrap_or_else(|| format!("Imported Entire checkpoint {external_id}"));
    let mut slices = Vec::new();
    let session_dirs = session_indexes(root, files);
    if session_dirs.is_empty() {
        slices.push(slice_from_metadata(
            &metadata,
            first_prompt(repo, reference, root, files)?,
            0,
        ));
    } else {
        for index in session_dirs {
            let session_root = join_root(root, &index.to_string());
            let session_meta_path = join_root(&session_root, "metadata.json");
            let session_meta = if files.iter().any(|path| path == &session_meta_path) {
                read_json(repo, reference, &session_meta_path)?
            } else {
                json!({})
            };
            let prompt_path = join_root(&session_root, "prompt.txt");
            let prompt = if files.iter().any(|path| path == &prompt_path) {
                read_text(repo, reference, &prompt_path).ok()
            } else {
                None
            };
            slices.push(slice_from_metadata(&session_meta, prompt, index as i64));
        }
    }
    let mut changes = Vec::new();
    if let Some(paths) = metadata.get("files_touched").and_then(Value::as_array) {
        for path in paths {
            if let Some(path) = path.as_str()
                && validate::project_relative_path(path).is_ok()
            {
                changes.push(CheckpointChange {
                    path: path.to_string(),
                    hunk_digest: None,
                    blob_digest: None,
                    symbol_name: None,
                    stable_id: None,
                    change_kind: None,
                });
            }
        }
    }
    let mut commits = Vec::new();
    if let Some(sha) = metadata.get("commit_sha").and_then(Value::as_str)
        && validate::git_object_id(Some(sha), "commit").is_ok()
    {
        commits.push(CheckpointCommit {
            commit_sha: sha.to_string(),
            repo: None,
            confidence: "explicit".into(),
            confidence_reason: Some("Entire metadata commit_sha".into()),
            trailer_key: Some("Entire-Checkpoint".into()),
            review_status: "proposed".into(),
        });
    }
    let created = parse_time(metadata.get("created_at")).unwrap_or(now);
    let view = store.create(
        CheckpointDraft {
            id: Some(format!("entire_{external_id}")),
            work_item_id: None,
            intent,
            branch: metadata
                .get("branch")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            source: "entire_import".into(),
            external_id: Some(external_id),
            cwd: None,
            slices,
            changes,
            validations: Vec::new(),
            commits,
            pull_requests: Vec::new(),
        },
        actor,
        created,
    )?;
    Ok(Some(view.checkpoint.id))
}

fn link_entire_trailers(store: &CheckpointStore<'_>, repo: &Path, now: i64) -> Result<()> {
    let commits = list_commits(repo, None, 100).unwrap_or_default();
    for commit in commits {
        for (key, value) in scan_trailers(&commit.message) {
            if key != "Entire-Checkpoint" {
                continue;
            }
            if let Some(id) = store.find_by_external("entire_import", &value)? {
                store.link_commit(
                    &id,
                    CheckpointCommit {
                        commit_sha: commit.sha.clone(),
                        repo: None,
                        confidence: "explicit".into(),
                        confidence_reason: Some(
                            "commit message contains Entire-Checkpoint trailer".into(),
                        ),
                        trailer_key: Some(key),
                        review_status: "proposed".into(),
                    },
                    now,
                )?;
            }
        }
    }
    Ok(())
}

fn slice_from_metadata(metadata: &Value, prompt: Option<String>, index: i64) -> CheckpointSlice {
    let session_id = metadata
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or("entire-session")
        .to_string();
    CheckpointSlice {
        session_id,
        agent: metadata
            .get("agent")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        turn_id: metadata
            .get("turn_id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        turn_index: Some(index),
        prompt_text: prompt.map(|text| excerpt(text.trim(), PROMPT_LIMIT)),
        started_at: parse_time(metadata.get("created_at")),
        ended_at: parse_time(metadata.get("created_at")),
        evidence_path: None,
        evidence_position: None,
        evidence_hash: None,
        cwd: None,
    }
}

fn summary_intent(metadata: &Value) -> Option<String> {
    metadata
        .get("summary")
        .and_then(|summary| {
            summary
                .get("intent")
                .and_then(Value::as_str)
                .or_else(|| summary.as_str())
        })
        .or_else(|| metadata.get("intent").and_then(Value::as_str))
        .map(|text| excerpt(text, INTENT_LIMIT))
}

fn first_prompt(
    repo: &Path,
    reference: &str,
    root: &str,
    files: &[String],
) -> Result<Option<String>> {
    let path = join_root(root, "prompt.txt");
    if files.iter().any(|item| item == &path) {
        return Ok(Some(read_text(repo, reference, &path)?));
    }
    let nested = join_root(root, "0/prompt.txt");
    if files.iter().any(|item| item == &nested) {
        return Ok(Some(read_text(repo, reference, &nested)?));
    }
    Ok(None)
}

fn checkpoint_roots(files: &[String]) -> Vec<String> {
    let mut roots = BTreeSet::new();
    let has_root = files.iter().any(|path| path == "metadata.json");
    if has_root {
        roots.insert(String::new());
    }
    for path in files {
        let parts: Vec<&str> = path.split('/').collect();
        if parts.len() == 3 && parts[2] == "metadata.json" && parts[0].len() == 2 {
            roots.insert(format!("{}/{}", parts[0], parts[1]));
        }
        if parts.len() == 2 && parts[1] == "metadata.json" {
            if parts[0].chars().all(|ch| ch.is_ascii_digit()) {
                continue;
            }
            if has_root {
                continue;
            }
            roots.insert(parts[0].to_string());
        }
    }
    roots.into_iter().collect()
}

fn session_indexes(root: &str, files: &[String]) -> Vec<usize> {
    let mut indexes = BTreeSet::new();
    let prefix = if root.is_empty() {
        String::new()
    } else {
        format!("{root}/")
    };
    for path in files {
        let Some(rest) = path.strip_prefix(&prefix) else {
            continue;
        };
        let mut parts = rest.split('/');
        if let (Some(index), Some(name)) = (parts.next(), parts.next())
            && name == "metadata.json"
            && let Ok(index) = index.parse::<usize>()
        {
            indexes.insert(index);
        }
        if rest.ends_with("/prompt.txt")
            && let Some(index) = rest.split('/').next()
            && let Ok(index) = index.parse::<usize>()
        {
            indexes.insert(index);
        }
    }
    indexes.into_iter().collect()
}

fn insert_children(
    db: &Connection,
    project: &str,
    id: &str,
    draft: &CheckpointDraft,
    now: i64,
) -> Result<bool> {
    let mut mutated = false;
    for slice in &draft.slices {
        let exists: i64 = db.query_row(
            "SELECT count(*) FROM work_checkpoint_slice
             WHERE checkpoint_id=? AND session_id=? AND ifnull(turn_index,-1)=ifnull(?, -1)
               AND ifnull(prompt_text,'')=ifnull(?, '')",
            params![id, slice.session_id, slice.turn_index, slice.prompt_text],
            |row| row.get(0),
        )?;
        if exists > 0 {
            continue;
        }
        mutated = true;
        db.execute(
            "INSERT INTO work_checkpoint_slice(
                checkpoint_id,project,session_id,agent,turn_id,turn_index,prompt_text,
                started_at,ended_at,evidence_path,evidence_position,evidence_hash,cwd
             ) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                id,
                project,
                slice.session_id,
                slice.agent,
                slice.turn_id,
                slice.turn_index,
                slice.prompt_text,
                slice.started_at,
                slice.ended_at,
                slice.evidence_path,
                slice.evidence_position,
                slice.evidence_hash,
                slice.cwd,
            ],
        )?;
    }
    for change in &draft.changes {
        let exists: i64 = db.query_row(
            "SELECT count(*) FROM work_checkpoint_change
             WHERE checkpoint_id=? AND path=? AND ifnull(symbol_name,'')=ifnull(?, '')
               AND ifnull(stable_id,'')=ifnull(?, '') AND ifnull(change_kind,'')=ifnull(?, '')",
            params![
                id,
                change.path,
                change.symbol_name,
                change.stable_id,
                change.change_kind
            ],
            |row| row.get(0),
        )?;
        if exists > 0 {
            continue;
        }
        mutated = true;
        db.execute(
            "INSERT INTO work_checkpoint_change(
                checkpoint_id,project,path,hunk_digest,blob_digest,symbol_name,stable_id,change_kind
             ) VALUES(?,?,?,?,?,?,?,?)",
            params![
                id,
                project,
                change.path,
                change.hunk_digest,
                change.blob_digest,
                change.symbol_name,
                change.stable_id,
                change.change_kind,
            ],
        )?;
    }
    for validation in &draft.validations {
        let exists: i64 = db.query_row(
            "SELECT count(*) FROM work_checkpoint_validation
             WHERE checkpoint_id=? AND kind=? AND status=? AND ifnull(command,'')=ifnull(?, '')
               AND ifnull(check_identity,'')=ifnull(?, '')",
            params![
                id,
                validation.kind,
                validation.status,
                validation.command,
                validation.check_identity
            ],
            |row| row.get(0),
        )?;
        if exists > 0 {
            continue;
        }
        mutated = true;
        db.execute(
            "INSERT INTO work_checkpoint_validation(
                checkpoint_id,project,kind,command,check_identity,status,target_paths,recorded_at,evidence_ref
             ) VALUES(?,?,?,?,?,?,?,?,?)",
            params![
                id,
                project,
                validation.kind,
                validation.command,
                validation.check_identity,
                validation.status,
                serde_json::to_string(&validation.target_paths)?,
                validation.recorded_at.unwrap_or(now),
                validation.evidence_ref,
            ],
        )?;
    }
    for commit in &draft.commits {
        mutated |= insert_commit(db, project, id, commit)?;
    }
    for pr in &draft.pull_requests {
        mutated |= insert_pr(db, project, id, pr)?;
    }
    Ok(mutated)
}

fn insert_commit(
    db: &Connection,
    project: &str,
    checkpoint_id: &str,
    commit: &CheckpointCommit,
) -> Result<bool> {
    validate::git_object_id(Some(&commit.commit_sha), "commit")?;
    Confidence::parse(&commit.confidence)?;
    ReviewStatus::parse(&commit.review_status)?;
    let existing: Option<(String, Option<String>, Option<String>, String)> = db
        .query_row(
            "SELECT confidence, confidence_reason, trailer_key, review_status
             FROM work_checkpoint_commit WHERE checkpoint_id=? AND commit_sha=?",
            params![checkpoint_id, commit.commit_sha],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    if let Some((confidence, reason, trailer, status)) = existing {
        if status != "proposed" {
            return Ok(false);
        }
        let next_trailer = commit.trailer_key.clone().or(trailer.clone());
        if confidence == commit.confidence
            && reason == commit.confidence_reason
            && trailer == next_trailer
        {
            return Ok(false);
        }
    }
    let changed = db.execute(
        "INSERT INTO work_checkpoint_commit(
            checkpoint_id,project,commit_sha,repo,confidence,confidence_reason,trailer_key,review_status
         ) VALUES(?,?,?,?,?,?,?,?)
         ON CONFLICT(checkpoint_id, commit_sha) DO UPDATE SET
            confidence=excluded.confidence,
            confidence_reason=excluded.confidence_reason,
            trailer_key=COALESCE(excluded.trailer_key, work_checkpoint_commit.trailer_key)
         WHERE work_checkpoint_commit.review_status='proposed'",
        params![
            checkpoint_id,
            project,
            commit.commit_sha,
            commit.repo,
            commit.confidence,
            commit.confidence_reason,
            commit.trailer_key,
            "proposed",
        ],
    )?;
    Ok(changed > 0)
}

fn insert_pr(
    db: &Connection,
    project: &str,
    checkpoint_id: &str,
    pr: &CheckpointPr,
) -> Result<bool> {
    ensure!(pr.pr_number > 0, "pull request number must be positive");
    validate::text(&pr.provider, "provider", 64, true)?;
    Confidence::parse(&pr.confidence)?;
    let existing = db
        .query_row(
            "SELECT review_status FROM work_checkpoint_pr
             WHERE checkpoint_id=? AND provider=? AND pr_number=?",
            params![checkpoint_id, pr.provider, pr.pr_number],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    if matches!(existing.as_deref(), Some("confirmed" | "rejected")) {
        return Ok(false);
    }
    if existing.is_some()
        && pr.pr_url.is_none()
        && pr.title.is_none()
        && pr.state.is_none()
        && pr.head_branch.is_none()
        && pr.base_branch.is_none()
        && pr.head_sha.is_none()
        && pr.merge_commit_sha.is_none()
    {
        return Ok(false);
    }
    let changed = db.execute(
        "INSERT INTO work_checkpoint_pr(
            checkpoint_id,project,provider,pr_number,pr_url,title,state,head_branch,base_branch,
            head_sha,merge_commit_sha,confidence,review_status
         ) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,'proposed')
         ON CONFLICT(checkpoint_id, provider, pr_number) DO UPDATE SET
            pr_url=COALESCE(excluded.pr_url, work_checkpoint_pr.pr_url),
            title=COALESCE(excluded.title, work_checkpoint_pr.title),
            state=COALESCE(excluded.state, work_checkpoint_pr.state),
            head_branch=COALESCE(excluded.head_branch, work_checkpoint_pr.head_branch),
            base_branch=COALESCE(excluded.base_branch, work_checkpoint_pr.base_branch),
            head_sha=COALESCE(excluded.head_sha, work_checkpoint_pr.head_sha),
            merge_commit_sha=COALESCE(excluded.merge_commit_sha, work_checkpoint_pr.merge_commit_sha)
         WHERE work_checkpoint_pr.review_status='proposed'",
        params![
            checkpoint_id,
            project,
            pr.provider,
            pr.pr_number,
            pr.pr_url,
            pr.title,
            pr.state,
            pr.head_branch,
            pr.base_branch,
            pr.head_sha,
            pr.merge_commit_sha,
            pr.confidence,
        ],
    )?;
    Ok(changed > 0)
}

fn append_audit(
    db: &Connection,
    project: &str,
    checkpoint_id: &str,
    actor: &str,
    action: &str,
    detail: Value,
    now: i64,
) -> Result<()> {
    db.execute(
        "INSERT INTO work_checkpoint_audit(checkpoint_id,project,at,actor,action,detail)
         VALUES(?,?,?,?,?,?)",
        params![
            checkpoint_id,
            project,
            now,
            actor,
            action,
            serde_json::to_string(&detail)?
        ],
    )?;
    Ok(())
}

fn normalize_draft(draft: &mut CheckpointDraft) -> Result<()> {
    if draft.source.trim().is_empty() {
        draft.source = "native".into();
    }
    ensure!(
        matches!(
            draft.source.as_str(),
            "native" | "correlate" | "entire_import"
        ),
        "source must be native, correlate or entire_import"
    );
    draft.intent = excerpt(draft.intent.trim(), INTENT_LIMIT);
    validate::text(&draft.intent, "intent", INTENT_LIMIT, true)?;
    if let Some(id) = &draft.id {
        validate_checkpoint_id(id)?;
    }
    validate::optional_text(draft.work_item_id.as_deref(), "work item", 128)?;
    validate::optional_text(draft.branch.as_deref(), "branch", 256)?;
    validate::optional_text(draft.external_id.as_deref(), "external id", 128)?;
    for slice in &mut draft.slices {
        validate::text(&slice.session_id, "session", 256, true)?;
        if let Some(prompt) = &slice.prompt_text {
            slice.prompt_text = Some(excerpt(prompt, PROMPT_LIMIT));
            validate::text(
                slice.prompt_text.as_deref().unwrap_or(""),
                "prompt",
                PROMPT_LIMIT,
                false,
            )?;
        }
    }
    for change in &draft.changes {
        validate::project_relative_path(&change.path)?;
        if let Some(kind) = &change.change_kind {
            ensure!(
                matches!(
                    kind.as_str(),
                    "added"
                        | "removed"
                        | "renamed"
                        | "moved"
                        | "signature_changed"
                        | "body_changed"
                ),
                "unsupported change kind"
            );
        }
    }
    for validation in &draft.validations {
        ensure!(
            matches!(
                validation.kind.as_str(),
                "test" | "build" | "lint" | "verify" | "review"
            ),
            "validation kind must be test, build, lint, verify or review"
        );
        ensure!(
            matches!(
                validation.status.as_str(),
                "passed" | "failed" | "unknown" | "observed"
            ),
            "validation status must be passed, failed, unknown or observed"
        );
        for path in &validation.target_paths {
            validate::project_relative_path(path)?;
        }
    }
    for commit in &mut draft.commits {
        if commit.review_status.is_empty() {
            commit.review_status = "proposed".into();
        }
        if commit.confidence.is_empty() {
            commit.confidence = "explicit".into();
        }
        validate::git_object_id(Some(&commit.commit_sha), "commit")?;
    }
    for pr in &mut draft.pull_requests {
        if pr.provider.trim().is_empty() {
            pr.provider = "github".into();
        }
        if pr.confidence.is_empty() {
            pr.confidence = "explicit".into();
        }
        if pr.review_status.is_empty() {
            pr.review_status = "proposed".into();
        }
    }
    Ok(())
}

fn checkpoint_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkCheckpoint> {
    Ok(WorkCheckpoint {
        id: row.get(0)?,
        project: row.get(1)?,
        work_item_id: row.get(2)?,
        intent: row.get(3)?,
        branch: row.get(4)?,
        review_status: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
        source: row.get(8)?,
        external_id: row.get(9)?,
        cwd: row.get(10)?,
    })
}

fn validate_checkpoint_id(id: &str) -> Result<()> {
    validate::text(id, "checkpoint id", 128, true)?;
    ensure!(
        id.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')),
        "checkpoint id contains invalid characters"
    );
    Ok(())
}

fn is_real_session_id(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("native")
}

fn trailer_value(line: &str, key: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let prefix = format!("{}:", key.to_ascii_lowercase());
    let rest = lower.strip_prefix(&prefix)?;
    let start = line.len() - rest.len();
    let value = line[start..].trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

fn file_overlap(left: &[String], right: &[String]) -> bool {
    let right: BTreeSet<&str> = right.iter().map(String::as_str).collect();
    left.iter().any(|path| right.contains(path.as_str()))
}

fn cwd_matches(cwd: Option<&str>, project: &str) -> bool {
    cwd.is_some_and(|cwd| cwd == project)
}

fn excerpt(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

pub fn parse_event_time(value: &str) -> Option<i64> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(raw) = trimmed.parse::<i64>() {
        return Some(normalize_epoch(raw));
    }
    parse_rfc3339(trimmed)
}

fn parse_time(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    if let Some(secs) = value.as_i64() {
        return Some(normalize_epoch(secs));
    }
    parse_event_time(value.as_str()?)
}

fn normalize_epoch(raw: i64) -> i64 {
    if raw >= 1_000_000_000_000 {
        raw / 1000
    } else {
        raw
    }
}

fn parse_rfc3339(value: &str) -> Option<i64> {
    let bytes = value.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    let year: i32 = value.get(0..4)?.parse().ok()?;
    let month: u32 = value.get(5..7)?.parse().ok()?;
    let day: u32 = value.get(8..10)?.parse().ok()?;
    if !matches!(bytes.get(4), Some(b'-'))
        || !matches!(bytes.get(7), Some(b'-'))
        || !matches!(bytes.get(10), Some(b'T' | b't' | b' '))
        || !matches!(bytes.get(13), Some(b':'))
        || !matches!(bytes.get(16), Some(b':'))
    {
        return None;
    }
    let hour: u32 = value.get(11..13)?.parse().ok()?;
    let minute: u32 = value.get(14..16)?.parse().ok()?;
    let second: u32 = value.get(17..19)?.parse().ok()?;
    if month == 0 || month > 12 || day == 0 || day > 31 || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let mut rest = &value[19..];
    if rest.starts_with('.') {
        let digits = rest[1..]
            .chars()
            .take_while(|ch| ch.is_ascii_digit())
            .count();
        if digits == 0 {
            return None;
        }
        rest = &rest[1 + digits..];
    }
    let offset = if rest.eq_ignore_ascii_case("Z") {
        0
    } else if rest.len() == 6
        && matches!(rest.as_bytes()[0], b'+' | b'-')
        && rest.as_bytes()[3] == b':'
    {
        let sign = if rest.starts_with('-') { -1 } else { 1 };
        let oh: i64 = rest.get(1..3)?.parse().ok()?;
        let om: i64 = rest.get(4..6)?.parse().ok()?;
        if oh > 23 || om > 59 {
            return None;
        }
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };
    let days = days_from_civil(year, month, day)?;
    Some(
        days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)
            - offset,
    )
}

fn days_from_civil(year: i32, month: u32, day: u32) -> Option<i64> {
    let mut y = i64::from(year);
    let m = i64::from(month);
    let d = i64::from(day);
    y -= i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

fn like_escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn rev_exists(repo: &Path, rev: &str) -> bool {
    git_stdout(repo, &["rev-parse", "--verify", "--quiet", rev]).is_ok()
}

fn list_tree(repo: &Path, rev: &str) -> Result<Vec<String>> {
    validate_rev(rev)?;
    let raw = git_stdout(repo, &["ls-tree", "-r", "--name-only", rev])?;
    Ok(String::from_utf8(raw)
        .context("git ls-tree is not UTF-8")?
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(ToOwned::to_owned)
        .collect())
}

fn read_text(repo: &Path, rev: &str, path: &str) -> Result<String> {
    validate_rev(rev)?;
    validate_tree_path(path)?;
    let spec = format!("{rev}:{path}");
    let raw = git_stdout(repo, &["show", &spec])?;
    String::from_utf8(raw).context("checkpoint blob is not UTF-8")
}

fn read_json(repo: &Path, rev: &str, path: &str) -> Result<Value> {
    Ok(serde_json::from_str(&read_text(repo, rev, path)?)?)
}

fn validate_rev(rev: &str) -> Result<()> {
    ensure!(
        !rev.is_empty()
            && !rev.starts_with('-')
            && !rev.contains('\0')
            && !rev.contains('\n')
            && rev.len() <= 256,
        "invalid git revision"
    );
    Ok(())
}

fn validate_tree_path(path: &str) -> Result<()> {
    ensure!(
        !path.is_empty()
            && !path.starts_with('-')
            && !path.contains('\0')
            && !path.contains("..")
            && !path.starts_with('/'),
        "invalid checkpoint path"
    );
    Ok(())
}

fn join_root(root: &str, path: &str) -> String {
    if root.is_empty() {
        path.to_string()
    } else {
        format!("{root}/{path}")
    }
}

pub fn extract_paths(text: &str) -> Vec<String> {
    let mut paths = BTreeSet::new();
    for token in text.split(|c: char| {
        c.is_whitespace() || matches!(c, ',' | ';' | '"' | '\'' | '(' | ')' | '[' | ']')
    }) {
        let token = token.trim_matches(|c: char| matches!(c, '.' | ':' | '`'));
        if token.contains('/')
            && !token.starts_with('/')
            && !token.contains("..")
            && token.len() < 240
            && token.chars().any(|c| c.is_ascii_alphabetic())
        {
            paths.insert(token.to_string());
        }
    }
    paths.into_iter().collect()
}

pub fn correlate_commits(
    store: &CheckpointStore<'_>,
    repo: &Path,
    extra_sessions: &[SessionCandidate],
    range: Option<&str>,
    limit: usize,
    actor: &str,
    now: i64,
) -> Result<CorrelateReport> {
    let commits = list_commits(repo, range, limit)?;
    let mut candidates = store.candidates()?;
    candidates.extend(extra_sessions.iter().cloned());
    let mut report = CorrelateReport {
        scanned_commits: commits.len(),
        created_checkpoints: 0,
        links: Vec::new(),
    };
    let project = store.project;
    let mut session_ids: BTreeMap<String, String> = BTreeMap::new();
    for commit in &commits {
        let trailers = scan_trailers(&commit.message);
        let mut linked = BTreeSet::new();
        for (key, value) in &trailers {
            if let Some(checkpoint_id) =
                resolve_trailer(store, key, value, &candidates, &mut session_ids, actor, now)?
            {
                let hit = CorrelationHit {
                    checkpoint_id: checkpoint_id.clone(),
                    commit_sha: commit.sha.clone(),
                    confidence: "explicit".into(),
                    confidence_reason: format!("commit message contains {key} trailer"),
                    trailer_key: Some(key.clone()),
                    review_status: "proposed".into(),
                };
                store.link_commit(
                    &checkpoint_id,
                    CheckpointCommit {
                        commit_sha: commit.sha.clone(),
                        repo: None,
                        confidence: hit.confidence.clone(),
                        confidence_reason: Some(hit.confidence_reason.clone()),
                        trailer_key: hit.trailer_key.clone(),
                        review_status: "proposed".into(),
                    },
                    now,
                )?;
                linked.insert(checkpoint_id);
                report.links.push(hit);
            }
        }
        let mut best: BTreeMap<String, (Confidence, String, SessionCandidate)> = BTreeMap::new();
        for candidate in &candidates {
            if candidate
                .checkpoint_id
                .as_ref()
                .is_some_and(|id| linked.contains(id))
            {
                continue;
            }
            let Some((confidence, reason)) = score_correlation(commit, candidate, project) else {
                continue;
            };
            let key = candidate
                .checkpoint_id
                .clone()
                .unwrap_or_else(|| format!("session:{}", candidate.session_id));
            match best.get(&key) {
                Some((existing, _, _)) if *existing >= confidence => {}
                _ => {
                    best.insert(key, (confidence, reason, candidate.clone()));
                }
            }
        }
        for (_, (confidence, reason, candidate)) in best {
            let checkpoint_id = if let Some(id) = candidate.checkpoint_id.clone() {
                id
            } else {
                let (id, created) =
                    ensure_session_checkpoint(store, &candidate, &mut session_ids, actor, now)?;
                if created {
                    report.created_checkpoints += 1;
                }
                id
            };
            store.link_commit(
                &checkpoint_id,
                CheckpointCommit {
                    commit_sha: commit.sha.clone(),
                    repo: None,
                    confidence: confidence.as_str().into(),
                    confidence_reason: Some(reason.clone()),
                    trailer_key: None,
                    review_status: "proposed".into(),
                },
                now,
            )?;
            report.links.push(CorrelationHit {
                checkpoint_id,
                commit_sha: commit.sha.clone(),
                confidence: confidence.as_str().into(),
                confidence_reason: reason,
                trailer_key: None,
                review_status: "proposed".into(),
            });
        }
    }
    Ok(report)
}

fn session_external_id(candidate: &SessionCandidate) -> String {
    format!(
        "session:{}:{}",
        candidate.agent.as_deref().unwrap_or("unknown"),
        candidate.session_id
    )
}

fn ensure_session_checkpoint(
    store: &CheckpointStore<'_>,
    candidate: &SessionCandidate,
    session_ids: &mut BTreeMap<String, String>,
    actor: &str,
    now: i64,
) -> Result<(String, bool)> {
    if let Some(id) = candidate.checkpoint_id.clone() {
        return Ok((id, false));
    }
    let key = session_external_id(candidate);
    if let Some(id) = session_ids.get(&key) {
        return Ok((id.clone(), false));
    }
    if let Some(id) = store.find_by_external("correlate", &key)? {
        session_ids.insert(key, id.clone());
        return Ok((id, false));
    }
    let view = store.create(
        CheckpointDraft {
            intent: if candidate.intent.trim().is_empty() {
                format!("Correlated session {}", candidate.session_id)
            } else {
                candidate.intent.clone()
            },
            source: "correlate".into(),
            external_id: Some(key.clone()),
            cwd: candidate.cwd.clone(),
            slices: vec![CheckpointSlice {
                session_id: candidate.session_id.clone(),
                agent: candidate.agent.clone(),
                turn_id: None,
                turn_index: Some(0),
                prompt_text: Some(excerpt(&candidate.intent, PROMPT_LIMIT)),
                started_at: candidate.started_at,
                ended_at: candidate.ended_at,
                evidence_path: None,
                evidence_position: None,
                evidence_hash: None,
                cwd: candidate.cwd.clone(),
            }],
            changes: candidate
                .files
                .iter()
                .filter(|path| validate::project_relative_path(path).is_ok())
                .map(|path| CheckpointChange {
                    path: path.clone(),
                    hunk_digest: None,
                    blob_digest: None,
                    symbol_name: None,
                    stable_id: None,
                    change_kind: None,
                })
                .collect(),
            ..CheckpointDraft::default()
        },
        actor,
        now,
    )?;
    session_ids.insert(key, view.checkpoint.id.clone());
    Ok((view.checkpoint.id, true))
}

fn resolve_trailer(
    store: &CheckpointStore<'_>,
    key: &str,
    value: &str,
    candidates: &[SessionCandidate],
    session_ids: &mut BTreeMap<String, String>,
    actor: &str,
    now: i64,
) -> Result<Option<String>> {
    match key {
        "Memora-Checkpoint" => Ok(store.load_checkpoint(value)?.map(|item| item.id)),
        "Entire-Checkpoint" => {
            if let Some(id) = store.find_by_external("entire_import", value)? {
                return Ok(Some(id));
            }
            Ok(store
                .load_checkpoint(value)?
                .map(|item| item.id)
                .or_else(|| {
                    store
                        .load_checkpoint(&format!("entire_{value}"))
                        .ok()
                        .flatten()
                        .map(|item| item.id)
                }))
        }
        "Harness-Session" => {
            if !is_real_session_id(value) {
                return Ok(None);
            }
            if let Some(candidate) = candidates
                .iter()
                .find(|candidate| candidate.session_id == value)
            {
                let (id, _) = ensure_session_checkpoint(store, candidate, session_ids, actor, now)?;
                return Ok(Some(id));
            }
            let views = store.for_session(value)?;
            Ok(views.into_iter().next().map(|view| view.checkpoint.id))
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use memora_storage::open_in_memory;

    #[test]
    fn trailers_are_found_anywhere_in_a_squash_message() {
        let message = "Ship retry helper\n\n* earlier work\n\nMemora-Checkpoint: wc_abc\nHarness-Session: sess-1\nEntire-Checkpoint: 01ABC\n";
        let found = scan_trailers(message);
        assert!(
            found
                .iter()
                .any(|(k, v)| k == "Memora-Checkpoint" && v == "wc_abc")
        );
        assert!(
            found
                .iter()
                .any(|(k, v)| k == "Harness-Session" && v == "sess-1")
        );
        assert!(
            found
                .iter()
                .any(|(k, v)| k == "Entire-Checkpoint" && v == "01ABC")
        );
    }

    #[test]
    fn create_round_trip_and_review_gate() -> Result<()> {
        let db = open_in_memory()?;
        let store = CheckpointStore::new(&db, "/tmp/project")?;
        let view = store.create(
            CheckpointDraft {
                intent: "Add retry helper".into(),
                slices: vec![CheckpointSlice {
                    session_id: "sess-1".into(),
                    agent: Some("codex".into()),
                    turn_id: None,
                    turn_index: Some(0),
                    prompt_text: Some("Add retry helper".into()),
                    started_at: Some(10),
                    ended_at: Some(20),
                    evidence_path: None,
                    evidence_position: None,
                    evidence_hash: None,
                    cwd: Some("/tmp/project".into()),
                }],
                changes: vec![CheckpointChange {
                    path: "src/retry.rs".into(),
                    hunk_digest: None,
                    blob_digest: None,
                    symbol_name: Some("retry_payment".into()),
                    stable_id: Some("compound-v1:retry".into()),
                    change_kind: Some("added".into()),
                }],
                validations: vec![CheckpointValidation {
                    kind: "test".into(),
                    command: Some("cargo test".into()),
                    check_identity: None,
                    status: "passed".into(),
                    target_paths: vec!["src/retry.rs".into()],
                    recorded_at: Some(21),
                    evidence_ref: None,
                }],
                commits: vec![CheckpointCommit {
                    commit_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
                    repo: None,
                    confidence: "explicit".into(),
                    confidence_reason: Some("caller supplied".into()),
                    trailer_key: Some("Memora-Checkpoint".into()),
                    review_status: "proposed".into(),
                }],
                pull_requests: vec![CheckpointPr {
                    provider: "github".into(),
                    pr_number: 12,
                    pr_url: Some("https://example.test/pr/12".into()),
                    title: Some("Retry helper".into()),
                    state: Some("open".into()),
                    head_branch: Some("retry".into()),
                    base_branch: Some("main".into()),
                    head_sha: None,
                    merge_commit_sha: None,
                    confidence: "explicit".into(),
                    review_status: "proposed".into(),
                }],
                source: "native".into(),
                ..CheckpointDraft::default()
            },
            "local",
            30,
        )?;
        assert_eq!(view.checkpoint.review_status, "proposed");
        assert_eq!(
            store
                .for_commit("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")?
                .len(),
            1
        );
        assert_eq!(store.for_pr(12)?.len(), 1);
        assert_eq!(store.for_symbol("retry_payment")?.len(), 1);
        let evidence = store.validation_evidence(&view.checkpoint.id)?;
        assert_eq!(evidence.len(), 1);
        assert_eq!(evidence[0].status, "passed");
        assert_eq!(evidence[0].input_binding, ValidationInputBinding::Unbound);
        assert!(evidence[0].input_digest.is_none());
        let confirmed = store.review(&view.checkpoint.id, true, "local", 40)?;
        assert_eq!(confirmed.checkpoint.review_status, "confirmed");
        assert_eq!(confirmed.commits[0].review_status, "confirmed");
        assert!(
            store
                .review(&view.checkpoint.id, false, "local", 50)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn parse_event_time_normalizes_millis_and_offsets() {
        assert_eq!(parse_event_time("1797676080123"), Some(1_797_676_080));
        assert_eq!(
            parse_event_time("2026-12-19T19:26:00+08:00"),
            parse_event_time("2026-12-19T11:26:00Z")
        );
        assert_eq!(
            parse_event_time("2026-12-19T06:26:00-05:00"),
            parse_event_time("2026-12-19T11:26:00Z")
        );
        assert_eq!(
            parse_event_time("2026-12-19T11:26:00.123Z"),
            parse_event_time("2026-12-19T11:26:00Z")
        );
    }

    #[test]
    fn show_resolves_external_id_to_canonical_children() -> Result<()> {
        let db = open_in_memory()?;
        let store = CheckpointStore::new(&db, "/tmp/project")?;
        let view = store.create(
            CheckpointDraft {
                intent: "Imported".into(),
                source: "entire_import".into(),
                external_id: Some("01ABC".into()),
                slices: vec![CheckpointSlice {
                    session_id: "sess".into(),
                    agent: None,
                    turn_id: None,
                    turn_index: Some(0),
                    prompt_text: Some("hello".into()),
                    started_at: Some(1),
                    ended_at: Some(2),
                    evidence_path: None,
                    evidence_position: None,
                    evidence_hash: None,
                    cwd: None,
                }],
                ..CheckpointDraft::default()
            },
            "local",
            3,
        )?;
        let shown = store.show("01ABC")?;
        assert_eq!(shown.checkpoint.id, view.checkpoint.id);
        assert_eq!(shown.slices.len(), 1);
        Ok(())
    }

    #[test]
    fn record_does_not_duplicate_children_and_reopens_confirmed() -> Result<()> {
        let db = open_in_memory()?;
        let store = CheckpointStore::new(&db, "/tmp/project")?;
        let draft = CheckpointDraft {
            id: Some("wc_repeat".into()),
            intent: "Repeat record".into(),
            source: "native".into(),
            slices: vec![CheckpointSlice {
                session_id: "sess".into(),
                agent: None,
                turn_id: None,
                turn_index: Some(0),
                prompt_text: Some("Repeat record".into()),
                started_at: Some(1),
                ended_at: Some(2),
                evidence_path: None,
                evidence_position: None,
                evidence_hash: None,
                cwd: None,
            }],
            changes: vec![CheckpointChange {
                path: "src/retry.rs".into(),
                hunk_digest: None,
                blob_digest: None,
                symbol_name: Some("retry_payment".into()),
                stable_id: None,
                change_kind: Some("added".into()),
            }],
            ..CheckpointDraft::default()
        };
        store.create(draft.clone(), "local", 3)?;
        store.record("wc_repeat", draft, "local", 4)?;
        let shown = store.show("wc_repeat")?;
        assert_eq!(shown.slices.len(), 1);
        assert_eq!(shown.changes.len(), 1);
        store.review("wc_repeat", true, "local", 5)?;
        store.record(
            "wc_repeat",
            CheckpointDraft {
                id: Some("wc_repeat".into()),
                intent: "Repeat record".into(),
                source: "native".into(),
                slices: vec![CheckpointSlice {
                    session_id: "sess".into(),
                    agent: None,
                    turn_id: None,
                    turn_index: Some(0),
                    prompt_text: Some("Repeat record".into()),
                    started_at: Some(1),
                    ended_at: Some(2),
                    evidence_path: None,
                    evidence_position: None,
                    evidence_hash: None,
                    cwd: None,
                }],
                changes: vec![CheckpointChange {
                    path: "src/retry.rs".into(),
                    hunk_digest: None,
                    blob_digest: None,
                    symbol_name: Some("retry_payment".into()),
                    stable_id: None,
                    change_kind: Some("added".into()),
                }],
                ..CheckpointDraft::default()
            },
            "local",
            6,
        )?;
        let unchanged = store.show("wc_repeat")?;
        assert_eq!(unchanged.checkpoint.review_status, "confirmed");
        assert!(
            !unchanged
                .audit
                .iter()
                .any(|event| event.action == "reopened")
        );
        store.record(
            "wc_repeat",
            CheckpointDraft {
                intent: "Repeat record".into(),
                source: "native".into(),
                commits: vec![CheckpointCommit {
                    commit_sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
                    repo: None,
                    confidence: "explicit".into(),
                    confidence_reason: None,
                    trailer_key: None,
                    review_status: "proposed".into(),
                }],
                ..CheckpointDraft::default()
            },
            "local",
            6,
        )?;
        let reopened = store.show("wc_repeat")?;
        assert_eq!(reopened.checkpoint.review_status, "proposed");
        assert!(
            reopened
                .audit
                .iter()
                .any(|event| event.action == "reopened")
        );
        let confirmed = store.review("wc_repeat", true, "local", 7)?;
        assert_eq!(confirmed.checkpoint.review_status, "confirmed");
        assert_eq!(confirmed.commits[0].review_status, "confirmed");
        Ok(())
    }

    #[test]
    fn for_symbol_escapes_like_wildcards() -> Result<()> {
        let db = open_in_memory()?;
        let store = CheckpointStore::new(&db, "/tmp/project")?;
        store.create(
            CheckpointDraft {
                intent: "underscore".into(),
                source: "native".into(),
                changes: vec![CheckpointChange {
                    path: "src/a.rs".into(),
                    hunk_digest: None,
                    blob_digest: None,
                    symbol_name: Some("retry_payment".into()),
                    stable_id: None,
                    change_kind: Some("added".into()),
                }],
                ..CheckpointDraft::default()
            },
            "local",
            1,
        )?;
        store.create(
            CheckpointDraft {
                intent: "wildcard trap".into(),
                source: "native".into(),
                changes: vec![CheckpointChange {
                    path: "src/b.rs".into(),
                    hunk_digest: None,
                    blob_digest: None,
                    symbol_name: Some("retryXpayment".into()),
                    stable_id: None,
                    change_kind: Some("added".into()),
                }],
                ..CheckpointDraft::default()
            },
            "local",
            2,
        )?;
        let hits = store.for_symbol("retry_payment")?;
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].changes[0].symbol_name.as_deref(),
            Some("retry_payment")
        );
        Ok(())
    }

    #[test]
    fn rejected_checkpoints_do_not_receive_new_links() -> Result<()> {
        let db = open_in_memory()?;
        let store = CheckpointStore::new(&db, "/tmp/project")?;
        let view = store.create(
            CheckpointDraft {
                intent: "Reject me".into(),
                source: "native".into(),
                ..CheckpointDraft::default()
            },
            "local",
            1,
        )?;
        store.review(&view.checkpoint.id, false, "local", 2)?;
        store.link_commit(
            &view.checkpoint.id,
            CheckpointCommit {
                commit_sha: "cccccccccccccccccccccccccccccccccccccccc".into(),
                repo: None,
                confidence: "low".into(),
                confidence_reason: Some("test".into()),
                trailer_key: None,
                review_status: "proposed".into(),
            },
            3,
        )?;
        assert!(store.show(&view.checkpoint.id)?.commits.is_empty());
        Ok(())
    }

    #[test]
    fn confirmed_checkpoint_stays_confirmed_when_link_commit_is_idempotent() -> Result<()> {
        let db = open_in_memory()?;
        let store = CheckpointStore::new(&db, "/tmp/project")?;
        let view = store.create(
            CheckpointDraft {
                intent: "Keep confirmed".into(),
                source: "native".into(),
                commits: vec![CheckpointCommit {
                    commit_sha: "dddddddddddddddddddddddddddddddddddddddd".into(),
                    repo: None,
                    confidence: "explicit".into(),
                    confidence_reason: Some("caller supplied".into()),
                    trailer_key: Some("Memora-Checkpoint".into()),
                    review_status: "proposed".into(),
                }],
                ..CheckpointDraft::default()
            },
            "local",
            1,
        )?;
        store.review(&view.checkpoint.id, true, "local", 2)?;
        store.link_commit(
            &view.checkpoint.id,
            CheckpointCommit {
                commit_sha: "dddddddddddddddddddddddddddddddddddddddd".into(),
                repo: None,
                confidence: "explicit".into(),
                confidence_reason: Some("caller supplied".into()),
                trailer_key: Some("Memora-Checkpoint".into()),
                review_status: "proposed".into(),
            },
            3,
        )?;
        let unchanged = store.show(&view.checkpoint.id)?;
        assert_eq!(unchanged.checkpoint.review_status, "confirmed");
        assert_eq!(unchanged.commits[0].review_status, "confirmed");
        assert!(
            !unchanged
                .audit
                .iter()
                .any(|event| event.action == "reopened")
        );
        store.link_commit(
            &view.checkpoint.id,
            CheckpointCommit {
                commit_sha: "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee".into(),
                repo: None,
                confidence: "high".into(),
                confidence_reason: Some("new overlap".into()),
                trailer_key: None,
                review_status: "proposed".into(),
            },
            4,
        )?;
        let reopened = store.show(&view.checkpoint.id)?;
        assert_eq!(reopened.checkpoint.review_status, "proposed");
        assert!(
            reopened
                .audit
                .iter()
                .any(|event| event.action == "reopened")
        );
        Ok(())
    }

    #[test]
    fn redact_mcp_strips_local_validation_paths() {
        let view = CheckpointView {
            checkpoint: WorkCheckpoint {
                id: "wc".into(),
                project: "/tmp/project".into(),
                work_item_id: None,
                intent: "x".into(),
                branch: None,
                review_status: "proposed".into(),
                created_at: 1,
                updated_at: 1,
                source: "native".into(),
                external_id: None,
                cwd: Some("/tmp/project".into()),
            },
            slices: vec![],
            changes: vec![],
            validations: vec![CheckpointValidation {
                kind: "test".into(),
                command: Some("/tmp/project/scripts/run.sh".into()),
                check_identity: None,
                status: "passed".into(),
                target_paths: vec![],
                recorded_at: Some(1),
                evidence_ref: Some("/home/dev/project/out.txt".into()),
            }],
            commits: vec![],
            pull_requests: vec![],
            audit: vec![],
        };
        let redacted = redact_mcp(view);
        assert_eq!(
            redacted.validations[0].command.as_deref(),
            Some("redacted_local_path")
        );
        assert_eq!(
            redacted.validations[0].evidence_ref.as_deref(),
            Some("redacted_local_path")
        );
    }

    #[test]
    fn candidates_include_checkpoints_beyond_list_limit() -> Result<()> {
        let db = open_in_memory()?;
        let store = CheckpointStore::new(&db, "/tmp/project")?;
        for index in 0..101 {
            store.create(
                CheckpointDraft {
                    intent: format!("episode {index}"),
                    source: "native".into(),
                    ..CheckpointDraft::default()
                },
                "local",
                index,
            )?;
        }
        assert_eq!(store.list(100)?.len(), 100);
        assert_eq!(store.candidates()?.len(), 101);
        Ok(())
    }

    #[test]
    fn old_memory_checkpoint_table_is_untouched() -> Result<()> {
        let db = open_in_memory()?;
        apply_sql(
            &db,
            "CREATE TABLE checkpoint(project TEXT, agent TEXT, path TEXT, digest TEXT, offset INTEGER, workspace TEXT, PRIMARY KEY(project,agent,path));",
        )?;
        CheckpointStore::ensure_schema(&db)?;
        db.execute(
            "INSERT INTO checkpoint VALUES('/tmp/p','codex','a.jsonl','d',1,NULL)",
            [],
        )?;
        let count: i64 = db.query_row("SELECT count(*) FROM checkpoint", [], |row| row.get(0))?;
        assert_eq!(count, 1);
        Ok(())
    }

    #[test]
    fn local_path_detection_covers_single_segment_and_home_paths() {
        assert!(contains_local_fs_path("cat /secret.env"));
        assert!(contains_local_fs_path("rm /tmpfile"));
        assert!(contains_local_fs_path("/etc"));
        assert!(contains_local_fs_path("python ~/check.py"));
        assert!(contains_local_fs_path("cat ~/.env"));
        assert!(contains_local_fs_path("FOO=~/bar"));
        assert!(!contains_local_fs_path(
            "https://github.com/phodal/memora/pull/63"
        ));
        assert!(!contains_local_fs_path("src/main.rs"));
        assert!(!contains_local_fs_path("ordinary text"));
        assert!(!contains_local_fs_path("and/or"));
    }
}
