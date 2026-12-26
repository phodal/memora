//! Runtime orchestration for native work checkpoints.
//!
//! Persistence lives in `memora-handoff`. Semantic diffs are attached here when
//! the `code` feature is enabled. Heuristic commit links stay `proposed`.

use crate::MemoraService;
use anyhow::{Result, ensure};
use memora_handoff::{
    CheckpointChange, CheckpointCommit, CheckpointDraft, CheckpointPr, CheckpointSlice,
    CheckpointStore, CheckpointValidation, CheckpointView, CorrelateReport, EntireImportReport,
    HookInstallRequest, HookStatus, IntentCorrelationPacket, SessionCandidate, WorkCheckpoint,
    absolutize_path, commit_files, commit_message_has_user_content, correlate_commits,
    extract_paths, has_harness_session_trailer, hook_status, import_entire, import_entire_remote,
    insert_harness_session_trailer, install_hooks_with_publication, packet_from_views,
    parse_event_time, redact_mcp, render_markdown, skip_commit_msg, skip_commit_source,
    trailer_line, uninstall_hooks,
};
use rusqlite::params;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const SESSION_RECENCY_SECS: i64 = 86_400;

#[derive(Clone, Debug, Default)]
pub struct CheckpointExport {
    pub id: Option<String>,
    pub commit: Option<String>,
    pub pr: Option<String>,
    pub branch: Option<String>,
    pub limit: usize,
    pub include_proposed: bool,
    pub format: String,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct CheckpointExportOutput {
    pub format: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packet: Option<IntentCorrelationPacket>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub markdown: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct CheckpointCreate {
    pub id: Option<String>,
    pub intent: String,
    pub work_item_id: Option<String>,
    pub branch: Option<String>,
    pub sessions: Vec<String>,
    pub files: Vec<String>,
    pub commits: Vec<String>,
    pub pull_requests: Vec<i64>,
    pub validations: Vec<String>,
    pub prompt: Option<String>,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
}

impl MemoraService {
    fn checkpoint_store(&self) -> Result<CheckpointStore<'_>> {
        CheckpointStore::new(self.store.connection(), self.store.project())
    }

    fn project_path(&self) -> PathBuf {
        PathBuf::from(self.store.project())
    }

    pub fn checkpoint_create(
        &self,
        request: CheckpointCreate,
        actor: &str,
        now: i64,
    ) -> Result<CheckpointView> {
        let mut draft = self.draft_from_request(request, now)?;
        self.enrich_changes(&mut draft)?;
        let view = match draft.id.clone() {
            Some(id) if self.checkpoint_store()?.show(&id).is_ok() => {
                self.checkpoint_store()?.record(&id, draft, actor, now)?
            }
            _ => self.checkpoint_store()?.create(draft, actor, now)?,
        };
        let _ = self.graph_sync(now);
        Ok(view)
    }

    pub fn checkpoint_record(
        &self,
        id: &str,
        mut request: CheckpointCreate,
        actor: &str,
        now: i64,
    ) -> Result<CheckpointView> {
        request.id = Some(id.to_string());
        let mut draft = self.draft_from_request(request, now)?;
        self.enrich_changes(&mut draft)?;
        let view = self.checkpoint_store()?.record(id, draft, actor, now)?;
        let _ = self.graph_sync(now);
        Ok(view)
    }

    pub fn checkpoint_list(&self, limit: usize) -> Result<Vec<WorkCheckpoint>> {
        self.checkpoint_store()?.list(limit)
    }

    pub fn checkpoint_show(&self, id: &str) -> Result<CheckpointView> {
        self.checkpoint_store()?.show(id)
    }

    pub fn checkpoint_show_mcp(&self, id: &str) -> Result<CheckpointView> {
        Ok(redact_mcp(self.checkpoint_show(id)?))
    }

    pub fn checkpoint_for_commit(&self, sha: &str) -> Result<Vec<CheckpointView>> {
        self.checkpoint_store()?.for_commit(sha)
    }

    pub fn checkpoint_for_pr(&self, number: i64) -> Result<Vec<CheckpointView>> {
        self.checkpoint_store()?.for_pr(number)
    }

    pub fn checkpoint_for_symbol(&self, symbol: &str) -> Result<Vec<CheckpointView>> {
        self.checkpoint_store()?.for_symbol(symbol)
    }

    pub fn checkpoint_for_session(&self, session_id: &str) -> Result<Vec<CheckpointView>> {
        self.checkpoint_store()?.for_session(session_id)
    }

    pub fn checkpoint_review(
        &self,
        id: &str,
        approve: bool,
        actor: &str,
        now: i64,
    ) -> Result<CheckpointView> {
        let view = self.checkpoint_store()?.review(id, approve, actor, now)?;
        let _ = self.graph_sync(now);
        Ok(view)
    }

    pub fn checkpoint_correlate(
        &self,
        range: Option<&str>,
        limit: usize,
        actor: &str,
        now: i64,
    ) -> Result<CorrelateReport> {
        let sessions = self.imported_session_candidates()?;
        let report = correlate_commits(
            &self.checkpoint_store()?,
            &self.project_path(),
            &sessions,
            range,
            limit,
            actor,
            now,
        )?;
        let _ = self.graph_sync(now);
        Ok(report)
    }

    pub fn checkpoint_import_entire(&self, actor: &str, now: i64) -> Result<EntireImportReport> {
        let report = import_entire(&self.checkpoint_store()?, &self.project_path(), actor, now)?;
        let _ = self.graph_sync(now);
        Ok(report)
    }

    pub fn checkpoint_import_entire_remote(
        &self,
        remote: &str,
        actor: &str,
        now: i64,
    ) -> Result<EntireImportReport> {
        let report = import_entire_remote(
            &self.checkpoint_store()?,
            &self.project_path(),
            remote,
            actor,
            now,
        )?;
        let _ = self.graph_sync(now);
        Ok(report)
    }

    pub fn checkpoint_push(
        &self,
        remote: &str,
        id: &str,
    ) -> Result<memora_handoff::CheckpointPush> {
        memora_handoff::push_checkpoint(&self.checkpoint_store()?, &self.project_path(), remote, id)
    }

    pub fn checkpoint_pull(
        &self,
        remote: &str,
        id: &str,
        actor: &str,
        now: i64,
    ) -> Result<memora_handoff::CheckpointPull> {
        let report = memora_handoff::pull_checkpoint(
            &self.checkpoint_store()?,
            &self.project_path(),
            remote,
            id,
            actor,
            now,
        )?;
        let _ = self.graph_sync(now);
        Ok(report)
    }

    pub fn checkpoint_trailer(&self, id: &str) -> Result<String> {
        let view = self.checkpoint_store()?.show(id)?;
        trailer_line(&view.checkpoint.id)
    }

    pub fn checkpoint_hook_install(&self, executable: &Path, db: &Path) -> Result<HookStatus> {
        self.checkpoint_hook_install_with_publication(executable, db, None)
    }

    pub fn checkpoint_hook_install_with_publication(
        &self,
        executable: &Path,
        db: &Path,
        remote: Option<&str>,
    ) -> Result<HookStatus> {
        install_hooks_with_publication(
            &self.project_path(),
            &HookInstallRequest {
                executable: executable.to_path_buf(),
                project: self.project_path(),
                db: absolutize_path(db),
            },
            remote,
        )
    }

    pub fn checkpoint_publish_after_push(
        &self,
        remote: &str,
        destination: &str,
        input: &str,
    ) -> Result<()> {
        memora_handoff::publish_after_push(
            &self.checkpoint_store()?,
            &self.project_path(),
            remote,
            destination,
            input,
        )
    }

    pub fn checkpoint_hook_uninstall(&self) -> Result<HookStatus> {
        uninstall_hooks(&self.project_path())
    }

    pub fn checkpoint_hook_status(&self) -> Result<HookStatus> {
        hook_status(&self.project_path())
    }

    pub fn checkpoint_prepare_commit_msg(
        &self,
        message_file: &Path,
        source: Option<&str>,
        now: i64,
    ) -> Result<()> {
        if skip_commit_source(source) || skip_commit_msg(&self.project_path()) {
            return Ok(());
        }
        let original = fs::read_to_string(message_file)?;
        if has_harness_session_trailer(&original) || !commit_message_has_user_content(&original) {
            return Ok(());
        }
        let Some(session_id) = self.resolve_harness_session(now)? else {
            return Ok(());
        };
        let updated = insert_harness_session_trailer(&original, &session_id)?;
        if updated != original {
            fs::write(message_file, updated)?;
        }
        Ok(())
    }

    pub fn checkpoint_commit_msg(&self, message_file: &Path, now: i64) -> Result<()> {
        if skip_commit_msg(&self.project_path()) {
            return Ok(());
        }
        self.checkpoint_prepare_commit_msg(message_file, None, now)
    }

    pub fn checkpoint_post_commit(&self, actor: &str, now: i64) -> Result<CorrelateReport> {
        let sessions = self.imported_session_candidates()?;
        let report = correlate_commits(
            &self.checkpoint_store()?,
            &self.project_path(),
            &sessions,
            Some("HEAD"),
            1,
            actor,
            now,
        )?;
        let _ = self.graph_sync(now);
        Ok(report)
    }

    pub fn checkpoint_export(
        &self,
        request: CheckpointExport,
        now: i64,
    ) -> Result<CheckpointExportOutput> {
        let format = if request.format.trim().is_empty() {
            "json".to_string()
        } else {
            request.format.trim().to_ascii_lowercase()
        };
        ensure!(
            matches!(format.as_str(), "json" | "markdown"),
            "format must be json or markdown"
        );
        let views = self.export_views(&request)?;
        let packet = packet_from_views(views, request.include_proposed, now);
        if format == "markdown" {
            Ok(CheckpointExportOutput {
                format,
                markdown: Some(render_markdown(&packet)),
                packet: None,
            })
        } else {
            Ok(CheckpointExportOutput {
                format,
                packet: Some(packet),
                markdown: None,
            })
        }
    }

    fn export_views(&self, request: &CheckpointExport) -> Result<Vec<CheckpointView>> {
        let store = self.checkpoint_store()?;
        let mut views = if let Some(id) = request.id.as_deref().filter(|value| !value.is_empty()) {
            vec![store.show(id)?]
        } else if let Some(commit) = request.commit.as_deref().filter(|value| !value.is_empty()) {
            let sha =
                resolve_sha(&self.project_path(), commit).unwrap_or_else(|| commit.to_string());
            store.for_commit(&sha)?
        } else if let Some(pr) = request.pr.as_deref().filter(|value| !value.is_empty()) {
            store.for_pr(parse_pr(pr)?)?
        } else {
            store
                .list_all()?
                .into_iter()
                .map(|item| store.show(&item.id))
                .collect::<Result<Vec<_>>>()?
        };
        if request.id.is_some() {
            if let Some(commit) = request.commit.as_deref().filter(|value| !value.is_empty()) {
                let sha =
                    resolve_sha(&self.project_path(), commit).unwrap_or_else(|| commit.to_string());
                views.retain(|view| {
                    view.commits
                        .iter()
                        .any(|item| item.commit_sha == sha || item.commit_sha.starts_with(&sha))
                });
            }
            if let Some(pr) = request.pr.as_deref().filter(|value| !value.is_empty()) {
                let number = parse_pr(pr)?;
                views.retain(|view| {
                    view.pull_requests
                        .iter()
                        .any(|item| item.pr_number == number)
                });
            }
        } else if request.commit.is_some()
            && let Some(pr) = request.pr.as_deref().filter(|value| !value.is_empty())
        {
            let number = parse_pr(pr)?;
            views.retain(|view| {
                view.pull_requests
                    .iter()
                    .any(|item| item.pr_number == number)
            });
        }
        if let Some(branch) = request.branch.as_deref().filter(|value| !value.is_empty()) {
            views.retain(|view| view.checkpoint.branch.as_deref() == Some(branch));
        }
        views.retain(|view| match view.checkpoint.review_status.as_str() {
            "confirmed" => true,
            "proposed" => request.include_proposed,
            _ => false,
        });
        let limit = if request.limit == 0 {
            20
        } else {
            request.limit.clamp(1, 100)
        };
        views.truncate(limit);
        Ok(views)
    }

    fn resolve_harness_session(&self, now: i64) -> Result<Option<String>> {
        for key in ["MEMORA_HARNESS_SESSION", "HARNESS_SESSION"] {
            if let Ok(value) = std::env::var(key) {
                let trimmed = value.trim();
                if is_real_session_id(trimmed) {
                    return Ok(Some(trimmed.to_string()));
                }
            }
        }
        let project = self.store.project().to_string();
        let branch = memora_handoff::detect_branch(&self.project_path())
            .ok()
            .flatten();
        let mut best: Option<(i64, String)> = None;
        let store = self.checkpoint_store()?;
        for checkpoint in store.list_all()? {
            if checkpoint.review_status == "rejected" {
                continue;
            }
            if let (Some(expected), Some(actual)) =
                (branch.as_deref(), checkpoint.branch.as_deref())
                && expected != actual
            {
                continue;
            }
            if let Some(cwd) = checkpoint.cwd.as_deref()
                && cwd != project
            {
                continue;
            }
            let view = store.show(&checkpoint.id)?;
            if view.slices.is_empty() {
                consider_session(
                    &mut best,
                    &SessionCandidate {
                        checkpoint_id: Some(checkpoint.id.clone()),
                        session_id: checkpoint.id.clone(),
                        started_at: Some(checkpoint.created_at),
                        ended_at: Some(checkpoint.updated_at),
                        cwd: checkpoint.cwd.clone(),
                        files: Vec::new(),
                        intent: checkpoint.intent.clone(),
                        agent: None,
                    },
                    &project,
                    now,
                );
                continue;
            }
            for slice in view.slices {
                consider_session(
                    &mut best,
                    &SessionCandidate {
                        checkpoint_id: Some(checkpoint.id.clone()),
                        session_id: slice.session_id,
                        started_at: slice.started_at.or(Some(checkpoint.created_at)),
                        ended_at: slice.ended_at.or(Some(checkpoint.updated_at)),
                        cwd: slice.cwd.clone().or(checkpoint.cwd.clone()),
                        files: Vec::new(),
                        intent: checkpoint.intent.clone(),
                        agent: slice.agent,
                    },
                    &project,
                    now,
                );
            }
        }
        for candidate in self.imported_session_candidates()? {
            consider_session(&mut best, &candidate, &project, now);
        }
        Ok(best.map(|(_, session_id)| session_id))
    }

    fn draft_from_request(&self, request: CheckpointCreate, now: i64) -> Result<CheckpointDraft> {
        let repo = self.project_path();
        let branch = request
            .branch
            .clone()
            .or_else(|| memora_handoff::detect_branch(&repo).ok().flatten());
        let mut commits = Vec::new();
        let mut commit_times = Vec::new();
        for sha in &request.commits {
            let resolved = resolve_sha(&repo, sha).unwrap_or_else(|| sha.clone());
            if let Some(stamp) = commit_timestamp(&repo, &resolved) {
                commit_times.push(stamp);
            }
            commits.push(CheckpointCommit {
                commit_sha: resolved,
                repo: None,
                confidence: "explicit".into(),
                confidence_reason: Some("caller supplied commit".into()),
                trailer_key: None,
                review_status: "proposed".into(),
            });
        }
        let (started_at, ended_at) = self.slice_window(&request, &commit_times, now)?;
        let mut slices = Vec::new();
        for (index, session) in request.sessions.iter().enumerate() {
            slices.push(CheckpointSlice {
                session_id: session.clone(),
                agent: None,
                turn_id: None,
                turn_index: Some(index as i64),
                prompt_text: request
                    .prompt
                    .clone()
                    .or_else(|| Some(request.intent.clone())),
                started_at: Some(started_at),
                ended_at: Some(ended_at),
                evidence_path: None,
                evidence_position: None,
                evidence_hash: None,
                cwd: Some(self.store.project().to_string()),
            });
        }
        if slices.is_empty() {
            slices.push(CheckpointSlice {
                session_id: "native".into(),
                agent: None,
                turn_id: None,
                turn_index: Some(0),
                prompt_text: request
                    .prompt
                    .clone()
                    .or_else(|| Some(request.intent.clone())),
                started_at: Some(started_at),
                ended_at: Some(ended_at),
                evidence_path: None,
                evidence_position: None,
                evidence_hash: None,
                cwd: Some(self.store.project().to_string()),
            });
        }
        let mut changes: Vec<CheckpointChange> = request
            .files
            .iter()
            .map(|path| CheckpointChange {
                path: path.clone(),
                hunk_digest: None,
                blob_digest: None,
                symbol_name: None,
                stable_id: None,
                change_kind: None,
            })
            .collect();
        for commit in &commits {
            if let Ok(files) = commit_files(&repo, &commit.commit_sha) {
                for path in files {
                    if !changes.iter().any(|change| change.path == path) {
                        changes.push(CheckpointChange {
                            path,
                            hunk_digest: None,
                            blob_digest: None,
                            symbol_name: None,
                            stable_id: None,
                            change_kind: None,
                        });
                    }
                }
            }
        }
        let pull_requests = request
            .pull_requests
            .into_iter()
            .map(|pr_number| CheckpointPr {
                provider: "github".into(),
                pr_number,
                pr_url: None,
                title: None,
                state: None,
                head_branch: branch.clone(),
                base_branch: None,
                head_sha: commits.first().map(|commit| commit.commit_sha.clone()),
                merge_commit_sha: None,
                confidence: "explicit".into(),
                review_status: "proposed".into(),
            })
            .collect();
        let validations = request
            .validations
            .iter()
            .map(|value| parse_validation(value, now))
            .collect::<Result<Vec<_>>>()?;
        Ok(CheckpointDraft {
            id: request.id,
            work_item_id: request.work_item_id,
            intent: request.intent,
            branch,
            source: "native".into(),
            external_id: None,
            cwd: Some(self.store.project().to_string()),
            slices,
            changes,
            validations,
            commits,
            pull_requests,
        })
    }

    fn enrich_changes(&self, draft: &mut CheckpointDraft) -> Result<()> {
        #[cfg(feature = "code")]
        {
            let mut semantic = draft.changes.clone();
            for commit in &draft.commits {
                if let Ok((_, diff)) = self.code_commit(&commit.commit_sha) {
                    for file in diff.files {
                        if file.changes.is_empty() {
                            push_change(
                                &mut semantic,
                                CheckpointChange {
                                    path: file.path,
                                    hunk_digest: None,
                                    blob_digest: None,
                                    symbol_name: None,
                                    stable_id: None,
                                    change_kind: None,
                                },
                            );
                            continue;
                        }
                        for change in file.changes {
                            push_change(
                                &mut semantic,
                                CheckpointChange {
                                    path: change
                                        .new_path
                                        .clone()
                                        .or(change.old_path.clone())
                                        .unwrap_or_else(|| file.path.clone()),
                                    hunk_digest: None,
                                    blob_digest: None,
                                    symbol_name: Some(change.name),
                                    stable_id: change.stable_id,
                                    change_kind: Some(change.kind),
                                },
                            );
                        }
                    }
                }
            }
            if !semantic.is_empty() {
                draft.changes = semantic;
            }
        }
        #[cfg(not(feature = "code"))]
        {
            let _ = draft;
        }
        Ok(())
    }

    fn imported_session_candidates(&self) -> Result<Vec<SessionCandidate>> {
        let mut stmt = self.store.connection().prepare(
            "SELECT e.agent, e.path, e.position, e.event_time, m.content, m.observed_at
             FROM library_evidence e
             JOIN library_memory m ON m.id = e.memory_id
             WHERE m.project=? AND e.live=1 AND e.path != 'proposal'
             ORDER BY e.agent, e.path, e.position",
        )?;
        let rows = stmt.query_map(params![self.store.project()], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, i64>(5)?,
            ))
        })?;
        let mut grouped: BTreeMap<(String, String), SessionCandidate> = BTreeMap::new();
        for row in rows {
            let (agent, path, position, event_time, content, observed_at) = row?;
            let session_id = session_name(&agent, &path, &position);
            let stamp = event_time
                .as_deref()
                .and_then(parse_event_time)
                .unwrap_or(observed_at);
            let key = (agent.clone(), session_id.clone());
            let entry = grouped.entry(key).or_insert_with(|| SessionCandidate {
                checkpoint_id: None,
                session_id,
                started_at: Some(stamp),
                ended_at: Some(stamp),
                cwd: Some(self.store.project().to_string()),
                files: Vec::new(),
                intent: content.chars().take(240).collect(),
                agent: Some(agent),
            });
            entry.started_at = Some(entry.started_at.unwrap_or(stamp).min(stamp));
            entry.ended_at = Some(entry.ended_at.unwrap_or(stamp).max(stamp));
            for mentioned in extract_paths(&content) {
                if !entry.files.contains(&mentioned) {
                    entry.files.push(mentioned);
                }
            }
        }
        Ok(grouped.into_values().collect())
    }

    fn slice_window(
        &self,
        request: &CheckpointCreate,
        commit_times: &[i64],
        now: i64,
    ) -> Result<(i64, i64)> {
        if let (Some(started), Some(ended)) = (request.started_at, request.ended_at) {
            return Ok((started, ended));
        }
        let sessions = self.imported_session_candidates()?;
        let mut stamps = Vec::new();
        for session in &request.sessions {
            if let Some(candidate) = sessions.iter().find(|item| item.session_id == *session) {
                if let Some(started) = candidate.started_at {
                    stamps.push(started);
                }
                if let Some(ended) = candidate.ended_at {
                    stamps.push(ended);
                }
            }
        }
        stamps.extend(commit_times.iter().copied());
        let started = request
            .started_at
            .or_else(|| stamps.iter().copied().min())
            .unwrap_or(now);
        let ended = request
            .ended_at
            .or_else(|| stamps.iter().copied().max())
            .unwrap_or(now);
        Ok((started, ended))
    }
}

