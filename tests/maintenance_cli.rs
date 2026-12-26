#![cfg(feature = "cli")]
use anyhow::Result;
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
    time::{Duration, Instant},
};

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_memora"))
        .current_dir(root)
        .args(["--db", "db.sqlite", "--project", ".", "--home", "."])
        .args(args)
        .output()
        .unwrap()
}
fn read(root: &Path, args: &[&str]) -> Value {
    let output = run(root, args);
    assert!(output.status.success(), "{args:?} {output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}
struct Cleanup<'a>(&'a Path);
impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        let _ = run(self.0, &["daemon", "stop"]);
    }
}

#[test]
fn worker_start_refresh_stop_and_resume_are_project_local() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let _stop = Cleanup(root);
    fs::write(root.join("AGENTS.md"), "Always test the deployment.\n")?;
    fs::write(root.join("CLAUDE.md"), "Excluded agent instructions.\n")?;
    assert!(
        !read(root, &["doctor"])["advice"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let report = read(
        root,
        &[
            "init",
            "--sources",
            "project",
            "--seconds",
            "1",
            "--patterns",
            "--daemon",
        ],
    );
    assert_eq!(report["running"], true);
    assert_eq!(report["counts"]["live_records"], 1);
    assert_eq!(report["counts"]["pending_memories"], 0);
    assert!(report["maintenance"]["model_attempt"].is_null());
    let status = read(root, &["daemon", "start"]);
    assert_eq!(status["maintenance"]["pid"], report["maintenance"]["pid"]);
    assert!(!run(root, &["daemon", "once"]).status.success());
    fs::write(
        root.join("AGENTS.md"),
        "Always test the deployment.\nReview migrations.\n",
    )?;
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let status = read(root, &["status"]);
        if status["counts"]["live_records"] == 2 {
            break;
        }
        assert!(Instant::now() < deadline, "{status}");
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(read(root, &["daemon", "stop"])["running"], false);
    fs::remove_file(root.join("AGENTS.md"))?;
    assert_eq!(read(root, &["status"])["counts"]["live_records"], 2);
    assert_eq!(read(root, &["daemon", "once"])["counts"]["live_records"], 0);
    assert_eq!(read(root, &["daemon", "start"])["running"], true);
    assert_eq!(read(root, &["daemon", "stop"])["running"], false);
    Ok(())
}

#[test]
fn unselected_sources_are_not_read_or_withdrawn_and_doctor_reports_errors() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::create_dir_all(root.join(".codex/sessions"))?;
    let invalid = root.join(".codex/sessions/bad.jsonl");
    fs::write(&invalid, "bogus header\n")?;
    fs::write(root.join("CLAUDE.md"), "Check the renderer.\n")?;
    assert_eq!(
        read(root, &["init", "--sources", "claude"])["counts"]["live_records"],
        1
    );
    fs::remove_file(root.join("CLAUDE.md"))?;
    assert_eq!(
        read(root, &["init", "--sources", "project"])["counts"]["live_records"],
        1
    );
    assert!(!run(root, &["init", "--sources", "codex"]).status.success());
    let report = read(root, &["doctor"]);
    assert!(
        report["maintenance"]["last_error"]
            .as_str()
            .unwrap()
            .contains("bad.jsonl")
    );
    fs::remove_file(invalid)?;
    assert!(read(root, &["daemon", "once"])["maintenance"]["last_error"].is_null());
    assert_eq!(
        read(root, &["init", "--sources", "claude"])["counts"]["live_records"],
        0
    );
    Ok(())
}

#[test]
fn idle_window_defers_background_passes_but_allows_explicit_refresh() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let _cleanup = Cleanup(root);
    read(
        root,
        &[
            "init",
            "--sources",
            "project",
            "--seconds",
            "1",
            "--idle-seconds",
            "60",
        ],
    );
    let id = read(root, &["store", "Check release notes."]).to_string();
    read(root, &["review", &id, "approve"]);
    fs::write(root.join("AGENTS.md"), "Check the deployment.\n")?;
    let status = read(root, &["daemon", "start"]);
    assert!(
        status["maintenance"]["deferred_until"].is_number(),
        "{status}"
    );
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(read(root, &["daemon", "stop"])["counts"]["live_records"], 0);
    assert_eq!(read(root, &["daemon", "once"])["counts"]["live_records"], 1);
    Ok(())
}
