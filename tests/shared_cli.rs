#![cfg(feature = "cli")]
mod continuous;
use anyhow::Result;
use continuous::*;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn receiver(base: &Path) -> Result<PathBuf> {
    let target = base.join("target");
    fs::create_dir(&target)?;
    git(&target, &["init", "-q"]);
    Ok(target)
}
fn rule(owner: &Path, body: &str, options: &[&str]) -> String {
    let mut args = vec![
        "shared", "propose", body, "--topic", "release", "--when", "release",
    ];
    args.extend_from_slice(options);
    let id = read(owner, &args).to_string();
    read(owner, &["shared", "review", &id, "approve"]);
    id
}
fn recall(root: &Path) -> String {
    let result = read(root, &["recall", "release", "--shared"]);
    let text = result["text"].as_str().unwrap();
    assert_eq!(text.len(), result["bytes"].as_u64().unwrap() as usize);
    text.into()
}
fn hook(root: &Path) -> String {
    let mut p = Command::new(env!("CARGO_BIN_EXE_memora"))
        .current_dir(root)
        .args([
            "--project",
            ".",
            "--db",
            "../db.sqlite",
            "--home",
            ".",
            "hook",
            "--shared",
            "pre-edit",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    p.stdin
        .take()
        .unwrap()
        .write_all(br#"{"file":"release.rs"}"#)
        .unwrap();
    let out = p.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn membership_and_approval_do_not_grant_channels_or_survive_rejoin() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let owner = repo(temp.path())?;
    let target = receiver(temp.path())?;
    let dest = target.to_str().unwrap();
    let id = rule(&owner, "check rollback", &["--group", "secret-group"]);
    let grant = ["shared", "grant", &id, dest, "cli"];
    assert!(!run(&owner, &grant).status.success());
    let join = ["shared", "join", "secret-group", dest];
    read(&owner, &join);
    assert_eq!(recall(&target), "");
    read(&owner, &grant);
    assert_eq!(read(&target, &["recall", "release"])["text"], "");
    assert_eq!(
        read(&target, &["recall", "unrelated", "--shared"])["text"],
        ""
    );
    assert_eq!(
        read(
            &target,
            &["recall", "release", "--shared", "--budget", "16"]
        )["text"],
        ""
    );
    let text = recall(&target);
    assert!(
        text.contains("check rollback")
            && !text.contains("secret-group")
            && !text.contains(owner.to_str().unwrap())
    );
    assert_eq!(
        read(&owner, &["shared", "list"])[0]["grants"][0]["deliveries"],
        1
    );
    assert_eq!(hook(&target), "");
    read(&owner, &["shared", "grant", &id, dest, "hook"]);
    assert!(hook(&target).contains("check rollback"));
    read(&owner, &["shared", "leave", "secret-group", dest]);
    read(&owner, &join);
    assert_eq!(recall(&target), "");
    assert_eq!(hook(&target), "");
    read(&owner, &grant);
    assert!(recall(&target).contains("check rollback"));
    assert!(
        read(&target, &["shared", "list"])
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        !run(&target, &["shared", "review", &id, "revoke"])
            .status
            .success()
    );
    let list = read(&owner, &["shared", "list"]);
    let grant = list[0]["grants"].as_array().unwrap().last().unwrap()["id"].to_string();
    let args = ["shared", "withdraw-grant", &grant];
    assert!(!run(&target, &args).status.success());
    fs::rename(&target, temp.path().join("offline"))?;
    read(&owner, &args);
    fs::rename(temp.path().join("offline"), &target)?;
    assert_eq!(recall(&target), "");
    Ok(())
}

#[test]
fn approved_replacement_needs_fresh_authorization_and_support_is_revision_bound() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let owner = repo(temp.path())?;
    let target = receiver(temp.path())?;
    let dest = target.to_str().unwrap();
    let support = read(&owner, &["store", "release private document"]).to_string();
    assert!(
        !run(
            &owner,
            &[
                "shared",
                "propose",
                "test",
                "--topic",
                "release",
                "--when",
                "release",
                "--support",
                &support
            ]
        )
        .status
        .success()
    );
    read(&owner, &["review", &support, "approve"]);
    let first = rule(&owner, "first advice", &["--support", &support]);
    read(&owner, &["shared", "grant", &first, dest, "cli"]);
    let text = recall(&target);
    assert!(
        text.contains("[personal ") && text.contains("first advice") && !text.contains("private")
    );
    let next = rule(
        &owner,
        "new advice",
        &["--support", &support, "--replaces", &first],
    );
    assert_eq!(recall(&target), "");
    read(&owner, &["shared", "grant", &next, dest, "cli"]);
    assert!(recall(&target).contains("new advice"));
    for action in ["revoke", "reopen", "approve"] {
        read(&owner, &["review", &support, action]);
        assert_eq!(recall(&target), "");
    }
    assert_eq!(
        read(&owner, &["shared", "list"])[0]["support_current"],
        false
    );
    Ok(())
}

#[test]
fn local_rules_win_and_unresolved_group_conflicts_are_withheld() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let owner = repo(temp.path())?;
    let target = receiver(temp.path())?;
    let dest = target.to_str().unwrap();
    let grant = |id: &str| read(&owner, &["shared", "grant", id, dest, "cli"]);
    grant(&rule(&owner, "personal advice", &[]));
    read(&owner, &["shared", "join", "secret", dest]);
    grant(&rule(&owner, "group advice", &["--group", "secret"]));
    let text = recall(&target);
    assert!(text.contains("group advice") && !text.contains("personal"));
    let conflict = rule(&owner, "contradiction", &["--group", "secret"]);
    grant(&conflict);
    assert_eq!(recall(&target), "");
    let service = memora::MemoraService::open(temp.path().join("db.sqlite"), &target)?;
    let miss = |task| {
        service.recall_with_status(
            &memora::ContextRequest::new(task, 4096),
            memora::runtime::Channel::Cli,
            true,
            memora_storage::unix_now(),
        )
    };
    assert!(!miss("release")?.1);
    assert!(miss("unrelated")?.1);
    read(&owner, &["shared", "review", &conflict, "revoke"]);
    assert!(recall(&target).contains("group advice"));
    let local = read(
        &target,
        &["store", "release local decision", "--topic", "release"],
    )
    .to_string();
    read(&target, &["review", &local, "approve"]);
    let text = recall(&target);
    assert!(
        text.contains("local decision") && !text.contains("advice"),
        "{text}"
    );
    Ok(())
}

#[test]
fn standalone_rule_grants_coexist_with_other_review_sources() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let owner = repo(temp.path())?;
    let target = receiver(temp.path())?;
    let db = rusqlite::Connection::open(temp.path().join("db.sqlite"))?;
    db.execute_batch(
        "CREATE TABLE shared_grant(id INTEGER PRIMARY KEY, review INTEGER);
         CREATE TABLE shared_support(grant_id INTEGER, occurrence INTEGER);
         CREATE TABLE other_receipts(grant_id INTEGER);
         CREATE INDEX shared_receipts ON other_receipts(grant_id);
         INSERT INTO shared_grant VALUES(1,42);",
    )?;
    let id = rule(&owner, "check rollback", &[]);
    read(
        &owner,
        &["shared", "grant", &id, target.to_str().unwrap(), "cli"],
    );
    assert!(recall(&target).contains("check rollback"));
    read(&owner, &["shared", "withdraw-grant", "1"]);
    assert_eq!(recall(&target), "");
    assert_eq!(
        db.query_row("SELECT review FROM shared_grant WHERE id=1", [], |r| r
            .get::<_, i64>(0))?,
        42
    );
    Ok(())
}

#[test]
fn standalone_fallback_cannot_bypass_an_over_budget_project_rule() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let owner = repo(temp.path())?;
    let target = receiver(temp.path())?;
    let id = rule(&owner, "check rollback", &[]);
    read(
        &owner,
        &["shared", "grant", &id, target.to_str().unwrap(), "cli"],
    );
    let args = ["recall", "release", "--shared", "--budget", "96"];
    assert!(
        read(&target, &args)["text"]
            .as_str()
            .unwrap()
            .contains("check rollback")
    );
    let content = format!("release {}", "local verification ".repeat(15));
    let local = read(&target, &["store", &content, "--topic", "deployment"]).to_string();
    read(&target, &["review", &local, "approve"]);
    let result = read(&target, &args);
    assert_eq!(result["text"], "", "{result}");
    assert!(
        !result["over_budget"].as_array().unwrap().is_empty(),
        "{result}"
    );
    assert_eq!(
        read(&owner, &["shared", "list"])[0]["grants"][0]["deliveries"],
        1
    );
    Ok(())
}
