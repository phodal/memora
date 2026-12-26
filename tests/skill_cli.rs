#![cfg(feature = "cli")]
mod continuous;
use anyhow::Result;
use continuous::*;
use serde_json::json;
use std::{fs, path::Path};

fn checkpoint(root: &Path, label: &str, validation: &str, confirm: bool) -> String {
    let result = read(
        root,
        &[
            "checkpoint",
            "create",
            label,
            "--session",
            label,
            "--file",
            "pay.rs",
            "--validation",
            validation,
        ],
    );
    let id = result["id"].as_str().unwrap().to_string();
    if confirm {
        read(root, &["checkpoint", "review", &id, "--approve"]);
    }
    id
}

#[test]
fn require_confirmed_repeat_and_explicit_approval_then_record_new_results() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = repo(dir.path())?;
    let validation = "test:passed:cargo test retry";
    let first = checkpoint(&root, "first", validation, true);
    let second = checkpoint(&root, "second", validation, false);
    checkpoint(&root, "unrelated", "test:passed:cargo test refunds", true);
    checkpoint(&root, "failure", "test:failed:cargo test retry", true);
    read(&root, &["patterns", "run"]);
    let preview = ["patterns", "skills"];
    assert_eq!(read(&root, &preview), json!([]));
    read(&root, &["checkpoint", "review", &second, "--approve"]);
    let drafts = read(&root, &preview);
    assert_eq!(drafts.as_array().unwrap().len(), 1, "{drafts}");
    let draft = &drafts[0];
    let markdown = draft["markdown"].as_str().unwrap();
    assert!(
        markdown.contains("cargo test retry")
            && markdown.contains("also failed")
            && !markdown.contains("refunds")
    );
    assert_eq!(
        draft["passes"]["cargo test retry"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let target = root.join(draft["target"].as_str().unwrap());
    let id = draft["memory_id"].to_string();
    let install = [
        "patterns",
        "skills",
        &id,
        "--install",
        draft["digest"].as_str().unwrap(),
    ];
    assert!(!run(&root, &install).status.success());
    assert!(!root.join(".agents").exists());
    read(&root, &["review", &id, "approve"]);
    assert!(
        !run(&root, &["patterns", "skills", &id, "--install", "invalid"])
            .status
            .success()
    );
    read(&root, &install);
    assert_eq!(fs::read_to_string(&target)?, markdown);
    assert!(!run(&root, &install).status.success());
    let record = |cp: &str| read(&root, &["patterns", "skills", &id, "--record", cp]);
    assert!(
        !run(&root, &["patterns", "skills", &id, "--record", &first])
            .status
            .success()
    );
    let failed = checkpoint(&root, "after failure", "test:failed:cargo test retry", true);
    assert_eq!(record(&failed)["status"], "failed");
    let passed = checkpoint(&root, "after passed", validation, true);
    assert_eq!(record(&passed)["status"], "passed");
    assert_eq!(record(&passed)["recorded"], false);
    assert_eq!(
        read(&root, &preview)[0]["usage"],
        json!({"total":2,"failed":1})
    );
    fs::write(&target, "hand edited")?;
    assert!(
        !run(&root, &["patterns", "skills", &id, "--record", &passed])
            .status
            .success()
    );
    assert_eq!(fs::read_to_string(target)?, "hand edited");
    Ok(())
}

#[test]
fn arbitrary_shell_commands_never_become_skills() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = repo(dir.path())?;
    for label in ["one", "two"] {
        checkpoint(&root, label, "test:passed:cargo test; echo injected", true);
    }
    read(&root, &["patterns", "run"]);
    assert_eq!(read(&root, &["patterns", "skills"]), json!([]));
    Ok(())
}

