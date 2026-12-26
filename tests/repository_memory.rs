use anyhow::Result;
use memora::{CodeLocus, ContextRequest, Kind, MemoraService, Proposal, Review};
use std::{fs, path::Path, process::Command};

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

fn proposal(text: &str) -> Proposal {
    Proposal {
        kind: Kind::Constraint,
        content: text.into(),
        topic: None,
        valid_until: None,
        replaces: None,
    }
}

#[test]
fn linked_worktrees_share_only_opted_in_reviewed_rules() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let main = root.join("main");
    let linked = root.join("other tree");
    let db = root.join("memory.sqlite");
    git(root, &["init", "-q", "main"]);
    fs::write(main.join("pay.rs"), "fn charge() {}\n")?;
    git(&main, &["add", "."]);
    git(&main, &["commit", "-qm", "payment"]);
    git(
        &main,
        &["remote", "add", "origin", "https://example.invalid/billing"],
    );
    git(
        &main,
        &["worktree", "add", "-q", "--detach", "../other tree", "HEAD"],
    );
    let mut a = MemoraService::open(&db, &main)?;
    let mut b = MemoraService::open(&db, &linked)?;
    let q = ContextRequest::new("payment", 4096);
    let private = a.propose("local", proposal("payment private instructions"), 1)?;
    a.review(private, Review::Approve, "local", 2)?;
    let shared = a.propose_with_scope(
        "local",
        proposal("payment retry policy for pay.rs"),
        3,
        true,
    )?;
    assert!(b.recall(&q, 4)?.selected.is_empty());
    assert!(b.explain(shared, 4).is_err());
    a.review(shared, Review::Approve, "local", 5)?;
    assert_eq!(b.recall(&q, 6)?.selected, [shared]);
    assert!(
        b.hook_pre_edit(r#"{"file":"pay.rs"}"#, 6)
            .text
            .contains("payment retry")
    );
    let view = b.explain(shared, 6)?;
    assert_eq!(view.scope, "repository");
    assert!(view.observations.is_empty() && view.audit.is_empty() && view.evidence.is_empty());
    #[cfg(feature = "web")]
    {
        use memora::runtime::{Command as Action, Workbench};
        let mut receiver = Workbench::open(db.clone(), root.into(), Some(linked.clone()))?;
        let mut owner = Workbench::open(db.clone(), root.into(), Some(main.clone()))?;
        let pin = |pinned| Action::Pin { id: shared, pinned };
        let feedback = |value| Action::Feedback { id: shared, value };
        owner.dispatch(pin(true), None, 6)?;
        owner.dispatch(feedback(1), None, 6)?;
        assert!(receiver.dispatch(pin(false), None, 6).is_err());
        assert!(receiver.dispatch(feedback(-1), None, 6).is_err());
        let saved: i64 = a.connection().query_row(
            "SELECT feedback FROM recall_hint JOIN personal_pin USING(memory_id) WHERE memory_id=?",
            [shared],
            |r| r.get(0),
        )?;
        assert_eq!(saved, 1);
    }
    assert!(b.review(shared, Review::Revoke, "local", 6).is_err());
    assert!(b.explain(private, 6).is_err());
    assert!(b.search(Some("payment"), None, 20, 6)?.is_empty());
    let reverse = b.propose_with_scope("local", proposal("payment from linked"), 7, true)?;
    b.review(reverse, Review::Approve, "local", 8)?;
    assert!(a.recall(&q, 9)?.selected.contains(&reverse));
    let unrelated = root.join("other");
    git(root, &["init", "-q", "other"]);
    git(
        &unrelated,
        &["remote", "add", "origin", "https://example.invalid/billing"],
    );
    assert!(
        MemoraService::open(&db, &unrelated)?
            .recall(&q, 9)?
            .selected
            .is_empty()
    );
    let spoof = root.join("spoof");
    fs::create_dir(&spoof)?;
    fs::copy(linked.join(".git"), spoof.join(".git"))?;
    assert!(
        MemoraService::open(&db, &spoof)?
            .recall(&q, 9)?
            .selected
            .is_empty()
    );

    a.bind_locus(
        shared,
        &CodeLocus {
            path: "pay.rs".into(),
            ..Default::default()
        },
    )?;
    let current = b.recall(&q, 10)?;
    assert!(
        current.selected.contains(&shared),
        "{current:?}, {:?}, {:?}",
        a.loci(shared)?,
        b.explain(shared, 10)?
    );
    fs::write(linked.join("pay.rs"), "fn charge() { panic!() }\n")?;
    let changed = b.recall(&q, 11)?;
    assert!(!changed.selected.contains(&shared));
    assert!(changed.withheld.contains(&shared));
    assert!(a.recall(&q, 11)?.selected.contains(&shared));
    git(&linked, &["restore", "pay.rs"]);
    assert!(b.recall(&q, 12)?.selected.contains(&shared));
    a.review(shared, Review::Revoke, "local", 13)?;
    assert!(!b.recall(&q, 14)?.selected.contains(&shared));
    assert!(b.explain(shared, 14).is_err());
    Ok(())
}

#[test]
fn no_repository_does_not_silently_downgrade_scope() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = MemoraService::open(":memory:", dir.path())?;
    assert!(
        store
            .propose_with_scope("local", proposal("deploy safely"), 1, true)
            .is_err()
    );
    assert!(store.search(None, None, 10, 2)?.is_empty());
    Ok(())
}
