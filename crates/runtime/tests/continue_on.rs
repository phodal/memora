use anyhow::Result;
use memora_handoff::{ContinueTarget, DirtyPolicy};
use memora_runtime::handoff::{HandoffDraft, TargetConstraints};
use memora_runtime::{ContinueRequest, ContinueSource, MemoraService};
use memora_session::Provider;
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
            "{\"type\":\"user\",\"uuid\":\"user-1\",\"sessionId\":\"a1b2c3d4-1234-5678-9abc-def012345678\",\"cwd\":\"/repo\",\"timestamp\":\"1970-01-01T00:00:01Z\",\"message\":{\"role\":\"user\",\"content\":\"inspect TODO.md\"}}\n",
            "{\"type\":\"assistant\",\"uuid\":\"assistant-1\",\"timestamp\":\"1970-01-01T00:00:01Z\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Done.\"}]}}\n",
            "{\"type\":\"assistant\",\"uuid\":\"untimed\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Unverified timestamp.\"}]}}\n",
            "{\"type\":\"assistant\",\"uuid\":\"assistant-2\",\"timestamp\":\"1970-01-01T00:00:02Z\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Later observation.\"}]}}\n",
            "{\"type\":\"assistant\",\"uuid\":\"assistant-3\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Untimed suffix.\"}]}}\n",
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
        2,
    )?;
    let resume = service.handoff_resume(&handoff.id.to_string(), 2)?;
    assert!(resume.brief.contains("inspect TODO.md"));
    assert!(resume.conversation.as_deref().unwrap().contains("Done."));
    assert!(!resume.brief.contains("Later observation."));
    assert!(!resume.brief.contains("Untimed suffix."));
    assert!(!resume.brief.contains("Unverified timestamp."));
    let brief = service.handoff_resume_brief(&handoff.id.to_string(), 2, None)?;
    assert!(brief.brief.contains("Finish the remaining notes"));
    assert!(brief.conversation.is_none());
    assert!(service.handoff_resume(&handoff.id.to_string(), 0).is_err());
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
