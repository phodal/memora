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

#[test]
fn shared_topic_links_a_short_exception_without_matching_words() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let a = repo(tmp.path())?;
    let b = tmp.path().join("linked");
    git(&a, &["worktree", "add", "--detach", "../linked", "HEAD"]);
    for (dir, rule) in [
        (&a, "支付重试沿用原幂等键"),
        (&b, "只有原订单已撤销时才生成新键"),
    ] {
        let id = read(
            dir,
            &[
                "store",
                rule,
                "--scope",
                "repository",
                "--kind",
                "constraint",
                "--topic",
                "billing.retry",
            ],
        )
        .to_string();
        if dir == &b {
            assert_eq!(
                read(dir, &["reconcile", "--pending", &id])["matches"][0]["relation"],
                "condition_change"
            );
        }
        read(dir, &["review", &id, "approve"]);
    }
    for dir in [&a, &b] {
        let pairs = read(dir, &["reconcile"]);
        assert_eq!(pairs[0]["relation"], "condition_change", "{pairs}");
        let report = read(
            dir,
            &["reconcile", "--inspect", &pairs[0]["id"].to_string()],
        );
        let peer = if dir == &a { 1 } else { 0 };
        assert_eq!(report["records"][peer]["references"], serde_json::json!([]));
        assert_eq!(
            report["records"][peer]["verification"]["state"],
            "repository_approved"
        );
        let local = if dir == &a { 1 } else { 2 };
        let result = read(dir, &["recall", "支付重试 原订单"]);
        assert_eq!(result["selected"], serde_json::json!([local]));
    }
    Ok(())
}

#[test]
fn private_topic_override_remains_local_during_comparison() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let a = repo(tmp.path())?;
    let b = tmp.path().join("linked");
    git(&a, &["worktree", "add", "--detach", "../linked", "HEAD"]);
    for (dir, scope, rule) in [
        (
            &a,
            "repository",
            "Keep the original token on callback retries.",
        ),
        (&b, "worktree", "Use a fresh token on callback retries."),
    ] {
        let id = read(
            dir,
            &[
                "store",
                rule,
                "--scope",
                scope,
                "--kind",
                "constraint",
                "--topic",
                "callback.retry",
            ],
        );
        read(dir, &["review", &id.to_string(), "approve"]);
    }
    for (dir, local) in [(&a, 1), (&b, 2)] {
        read(dir, &["lifecycle", "sweep"]);
        assert_eq!(read(dir, &["reconcile"]), serde_json::json!([]));
        assert_eq!(
            read(dir, &["recall", "callback retries"])["selected"],
            serde_json::json!([local])
        );
    }
    Ok(())
}
