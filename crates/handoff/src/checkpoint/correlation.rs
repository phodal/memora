//! Internal checkpoint correlation operations.

use super::*;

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