#[cfg(unix)]
#[test]
fn never_follow_redirected_directories_or_overwrite_an_existing_skill() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = repo(dir.path())?;
    for label in ["one", "two"] {
        checkpoint(&root, label, "test:passed:cargo test", true);
    }
    read(&root, &["patterns", "run"]);
    let drafts = read(&root, &["patterns", "skills"]);
    let id = drafts[0]["memory_id"].to_string();
    read(&root, &["review", &id, "approve"]);
    let install = [
        "patterns",
        "skills",
        &id,
        "--install",
        drafts[0]["digest"].as_str().unwrap(),
    ];
    std::os::unix::fs::symlink(dir.path(), root.join(".agents"))?;
    assert!(!run(&root, &install).status.success());
    assert!(!dir.path().join("skills").exists());
    fs::remove_file(root.join(".agents"))?;
    let target = root.join(drafts[0]["target"].as_str().unwrap());
    fs::create_dir_all(target.parent().unwrap())?;
    fs::write(&target, "mine")?;
    assert!(!run(&root, &install).status.success());
    assert_eq!(fs::read_to_string(target)?, "mine");
    Ok(())
}

#[test]
fn separate_tasks_and_ordered_recovery_are_required_for_a_workflow() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = repo(dir.path())?;
    let create = |label: &str, session: &str, file: &str, checks: &[&str]| {
        let mut args = vec![
            "checkpoint",
            "create",
            label,
            "--session",
            session,
            "--file",
            file,
        ];
        for check in checks {
            args.extend(["--validation", check]);
        }
        let id = read(&root, &args)["id"].as_str().unwrap().to_owned();
        read(&root, &["checkpoint", "review", &id, "--approve"]);
        id
    };
    let checks = ["lint:passed:cargo clippy", "test:passed:cargo test retry"];
    create("before", "one", "pay.rs", &checks);
    create("same task", "one", "pay.rs", &checks);
    read(&root, &["patterns", "run"]);
    assert_eq!(read(&root, &["patterns", "skills"]), json!([]));
    let failure = create("failure", "two", "pay.rs", &["test:failed:cargo test all"]);
    let recovery = create("isolate", "two", "pay.rs", &checks);
    create(
        "interrupted",
        "three",
        "pay.rs",
        &["test:failed:cargo test full"],
    );
    create(
        "other file",
        "three",
        "refs.go",
        &["test:unknown:go test ./..."],
    );
    create("resume", "three", "pay.rs", &checks);
    read(&root, &["patterns", "run"]);
    let values = read(&root, &["patterns", "skills"]);
    let draft = &values[0];
    assert_eq!(draft["recoveries"].as_array().unwrap().len(), 1, "{draft}");
    let branch = &draft["recoveries"][0];
    assert_eq!(branch["failed"]["checkpoint"], failure, "{draft}");
    assert_eq!(branch["next"]["checkpoint"], recovery);
    assert_eq!(branch["failed"]["command"], "cargo test all");
    assert_eq!(branch["next"]["command"], "cargo clippy");
    assert_eq!(draft["steps"][0]["command"], "cargo clippy");
    assert_eq!(draft["steps"][1]["command"], "cargo test retry");
    let md = draft["markdown"].as_str().unwrap();
    assert!(md.contains("cargo test all") && md.contains("validation #"));
    Ok(())
}

#[test]
fn incompatible_or_interrupted_checks_do_not_make_a_workflow() -> Result<()> {
    let lint = "lint:passed:cargo clippy";
    let test = "test:passed:cargo test retry";
    for second in [
        vec![test, lint],
        vec![lint, "test:unknown:cargo test refunds", test],
    ] {
        let dir = tempfile::tempdir()?;
        let root = repo(dir.path())?;
        for (session, checks) in [("first", vec![lint, test]), ("second", second)] {
            let mut args = vec![
                "checkpoint",
                "create",
                session,
                "--session",
                session,
                "--file",
                "pay.rs",
            ];
            for check in checks {
                args.extend(["--validation", check]);
            }
            let checkpoint = read(&root, &args);
            read(
                &root,
                &[
                    "checkpoint",
                    "review",
                    checkpoint["id"].as_str().unwrap(),
                    "--approve",
                ],
            );
        }
        read(&root, &["patterns", "run"]);
        assert_eq!(read(&root, &["patterns", "skills"]), json!([]));
    }
    Ok(())
}
