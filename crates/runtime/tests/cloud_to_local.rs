use anyhow::Result;
use memora_runtime::MemoraService;
use memora_runtime::handoff::{HandoffDraft, HandoffStatus, TargetConstraints};
use std::fs;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_repo(dir: &Path) {
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.email", "memora@example.com"]);
    git(dir, &["config", "user.name", "Memora"]);
}

fn commit_file(dir: &Path, name: &str, contents: &str, message: &str) -> String {
    fs::write(dir.join(name), contents).unwrap();
    git(dir, &["add", name]);
    git(dir, &["commit", "-q", "-m", message]);
    let output = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(dir)
        .output()
        .unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

fn draft(head: &str) -> HandoffDraft {
    HandoffDraft {
        source_session_id: "cloud-session".into(),
        source_agent_id: "cursor".into(),
        source_runtime: Some("cursor-cloud".into()),
        target: TargetConstraints {
            allowed_agent_ids: vec!["local".into()],
            required_capabilities: vec!["code".into()],
        },
        objective: "Finish the local resume path".into(),
        summary: "Cloud agent exported a structured handoff".into(),
        decisions: vec!["Keep Git refs as the transport".into()],
        pending_steps: vec!["Verify workspace drift locally".into()],
        blockers: vec![],
        changed_files: vec!["work.rs".into()],
        artifact_refs: vec!["artifact://handoff/1".into()],
        source_sequence: 7,
        source_checkpoint: Some("ckpt-1".into()),
        git_branch: Some("main".into()),
        base_commit: Some(head.into()),
        head_commit: Some(head.into()),
        idempotency_key: Some("cloud-local-1".into()),
        expires_at: None,
    }
}

#[test]
fn cloud_clone_pushes_and_local_clone_resumes() -> Result<()> {
    let root = tempfile::tempdir()?;
    let remote = root.path().join("remote.git");
    let cloud = root.path().join("cloud");
    let local = root.path().join("local");
    fs::create_dir(&remote)?;
    fs::create_dir(&cloud)?;
    fs::create_dir(&local)?;
    git(&remote, &["init", "-q", "--bare", "-b", "main"]);

    init_repo(&cloud);
    let head = commit_file(&cloud, "work.rs", "fn work() {}\n", "seed");
    git(
        &cloud,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git(&cloud, &["push", "-q", "-u", "origin", "main"]);

    git(
        root.path(),
        &[
            "clone",
            "-q",
            remote.to_str().unwrap(),
            local.to_str().unwrap(),
        ],
    );
    git(&local, &["config", "user.email", "memora@example.com"]);
    git(&local, &["config", "user.name", "Memora"]);

    let cloud_db = root.path().join("cloud.sqlite3");
    let local_db = root.path().join("local.sqlite3");
    let cloud_service = MemoraService::open(&cloud_db, &cloud)?;
    let created = cloud_service.handoff_create(draft(&head), 100)?;
    let bundle = root.path().join("cloud.memora-handoff.json");
    cloud_service.handoff_export(&created.portable_id, Some(&bundle), 110)?;
    cloud_service.handoff_push(&created.portable_id, "origin", 120)?;

    let local_service = MemoraService::open(&local_db, &local)?;
    let pulled = local_service.handoff_pull("origin", Some(&created.portable_id), 200)?;
    assert_eq!(pulled.handoff.portable_id, created.portable_id);
    let again = local_service.handoff_pull("origin", Some(&created.portable_id), 210)?;
    assert_eq!(again.handoff.id, pulled.handoff.id);

    let imported = local_service.handoff_import_file(&bundle, 220)?;
    assert_eq!(imported.id, pulled.handoff.id);

    let resume = local_service.handoff_resume(&pulled.handoff.portable_id, 230)?;
    assert!(resume.brief.contains("Finish the local resume path"));
    assert_eq!(
        resume.context_pack.schema_version,
        "memora.handoff-context/v1"
    );
    assert_eq!(resume.context_pack.handoff_id, pulled.handoff.portable_id);
    assert!(resume.context_pack.sections.contains(&"workspace"));
    assert_eq!(
        resume.workspace.status,
        memora_runtime::handoff::FreshnessStatus::Aligned
    );
    assert!(resume.handoff.context_pack.is_some());

    assert!(
        local_service
            .handoff_accept(
                &pulled.handoff.portable_id,
                "cursor",
                "local-session",
                &["code".into()],
                240
            )
            .is_err()
    );
    assert!(
        local_service
            .handoff_accept(
                &pulled.handoff.portable_id,
                "local",
                "local-session",
                &[],
                240
            )
            .is_err()
    );
    let accepted = local_service.handoff_accept(
        &pulled.handoff.portable_id,
        "local",
        "local-session",
        &["code".into()],
        250,
    )?;
    assert_eq!(accepted.handoff.status, HandoffStatus::Accepted);
    let consumed =
        local_service.handoff_consume(&pulled.handoff.portable_id, "local-session", 260)?;
    assert_eq!(consumed.status, HandoffStatus::Consumed);
    let completed = local_service.handoff_complete(
        &pulled.handoff.portable_id,
        "local",
        serde_json::json!({"tests":"passed"}),
        270,
    )?;
    assert_eq!(
        completed.outcome_status,
        Some(memora_handoff::HandoffOutcomeStatus::Completed)
    );
    Ok(())
}

#[test]
fn dirty_workspace_is_reported_on_resume() -> Result<()> {
    let root = tempfile::tempdir()?;
    init_repo(root.path());
    let head = commit_file(root.path(), "work.rs", "fn work() {}\n", "seed");
    fs::write(root.path().join("work.rs"), "fn work() { /* dirty */ }\n")?;
    let service = MemoraService::open(root.path().join("db.sqlite3"), root.path())?;
    let created = service.handoff_create(draft(&head), 10)?;
    let resume = service.handoff_resume(&created.id.to_string(), 20)?;
    assert_eq!(
        resume.workspace.status,
        memora_runtime::handoff::FreshnessStatus::Dirty
    );
    assert!(
        resume
            .workspace
            .dirty_files
            .iter()
            .any(|path| path.contains("work.rs"))
    );
    Ok(())
}

#[test]
fn abbreviated_head_commit_is_aligned() -> Result<()> {
    let root = tempfile::tempdir()?;
    init_repo(root.path());
    let head = commit_file(root.path(), "work.rs", "fn work() {}\n", "seed");
    let service = MemoraService::open(root.path().join("db.sqlite3"), root.path())?;
    let mut abbreviated = draft(&head);
    abbreviated.head_commit = Some(head[..8].into());
    abbreviated.base_commit = Some(head[..8].into());
    let created = service.handoff_create(abbreviated, 10)?;
    let resume = service.handoff_resume(&created.id.to_string(), 20)?;
    assert_eq!(
        resume.workspace.status,
        memora_runtime::handoff::FreshnessStatus::Aligned
    );
    Ok(())
}

#[test]
fn untracked_changed_file_is_dirty() -> Result<()> {
    let root = tempfile::tempdir()?;
    init_repo(root.path());
    let head = commit_file(root.path(), "work.rs", "fn work() {}\n", "seed");
    fs::write(root.path().join("new.rs"), "fn fresh() {}\n")?;
    let service = MemoraService::open(root.path().join("db.sqlite3"), root.path())?;
    let mut untracked = draft(&head);
    untracked.changed_files = vec!["new.rs".into()];
    untracked.idempotency_key = Some("untracked-1".into());
    let created = service.handoff_create(untracked, 10)?;
    let resume = service.handoff_resume(&created.id.to_string(), 20)?;
    assert_eq!(
        resume.workspace.status,
        memora_runtime::handoff::FreshnessStatus::Dirty
    );
    Ok(())
}
