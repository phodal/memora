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

#[test]
fn bounded_passes_resume_and_a_stopped_plan_stays_stopped() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    fs::write(root.join("AGENTS.md"), "Follow the build instructions.")?;
    fs::write(root.join("CLAUDE.md"), "Verify releases before shipping.")?;
    for claim in [
        "Preserve the idempotency key on payment retries.",
        "Generate a new idempotency key on payment retries.",
    ] {
        let id = read(root, &["store", claim]);
        read(root, &["review", &id.to_string(), "approve"]);
    }
    let status = read(
        root,
        &[
            "init",
            "--sources",
            "project,claude",
            "--scan-limit",
            "1",
            "--review-limit",
            "1",
            "--pattern-limit",
            "1",
            "--project-chat-port",
            "1",
            "--model-limit",
            "0",
        ],
    );
    let pass = &status["maintenance"]["result"];
    assert_eq!(pass["next"]["scan"], 1);
    assert_eq!(pass["used"]["review"], 1);
    assert_eq!(pass["used"]["model_requests"], 0);
    assert_eq!(status["counts"]["live_records"], 1);
    let second = read(root, &["daemon", "once"]);
    assert_eq!(second["counts"]["live_records"], 2);
    assert_eq!(second["counts"]["comparisons"], 1);
    let third = read(root, &["daemon", "once"]);
    assert_eq!(third["counts"], second["counts"]);
    assert_eq!(read(root, &["daemon", "resume"])["running"], false);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let unit = read(root, &["daemon", "autostart"]);
        let path = Path::new(unit["path"].as_str().unwrap());
        assert!(path.starts_with(root.canonicalize()?));
        assert!(fs::read_to_string(path)?.contains("resume"));
        read(root, &["daemon", "autostart", "--remove"]);
        assert!(!path.exists());
    }
    Ok(())
}

#[test]
fn resume_recovers_an_enabled_plan_without_replaying_the_first_page() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let _stop = Cleanup(root);
    fs::write(root.join("AGENTS.md"), "Require owner review.")?;
    fs::write(root.join("CLAUDE.md"), "Verify deployment.")?;
    let initial = read(
        root,
        &[
            "init",
            "--sources",
            "project,claude",
            "--scan-limit",
            "1",
            "--seconds",
            "1",
        ],
    );
    assert_eq!(initial["counts"]["live_records"], 1);
    // A killed worker leaves its enabled flag, stale PID and last committed cursor.
    let db = rusqlite::Connection::open(root.join("db.sqlite"))?;
    db.execute("UPDATE maintenance_plan SET enabled=1,worker=123456", [])?;
    drop(db);
    let mut child = Command::new(env!("CARGO_BIN_EXE_memora"))
        .current_dir(root)
        .args([
            "--db",
            "db.sqlite",
            "--project",
            ".",
            "--home",
            ".",
            "daemon",
            "resume",
        ])
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut recovered = false;
    while Instant::now() < deadline && child.try_wait()?.is_none() {
        if read(root, &["status"])["counts"]["live_records"] == 2 {
            recovered = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    read(root, &["daemon", "stop"]);
    assert!(child.wait()?.success());
    assert!(recovered);
    assert_eq!(read(root, &["daemon", "resume"])["running"], false);
    Ok(())
}

#[test]
fn a_bad_source_yields_to_later_pages_and_is_retried() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::write(root.join("CLAUDE.md"), [0xff, 0xfe])?;
    fs::write(root.join("AGENTS.md"), "Always verify deployment.")?;
    assert!(
        !run(
            root,
            &["init", "--sources", "claude,project", "--scan-limit", "1"]
        )
        .status
        .success()
    );
    let failed = read(root, &["status"]);
    assert_eq!(failed["maintenance"]["result"]["next"]["scan"], 1);
    assert!(failed["maintenance"]["last_success"].is_null());
    assert_eq!(read(root, &["daemon", "once"])["counts"]["live_records"], 1);
    assert!(!run(root, &["daemon", "once"]).status.success());
    fs::write(root.join("CLAUDE.md"), "Run local tests.")?;
    read(root, &["daemon", "once"]);
    let fixed = read(root, &["daemon", "once"]);
    assert_eq!(fixed["counts"]["live_records"], 2);
    assert!(fixed["maintenance"]["last_error"].is_null());
    Ok(())
}
