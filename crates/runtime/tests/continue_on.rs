use anyhow::Result;
use memora_handoff::{ContinueTarget, DirtyPolicy};
use memora_runtime::handoff::{HandoffDraft, TargetConstraints};
use memora_runtime::{ContinueRequest, ContinueSource, MemoraService};
use memora_session::{ExportTarget, Provider};
use std::fs;
use std::path::Path;
use std::path::PathBuf;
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
    fs::write(dir.join("file.txt"), "seed\n").unwrap();
    git(dir, &["add", "file.txt"]);
    git(dir, &["commit", "-q", "-m", "seed"]);
}

#[test]
fn continue_lands_a_worktree_and_resume_keeps_the_conversation() -> Result<()> {
    let root = tempfile::tempdir()?;
    let project = root.path().join("project");
    fs::create_dir(&project)?;
    init_repo(&project);
    let transcript = root.path().join("claude.jsonl");
    fs::write(
        &transcript,
        concat!(
            "{\"type\":\"user\",\"uuid\":\"user-1\",\"sessionId\":\"a1b2c3d4-1234-5678-9abc-def012345678\",\"cwd\":\"/repo\",\"message\":{\"role\":\"user\",\"content\":\"inspect TODO.md\"}}\n",
            "{\"type\":\"assistant\",\"uuid\":\"assistant-1\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Done.\"}]}}\n",
        ),
    )?;
    let service = MemoraService::open(root.path().join("memora.db"), &project)?;
    let pack = service.continue_on(&ContinueRequest {
        source: ContinueSource::Path(transcript),
        provider: Provider::Auto,
        target: ContinueTarget::Worktree,
        name: Some("todo".into()),
        branch: None,
        dirty: DirtyPolicy::Fail,
        include_uncommitted: false,
    })?;
    assert_eq!(
        pack.landing.worktree.as_deref(),
        Some(".memora/worktrees/todo")
    );
    assert!(project.join(".memora/worktrees/todo/file.txt").is_file());
    assert!(pack.brief.contains("inspect TODO.md"));
    assert!(project.join(&pack.session_ref).is_file());

    let handoff = service.handoff_create(
        HandoffDraft {
            source_session_id: "a1b2c3d4-1234-5678-9abc-def012345678".into(),
            source_agent_id: "claude".into(),
            source_runtime: Some("claude-code".into()),
            target: TargetConstraints {
                allowed_agent_ids: vec!["local".into()],
                required_capabilities: vec![],
            },
            objective: "Continue the TODO inspection".into(),
            summary: "The previous agent inspected TODO.md".into(),
            decisions: vec![],
            pending_steps: vec!["Finish the remaining notes".into()],
            blockers: vec![],
            changed_files: vec!["file.txt".into()],
            artifact_refs: vec![],
            source_sequence: 1,
            source_checkpoint: None,
            git_branch: Some("main".into()),
            base_commit: pack.landing.head.clone(),
            head_commit: pack.landing.head.clone(),
            idempotency_key: Some("continue-resume-1".into()),
            expires_at: None,
        },
        1,
    )?;
    let resume = service.handoff_resume(&handoff.id.to_string(), 2)?;
    assert!(resume.brief.contains("inspect TODO.md"));
    assert!(resume.conversation.as_deref().unwrap().contains("Done."));
    assert_eq!(
        resume.session_ref.as_deref(),
        Some(pack.session_ref.as_str())
    );
    assert_eq!(resume.landing.branch.as_deref(), Some("main"));
    assert!(resume.landing.head.is_some());

    let landed = service.handoff_resume_on(
        &handoff.id.to_string(),
        3,
        Some(memora_handoff::LandingRequest {
            target: ContinueTarget::Worktree,
            name: Some("resume".into()),
            branch: None,
            dirty: DirtyPolicy::Fail,
            include_uncommitted: false,
        }),
    )?;
    assert_eq!(
        landed.landing.worktree.as_deref(),
        Some(".memora/worktrees/resume")
    );
    assert!(project.join(".memora/worktrees/resume/file.txt").is_file());
    assert!(
        landed
            .conversation
            .as_deref()
            .unwrap()
            .contains("inspect TODO.md")
    );
    Ok(())
}

