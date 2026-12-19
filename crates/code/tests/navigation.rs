use anyhow::Result;
use memora_code::{CodeIndex, NavigationOptions, NavigationSession};
use rusqlite::Connection;
use std::{fs, process::Command};

fn repo(files: &[(&str, &str)]) -> Result<tempfile::TempDir> {
    let tmp = tempfile::tempdir()?;
    for (name, src) in files {
        fs::write(tmp.path().join(name), src)?;
    }
    for args in [&["init", "-q"][..], &["add", "-f", "."]] {
        assert!(
            Command::new("git")
                .current_dir(tmp.path())
                .args(args)
                .status()?
                .success()
        );
    }
    Ok(tmp)
}
fn opts() -> NavigationOptions {
    NavigationOptions {
        semantic: false,
        ..Default::default()
    }
}

#[test]
fn scoped_utf8_read_and_invalidation() -> Result<()> {
    let tmp = repo(&[(
        "lib.rs",
        "fn refund() { println!(\"还款\"); }\nfn other() {}",
    )])?;
    let db = Connection::open_in_memory()?;
    let path = tmp.path().canonicalize()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    index().refresh()?;
    let mut session = NavigationSession::default();
    let nav = session.navigate(
        index(),
        "refund",
        NavigationOptions {
            inspect: vec!["lib.rs".into(), "untracked.rs".into()],
            ..opts()
        },
    )?;
    let value = serde_json::to_value(&nav)?;
    assert_eq!(value["diagnostics"][0]["stage"], "navigation");
    assert_eq!(value["diagnostics"][0]["best_symbol_rank"], 1);
    assert_eq!(
        value["diagnostics"][1]["stage"],
        "not_visible_or_unsupported"
    );
    let entry = &nav.entries[0];
    assert!(entry.excerpt.is_empty() && !entry.outline.is_empty());
    let mut body = String::new();
    let mut cursor = Some(0);
    while let Some(i) = cursor {
        let slice = session.read(&index(), &entry.handle, i, 4)?;
        body += &slice.text;
        cursor = slice.next_offset;
    }
    assert!(body.contains("还款"));
    assert!(
        NavigationSession::default()
            .read(&index(), &entry.handle, 0, 512)
            .is_err()
    );
    let other = repo(&[("lib.rs", "fn refund() {}")])?;
    assert!(
        session
            .read(
                &CodeIndex::new(&db, other.path().canonicalize()?.to_str().unwrap()),
                &entry.handle,
                0,
                512
            )
            .is_err()
    );
    fs::write(path.join(".gitignore"), "lib.rs\n")?;
    assert!(session.read(&index(), &entry.handle, 0, 512).is_err());
    fs::remove_file(path.join(".gitignore"))?;
    fs::write(path.join("lib.rs"), "fn refund() { changed(); }")?;
    assert!(session.read(&index(), &entry.handle, 0, 512).is_err());
    Ok(())
}

#[test]
fn text_only_is_bounded_and_rechecks_visibility() -> Result<()> {
    let tmp = repo(&[
        ("package.json", "{ \"app\": \"refund_widget\" }"),
        ("form.html", "<form>refund_widget</form>"),
        ("unsafe.json", "{\"password\":\"refund_widget\"}"),
        ("Makefile", "build: refund_widget"),
        ("blocked.html", "refund_widget"),
        (".gitignore", "blocked.html"),
    ])?;
    let db = Connection::open_in_memory()?;
    let path = tmp.path().canonicalize()?;
    fs::write(path.join("untracked.json"), "refund_widget")?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    let mut session = NavigationSession::default();
    let nav = session.navigate(
        index(),
        "refund_widget",
        NavigationOptions {
            excerpt_bytes: 50,
            ..opts()
        },
    )?;
    let names = nav
        .entries
        .iter()
        .map(|e| e.path.as_str())
        .collect::<Vec<_>>();
    assert_eq!(names, ["Makefile", "form.html", "package.json"]);
    assert!(nav.entries.iter().map(|e| e.excerpt.len()).sum::<usize>() <= 50);
    let narrow = session.navigate(
        index(),
        "refund_widget",
        NavigationOptions {
            budget_bytes: 512,
            excerpt_bytes: 500,
            ..opts()
        },
    )?;
    assert!(serde_json::to_vec(&narrow)?.len() <= 512 && narrow.omitted > 0);
    assert!(
        session
            .navigate(
                index(),
                "refund_widget",
                NavigationOptions {
                    supplement: false,
                    ..opts()
                }
            )?
            .entries
            .is_empty()
    );
    assert!(session.navigate(index(), "password=xyz", opts()).is_err());
    Ok(())
}

