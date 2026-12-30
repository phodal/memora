//! Internal checkpoint import operations.

use super::*;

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