#[test]
fn universal_orca_session_hands_off_to_another_agent() -> Result<()> {
    let root = tempfile::tempdir()?;
    let project = root.path().join("project");
    fs::create_dir(&project)?;
    init_repo(&project);
    let native = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../session/testdata/orca-adapter.jsonl"),
    )?;
    let service = MemoraService::open(root.path().join("memora.db"), &project)?;
    let universal =
        service.session_convert(&native, Provider::Orca, true, ExportTarget::Universal)?;
    assert!(universal.contains("\"schema\":\"memora.session/v1\""));
    assert!(universal.contains("FIRST DONE banana"));
    assert!(!universal.contains("/tmp"));

    let pack = service.continue_on(&ContinueRequest {
        source: ContinueSource::Text(universal),
        provider: Provider::Universal,
        target: ContinueTarget::Worktree,
        name: Some("orca".into()),
        branch: None,
        dirty: DirtyPolicy::Fail,
        include_uncommitted: false,
    })?;
    assert_eq!(
        pack.landing.worktree.as_deref(),
        Some(".memora/worktrees/orca")
    );
    assert!(pack.brief.contains("FIRST DONE banana"));
    assert!(project.join(&pack.session_ref).is_file());

    let handoff = service.handoff_create(
        HandoffDraft {
            source_session_id: "00000000-0000-4000-8000-00000000c1a0".into(),
            source_agent_id: "orca".into(),
            source_runtime: Some("orca".into()),
            target: TargetConstraints {
                allowed_agent_ids: vec!["cursor".into()],
                required_capabilities: vec![],
            },
            objective: "Continue the Orca sleep-and-reply session".into(),
            summary: "Orca already ran the Bash sleeps and replied FIRST DONE".into(),
            decisions: vec![],
            pending_steps: vec!["Answer the banana follow-up if it is still open".into()],
            blockers: vec![],
            changed_files: vec!["file.txt".into()],
            artifact_refs: vec![],
            source_sequence: 1,
            source_checkpoint: None,
            git_branch: Some("main".into()),
            base_commit: pack.landing.head.clone(),
            head_commit: pack.landing.head.clone(),
            idempotency_key: Some("universal-cross-agent-1".into()),
            expires_at: None,
        },
        1,
    )?;
    let resume = service.handoff_resume_on(
        &handoff.id.to_string(),
        2,
        Some(memora_handoff::LandingRequest {
            target: ContinueTarget::Worktree,
            name: Some("cursor".into()),
            branch: None,
            dirty: DirtyPolicy::Fail,
            include_uncommitted: false,
        }),
    )?;
    assert_eq!(
        resume.landing.worktree.as_deref(),
        Some(".memora/worktrees/cursor")
    );
    assert!(project.join(".memora/worktrees/cursor/file.txt").is_file());
    assert_eq!(
        resume.session_ref.as_deref(),
        Some(pack.session_ref.as_str())
    );
    let conversation = resume.conversation.as_deref().unwrap();
    assert!(conversation.contains("FIRST DONE banana"));
    assert!(
        conversation.contains("toolu_016sNyp5R1LwYkaBUj9UKWYs") || conversation.contains("Bash")
    );
    assert!(
        resume
            .brief
            .contains("Continue the Orca sleep-and-reply session")
    );
    assert!(resume.brief.contains("FIRST DONE banana"));
    Ok(())
}

fn universal_session(id: &str, text: &str) -> String {
    format!(
        "{{\"schema\":\"memora.session/v1\",\"record\":\"session\",\"id\":{},\"provider\":\"universal\"}}\n{{\"schema\":\"memora.session/v1\",\"record\":\"item\",\"id\":\"itm_1\",\"seq\":1,\"kind\":\"message\",\"role\":\"user\",\"text\":{}}}\n",
        serde_json::to_string(id).unwrap(),
        serde_json::to_string(text).unwrap()
    )
}

