#![cfg(feature = "cli")]
mod continuous;
use anyhow::Result;
use continuous::*;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn setup(dir: &Path) -> Result<(PathBuf, PathBuf, PathBuf)> {
    let remote = dir.join("team.git");
    git(dir, &["init", "-q", "--bare", "team.git"]);
    let checkout = |side: &str| -> Result<PathBuf> {
        let base = dir.join(side);
        fs::create_dir(&base)?;
        let root = repo(&base)?;
        git(&root, &["remote", "add", "team", remote.to_str().unwrap()]);
        Ok(root)
    };
    Ok((checkout("publisher")?, checkout("recipient")?, remote))
}
fn approved(root: &Path, body: &str, topic: &str, extra: &[&str]) -> String {
    let mut args = vec![
        "shared", "propose", body, "--topic", topic, "--when", "release",
    ];
    args.extend_from_slice(extra);
    let id = read(root, &args).to_string();
    read(root, &["shared", "review", &id, "approve"]);
    id
}
fn push(root: &Path, id: &str) -> Value {
    read(root, &["team", "push", id, "--remote", "team"])
}
fn pull(root: &Path) -> Value {
    read(
        root,
        &[
            "team", "pull", "--remote", "team", "--group", "local", "--limit", "1",
        ],
    )
}
fn recall(root: &Path) -> String {
    read(root, &["recall", "release", "--shared"])["text"]
        .as_str()
        .unwrap()
        .into()
}
fn packet(remote: &Path, stream: &str) -> String {
    let out = Command::new("git")
        .current_dir(remote)
        .args(["show", &format!("refs/memora/rules/v1/{stream}:rule.json")])
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn two_databases_reauthorize_each_version_then_import_a_content_free_tombstone() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (a, b, remote) = setup(dir.path())?;
    let source = read(&a, &["store", "sensitive origin notes"]).to_string();
    read(&a, &["review", &source, "approve"]);
    let private = approved(&a, "private preference", "prefs", &[]);
    assert!(
        !run(&a, &["team", "push", &private, "--remote", "team"])
            .status
            .success()
    );
    let id = approved(
        &a,
        "verify rollback",
        "release",
        &["--group", "internal", "--support", &source],
    );
    let first = push(&a, &id);
    assert_eq!(first["changed"], true);
    assert_eq!(push(&a, &id)["changed"], false);
    let stream = first["stream"].as_str().unwrap();
    let wire = packet(&remote, stream);
    assert!(
        wire.contains("verify rollback")
            && !wire.contains("private")
            && !wire.contains("internal")
            && !wire.contains("origin")
            && !wire.contains("publisher"),
        "{wire}"
    );
    let inbox = pull(&b);
    assert_eq!(inbox["more"], false);
    assert_eq!(inbox["changes"][0]["stream"], stream);
    let local = inbox["changes"][0]["pending"].to_string();
    assert_eq!(recall(&b), "");
    read(&b, &["shared", "join", "local", "."]);
    assert!(
        !run(&b, &["shared", "grant", &local, ".", "cli"])
            .status
            .success()
    );
    read(&b, &["shared", "review", &local, "approve"]);
    assert_eq!(recall(&b), "");
    read(&b, &["shared", "grant", &local, ".", "cli"]);
    assert!(recall(&b).contains("verify rollback"));
    assert!(
        !run(&b, &["team", "push", &local, "--remote", "team"])
            .status
            .success()
    );
    assert_eq!(pull(&b)["changes"], json!([]));
    let replacement = approved(
        &a,
        "verify restore",
        "release",
        &[
            "--group",
            "internal",
            "--replaces",
            &id,
            "--support",
            &source,
        ],
    );
    let next = push(&a, &replacement);
    assert_eq!(next["stream"], stream);
    assert!(next["version"].as_i64() > first["version"].as_i64());
    let inbox = pull(&b);
    assert_eq!(recall(&b), "");
    let revised = inbox["changes"][0]["pending"].to_string();
    assert_ne!(revised, local);
    read(&b, &["shared", "review", &revised, "approve"]);
    assert_eq!(recall(&b), "");
    read(&b, &["shared", "grant", &revised, ".", "cli"]);
    assert!(recall(&b).contains("verify restore"));
    // Simulate process termination between successful Git push and local ACK.
    let db = rusqlite::Connection::open(a.join("../db.sqlite"))?;
    db.execute_batch("INSERT INTO team_attempt SELECT * FROM team_sent;DELETE FROM team_sent;")?;
    drop(db);
    read(&a, &["review", &source, "revoke"]);
    let retract = ["team", "retract", "--remote", "team"];
    assert_eq!(read(&a, &retract)["withdrawals"][0]["withdrawn"], true);
    assert_eq!(read(&a, &retract)["withdrawals"], json!([]));
    let wire = packet(&remote, stream);
    assert!(wire.contains("\"rule\":null") && !wire.contains("verify"));
    assert_eq!(pull(&b)["changes"][0]["withdrawn"], true);
    assert_eq!(recall(&b), "");
    assert_eq!(pull(&b)["changes"], json!([]));
    Ok(())
}

#[test]
fn partial_batches_resume_after_transport_failure_and_flag_local_conflicts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (a, b, remote) = setup(dir.path())?;
    for topic in ["alpha", "beta"] {
        let id = approved(&a, "team advice", topic, &["--group", "ops"]);
        push(&a, &id);
        let private = read(
            &b,
            &[
                "store",
                &format!("release {topic} override"),
                "--topic",
                topic,
            ],
        )
        .to_string();
        read(&b, &["review", &private, "approve"]);
    }
    let first = pull(&b);
    assert_eq!(first["more"], true);
    assert_eq!(first["changes"][0]["conflict"], true);
    let offline = dir.path().join("offline");
    fs::rename(&remote, &offline)?;
    assert!(
        !run(
            &b,
            &["team", "pull", "--remote", "team", "--group", "local"]
        )
        .status
        .success()
    );
    fs::rename(offline, remote)?;
    let next = pull(&b);
    assert_ne!(next["changes"][0]["stream"], first["changes"][0]["stream"]);
    assert_eq!(next["more"], false);
    assert_eq!(pull(&b)["changes"], json!([]));
    assert_eq!(read(&b, &["shared", "list"]).as_array().unwrap().len(), 2);
    assert!(!recall(&b).contains("team advice"));
    Ok(())
}