fn parse_validation(value: &str, now: i64) -> Result<CheckpointValidation> {
    let mut parts = value.splitn(3, ':');
    let kind = parts.next().unwrap_or("verify").trim();
    let status = parts.next().unwrap_or("observed").trim();
    let command = parts
        .next()
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(ToOwned::to_owned);
    Ok(CheckpointValidation {
        kind: kind.to_string(),
        command,
        check_identity: None,
        status: status.to_string(),
        target_paths: Vec::new(),
        recorded_at: Some(now),
        evidence_ref: None,
    })
}

fn resolve_sha(repo: &Path, sha: &str) -> Option<String> {
    if sha.starts_with('-') || sha.contains('\0') {
        return None;
    }
    let output = Command::new("git")
        .args(["rev-parse", "--verify", &format!("{sha}^{{commit}}")])
        .current_dir(repo)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8(output.stdout).ok()?.trim().to_string())
}

fn commit_timestamp(repo: &Path, sha: &str) -> Option<i64> {
    let output = Command::new("git")
        .args(["log", "-1", "--format=%at", sha])
        .current_dir(repo)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()?.trim().parse().ok()
}

fn push_change(changes: &mut Vec<CheckpointChange>, change: CheckpointChange) {
    if !changes.iter().any(|existing| {
        existing.path == change.path
            && existing.symbol_name == change.symbol_name
            && existing.stable_id == change.stable_id
            && existing.change_kind == change.change_kind
    }) {
        changes.push(change);
    }
}