fn continue_request(source: ContinueSource) -> ContinueRequest {
    ContinueRequest {
        source,
        provider: Provider::Universal,
        target: ContinueTarget::Local,
        name: Some("safe".into()),
        branch: None,
        dirty: DirtyPolicy::Fail,
        include_uncommitted: false,
    }
}

#[test]
fn continue_rejects_path_traversal_session_ids() -> Result<()> {
    let root = tempfile::tempdir()?;
    let project = root.path().join("project");
    fs::create_dir(&project)?;
    init_repo(&project);
    let victim = root.path().join("pr69-victim.jsonl");
    fs::write(&victim, "original\n")?;
    let payload = universal_session("../../../../pr69-victim", "escape");
    let transcript = root.path().join("trav.jsonl");
    fs::write(&transcript, &payload)?;
    let service = MemoraService::open(root.path().join("memora.db"), &project)?;

    let cli_error = service
        .continue_on(&continue_request(ContinueSource::Path(transcript)))
        .unwrap_err();
    assert!(cli_error.to_string().contains("session id"), "{cli_error}");

    let mcp_error = service
        .continue_on(&continue_request(ContinueSource::Text(payload)))
        .unwrap_err();
    assert!(mcp_error.to_string().contains("session id"), "{mcp_error}");
    assert_eq!(fs::read_to_string(&victim)?, "original\n");
    assert!(!project.join(".memora/sessions").exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn continue_refuses_symlinked_session_paths() -> Result<()> {
    let root = tempfile::tempdir()?;
    let project = root.path().join("project");
    fs::create_dir(&project)?;
    init_repo(&project);
    let outside = root.path().join("outside");
    fs::create_dir(&outside)?;
    let victim = outside.join("victim.jsonl");
    fs::write(&victim, "original\n")?;
    let service = MemoraService::open(root.path().join("memora.db"), &project)?;
    let payload = universal_session("ses_safeid", "hello");

    std::os::unix::fs::symlink(&outside, project.join(".memora"))?;
    let error = service
        .continue_on(&continue_request(ContinueSource::Text(payload.clone())))
        .unwrap_err();
    assert!(error.to_string().contains("symlink"), "{error}");
    assert_eq!(fs::read_to_string(&victim)?, "original\n");
    fs::remove_file(project.join(".memora"))?;

    fs::create_dir(project.join(".memora"))?;
    std::os::unix::fs::symlink(&outside, project.join(".memora/sessions"))?;
    let error = service
        .continue_on(&continue_request(ContinueSource::Text(payload.clone())))
        .unwrap_err();
    assert!(error.to_string().contains("symlink"), "{error}");
    fs::remove_file(project.join(".memora/sessions"))?;

    fs::create_dir(project.join(".memora/sessions"))?;
    std::os::unix::fs::symlink(&victim, project.join(".memora/sessions/ses_safeid.jsonl"))?;
    let error = service
        .continue_on(&continue_request(ContinueSource::Text(payload.clone())))
        .unwrap_err();
    assert!(error.to_string().contains("symlink"), "{error}");
    assert_eq!(fs::read_to_string(&victim)?, "original\n");
    fs::remove_file(project.join(".memora/sessions/ses_safeid.jsonl"))?;

    let brief_victim = outside.join("victim.brief.md");
    fs::write(&brief_victim, "brief-original\n")?;
    std::os::unix::fs::symlink(
        &brief_victim,
        project.join(".memora/sessions/ses_safeid.brief.md"),
    )?;
    let error = service
        .continue_on(&continue_request(ContinueSource::Text(payload)))
        .unwrap_err();
    assert!(error.to_string().contains("symlink"), "{error}");
    assert_eq!(fs::read_to_string(&brief_victim)?, "brief-original\n");
    Ok(())
}