#[test]
fn graph_supplement_reaches_a_missing_callee_without_changing_first_hit() -> Result<()> {
    let tmp = repo(&[
        (
            "lib.rs",
            "mod ledger;\nfn issue_credit() { ledger::persist(); }",
        ),
        ("ledger.rs", "pub fn persist() {}"),
    ])?;
    let db = Connection::open_in_memory()?;
    let path = tmp.path().canonicalize()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap()).with_expansion(false);
    index().refresh()?;
    let mut session = NavigationSession::default();
    let base = session.navigate(
        index(),
        "issue_credit",
        NavigationOptions {
            supplement: false,
            ..opts()
        },
    )?;
    let nav = session.navigate(index(), "issue_credit", opts())?;
    assert_eq!(base.entries[0].path, nav.entries[0].path);
    assert!(
        nav.entries
            .iter()
            .any(|e| e.path == "ledger.rs" && e.via.starts_with("CALLS")),
        "{}",
        serde_json::to_string(&nav)?
    );
    Ok(())
}

#[test]
fn outlines_and_diagnostics_do_not_change_ranking() -> Result<()> {
    let tmp = repo(&[
        (
            "notify.py",
            "def send_notice(recipient):\n    return recipient\n",
        ),
        (
            "notify.ts",
            "export function send_notice(recipient: string) { return recipient; }",
        ),
        (
            "notify.go",
            "package notify\nfunc send_notice(recipient string) string { return recipient }",
        ),
        (
            "notify.rs",
            "fn send_notice(recipient: String) -> String { recipient }",
        ),
    ])?;
    let path = tmp.path().canonicalize()?;
    let db = Connection::open_in_memory()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    index().refresh()?;
    let mut session = NavigationSession::default();
    let first = session.navigate(index(), "send_notice", opts())?;
    assert_eq!(first.entries.len(), 4);
    for e in &first.entries {
        let outline = serde_json::to_string(&e.outline)?;
        assert!(outline.contains("recipient"), "{outline}");
    }
    let trace = session.navigate(
        index(),
        "send_notice",
        NavigationOptions {
            inspect: vec!["notify.go".into(), "notify.py".into()],
            ..opts()
        },
    )?;
    assert_eq!(
        serde_json::to_value(&first.entries)?,
        serde_json::to_value(&trace.entries)?
    );
    let small = session.navigate(
        index(),
        "send_notice",
        NavigationOptions {
            budget_bytes: 512,
            inspect: vec![
                "notify.go".into(),
                "notify.py".into(),
                "notify.ts".into(),
                "notify.rs".into(),
            ],
            ..opts()
        },
    )?;
    assert!(serde_json::to_string(&small.diagnostics)?.contains("\"budget\""));
    Ok(())
}

#[test]
fn bounded_scan_prioritizes_named_files_and_rejects_symlinks() -> Result<()> {
    let tmp = repo(&[("Makefile", "all: ship_artifact")])?;
    let path = tmp.path().canonicalize()?;
    for i in 0..40 {
        fs::write(path.join(format!("data{i}.json")), "{\"ship_artifact\":1}")?;
    }
    fs::write(path.join("widget.html"), "<a>ship_artifact</a>")?;
    assert!(
        Command::new("git")
            .current_dir(&path)
            .args(["add", "."])
            .status()?
            .success()
    );
    let db = Connection::open_in_memory()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    let mut session = NavigationSession::default();
    let nav = session.navigate(index(), "widget.html", opts())?;
    assert_eq!(nav.entries[0].path, "widget.html");
    assert_eq!(nav.scanned_text_files, 32);
    assert!(nav.text_scan_limited);
    #[cfg(unix)]
    {
        fs::remove_file(path.join("widget.html"))?;
        std::os::unix::fs::symlink(path.join("Makefile"), path.join("widget.html"))?;
        assert!(
            session
                .read(&index(), &nav.entries[0].handle, 0, 4096)
                .is_err()
        );
        assert!(
            session
                .navigate(index(), "widget.html", opts())?
                .entries
                .iter()
                .all(|e| e.path != "widget.html")
        );
    }
    Ok(())
}

#[test]
fn a_single_file_can_use_spare_outline_budget() -> Result<()> {
    let tmp = repo(&[(
        "billing.ts",
        "export function issueCredit() {}\nexport function refund() {}\nexport function charge() {}\nexport function cancel() {}\nexport function settle() {}\nexport function verify() {}",
    )])?;
    let path = tmp.path().canonicalize()?;
    let db = Connection::open_in_memory()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    index().refresh()?;
    let nav = NavigationSession::default().navigate(
        index(),
        "issueCredit",
        NavigationOptions {
            limit: 24,
            budget_bytes: 2048,
            ..opts()
        },
    )?;
    assert_eq!(nav.entries.len(), 1);
    assert_eq!(nav.entries[0].outline.len(), 6);
    assert!(serde_json::to_vec(&nav)?.len() <= 2048);
    Ok(())
}