fn is_real_session_id(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("native")
}

fn consider_session(
    best: &mut Option<(i64, String)>,
    candidate: &SessionCandidate,
    project: &str,
    now: i64,
) {
    if !is_real_session_id(&candidate.session_id) || !session_matches_worktree(candidate, project) {
        return;
    }
    let stamp = candidate.ended_at.or(candidate.started_at).unwrap_or(0);
    if stamp <= 0 || now.saturating_sub(stamp) > SESSION_RECENCY_SECS || stamp > now + 300 {
        return;
    }
    match best {
        Some((existing, _)) if *existing >= stamp => {}
        _ => *best = Some((stamp, candidate.session_id.clone())),
    }
}

fn session_matches_worktree(candidate: &SessionCandidate, project: &str) -> bool {
    match candidate.cwd.as_deref() {
        Some(cwd) => cwd == project || Path::new(cwd) == Path::new(project),
        None => true,
    }
}

fn parse_pr(value: &str) -> Result<i64> {
    let trimmed = value.trim();
    if let Ok(number) = trimmed.parse::<i64>() {
        ensure!(number > 0, "pull request number must be positive");
        return Ok(number);
    }
    if let Some(index) = trimmed.rfind("/pull/") {
        let rest = &trimmed[index + 6..];
        let digits: String = rest.chars().take_while(|ch| ch.is_ascii_digit()).collect();
        if let Ok(number) = digits.parse::<i64>() {
            ensure!(number > 0, "pull request number must be positive");
            return Ok(number);
        }
    }
    let digits: String = trimmed
        .rsplit(['/', '#'])
        .next()
        .unwrap_or(trimmed)
        .chars()
        .take_while(|ch| ch.is_ascii_digit())
        .collect();
    let number: i64 = digits
        .parse()
        .map_err(|_| anyhow::anyhow!("pull request must be a number or URL"))?;
    ensure!(number > 0, "pull request number must be positive");
    Ok(number)
}

fn session_name(agent: &str, path: &str, position: &str) -> String {
    if agent == "opencode" {
        position
            .split_once(':')
            .map_or(position, |item| item.0)
            .to_string()
    } else {
        Path::new(path)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}
