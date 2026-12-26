#![cfg(feature = "cli")]
mod continuous;
use anyhow::Result;
use continuous::*;

#[test]
fn repository_conflicts_have_one_pair_and_no_actionable_text() -> Result<()> {
    for split in [false, true] {
        let tmp = tempfile::tempdir()?;
        let a = repo(tmp.path())?;
        let b = tmp.path().join("linked");
        git(&a, &["worktree", "add", "--detach", "../linked", "HEAD"]);
        let writer = if split { &b } else { &a };
        let add = |dir: &std::path::Path, text: &str| {
            read(
                dir,
                &[
                    "store",
                    text,
                    "--scope",
                    "repository",
                    "--kind",
                    "constraint",
                ],
            )
            .to_string()
        };
        let left = add(
            &a,
            "In pay.rs preserve the idempotency key on payment retries.",
        );
        read(&a, &["review", &left, "approve"]);
        let right = add(
            writer,
            "In pay.rs generate a new idempotency key on payment retries.",
        );
        assert_eq!(
            read(writer, &["reconcile", "--pending", &right])["matches"][0]["relation"],
            "possible_conflict"
        );
        read(writer, &["review", &right, "approve"]);
        for dir in [&a, &b] {
            read(dir, &["lifecycle", "sweep"]);
            let pairs = read(dir, &["reconcile"]);
            assert_eq!(pairs.as_array().unwrap().len(), 1);
            for out in [
                read(dir, &["recall", "payment retries"]),
                read(dir, &["context-pack", "payment retries"]),
                read(
                    dir,
                    &[
                        "task-context",
                        "payment retries",
                        "--sources",
                        "approved_memory",
                        "--lexical",
                    ],
                ),
            ] {
                let text = out.to_string();
                assert!(
                    !text.contains("preserve the") && !text.contains("generate a new"),
                    "{text}"
                );
                assert!(
                    text.contains("conflict") && text.contains("#1") && text.contains("#2"),
                    "{text}"
                );
            }
        }
        read(writer, &["review", &right, "revoke"]);
        assert!(
            read(&a, &["recall", "payment retries"])["text"]
                .as_str()
                .unwrap()
                .contains("preserve")
        );
    }
    Ok(())
}
