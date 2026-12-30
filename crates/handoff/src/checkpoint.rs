//! Native work checkpoints: intent, session slices, changes, validations, commits and PRs.
//!
//! These tables are independent of the memory scan-offset `checkpoint` table.
//! Full transcripts are never stored.

use crate::git::{self, git_stdout};
use crate::validate;
use anyhow::{Context as _, Result, ensure};
use memora_storage::{Connection, apply_sql};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const PROMPT_LIMIT: usize = 2_000;
const INTENT_LIMIT: usize = 2_000;

mod domain;
pub use domain::*;
mod correlation;
mod import;
mod persistence;
mod redaction;
mod utility;

pub use correlation::{
    commit_files, correlate_commits, extract_paths, list_commits, scan_trailers, score_correlation,
    timestamps_overlap, trailer_line,
};
pub use import::{import_entire, import_entire_remote};
use persistence::{append_audit, insert_children, insert_commit, normalize_draft};
pub(crate) use redaction::contains_local_fs_path;
pub use redaction::redact_mcp;
pub use utility::parse_event_time;
use utility::{
    checkpoint_row, cwd_matches, excerpt, file_overlap, is_real_session_id, join_root, like_escape,
    list_tree, parse_time, read_json, read_text, rev_exists, trailer_value, validate_checkpoint_id,
    validate_rev,
};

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
