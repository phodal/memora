//! Internal checkpoint persistence operations.

use super::*;

pub(super) fn insert_children(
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

pub(super) fn insert_commit(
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

pub(super) fn insert_pr(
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

pub(super) fn append_audit(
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

pub(super) fn normalize_draft(draft: &mut CheckpointDraft) -> Result<()> {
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
