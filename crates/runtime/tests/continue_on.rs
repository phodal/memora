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
    Ok(())
}
