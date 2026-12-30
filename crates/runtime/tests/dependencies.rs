#![cfg(feature = "code")]

use anyhow::Result;
use memora_context::ContextRequest;
use memora_memory::{CodeLocus, Kind, Proposal, Review};
use memora_runtime::MemoraService;
use std::fs;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {:?}: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn recommends_resolved_calls_and_keeps_confirmation_explicit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    git(dir.path(), &["init", "-q", "-b", "main"]);
    git(dir.path(), &["config", "user.email", "memora@example.com"]);
    git(dir.path(), &["config", "user.name", "Memora"]);
    fs::write(dir.path().join("worker.rs"), "fn work() { retry(); }\n")?;
    fs::write(dir.path().join("retry.rs"), "fn retry() { work(); }\n")?;
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "seed"]);

    let mut service = MemoraService::open(":memory:", dir.path())?;
    service.engine().code_index().refresh()?;
    let memory = service.propose(
        "local",
        Proposal {
            kind: Kind::Decision,
            content: "The worker must preserve retry behavior".into(),
            topic: None,
            valid_until: None,
            replaces: None,
        },
        1,
    )?;
    service.review(memory, Review::Approve, "local", 2)?;
    service.bind_locus(
        memory,
        &CodeLocus {
            path: "worker.rs".into(),
            symbol_name: "work".into(),
            ..Default::default()
        },
    )?;

    let preview = service.recommend_memory_dependencies(memory, 3)?;
    assert!(
        preview
            .suggestions
            .iter()
            .any(|item| item.symbol_name == "retry"),
        "{preview:?}"
    );
    assert!(
        service
            .loci(memory)?
            .iter()
            .all(|locus| locus.path == "worker.rs")
    );

    assert!(
        !preview
            .suggestions
            .iter()
            .any(|item| item.symbol_name == "work")
    );
    let retry = CodeLocus {
        path: "retry.rs".into(),
        symbol_name: "retry".into(),
        ..Default::default()
    };
    let invalid = CodeLocus {
        path: "../other.rs".into(),
        ..Default::default()
    };
    assert!(
        service
            .bind_loci(memory, vec![retry.clone(), invalid])
            .is_err()
    );
    assert_eq!(service.loci(memory)?.len(), 1);
    service.bind_loci(memory, vec![retry])?;
    assert!(
        service
            .loci(memory)?
            .iter()
            .any(|locus| locus.path == "retry.rs")
    );
    fs::write(
        dir.path().join("retry.rs"),
        "fn retry() { panic!(\"changed\"); }\n",
    )?;
    let explained = service.explain(memory, 10)?;
    assert_eq!(
        explained.applicability.unwrap().applicability,
        memora_memory::Applicability::Stale
    );
    let recalled = service.recall(&ContextRequest::new("worker retry behavior", 4096), 10)?;
    assert!(!recalled.selected.contains(&memory));
    Ok(())
}
