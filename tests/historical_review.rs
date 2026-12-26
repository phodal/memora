#![cfg(feature = "cli")]
mod continuous;
use anyhow::Result;
use continuous::*;
use serde_json::json;
use std::{fs, path::Path};
fn approve(root: &Path, claim: &str) -> String {
    let id = read(root, &["store", claim]).to_string();
    read(root, &["review", &id, "approve"]);
    id
}
#[test]
fn clean_tree_and_uncommitted_edits_are_both_checked_against_reviewed_claims() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = repo(tmp.path())?;
    let review = ["review", "--against-memory"];
    let id = read(
        &root,
        &["store", "In pay.rs preserve `state.key = original`"],
    )
    .to_string();
    assert_eq!(read(&root, &review)["history_examined"], 0);
    assert!(
        !run(&root, &["review", &id, "approve", "--against-memory"])
            .status
            .success()
    );
    read(&root, &["review", &id, "approve"]);
    git(&root, &["diff", "--exit-code", "HEAD"]);
    let report = read(&root, &review);
    let item = &report["findings"][0];
    assert_eq!(item["kind"], "value_changed", "{report}");
    assert_eq!(item["file"], "pay.rs");
    assert_eq!(item["line"], 3);
    assert_eq!(item["expected"], "state.key = original");
    assert!(item["current"].as_str().unwrap().contains("fresh()"));
    assert_eq!(item["evidence"]["id"].to_string(), id);
    assert_eq!(item["status"], "suspected");
    assert!(item["suggested_test"].is_string());
    let redacted = read(
        &root,
        &["review", "--against-memory", "original", "--location-only"],
    );
    assert_eq!(redacted["findings"][0]["line"], 3);
    assert!(!redacted.to_string().contains("original") && !redacted.to_string().contains("fresh"));
    fs::write(root.join("pay.rs"), "fn retry() { state.key = original; }")?;
    assert_eq!(read(&root, &review)["intact"], 1);
    fs::write(root.join("pay.rs"), "fn retry() { state.key = renamed; }")?;
    let renamed = read(&root, &review);
    assert_eq!(renamed["inconclusive"], 1);
    assert_eq!(renamed["findings"], json!([]));
    read(&root, &["review", &id, "revoke"]);
    assert_eq!(read(&root, &review)["history_examined"], 0);
    Ok(())
}

#[test]
fn missing_or_ambiguous_evidence_and_guards_are_distinct_from_deletions() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = repo(tmp.path())?;
    approve(
        &root,
        "In pay.rs require `if reversed { state.key = fresh(); }`",
    );
    approve(&root, "In pay.rs write `state.receipt = receipt`");
    approve(&root, "In missing.rs write `state.key = original`");
    approve(
        &root,
        "Compare pay.rs and refs.go for `state.key = original`",
    );
    let report = read(&root, &["review", "--against-memory"]);
    assert_eq!(report["findings"].as_array().unwrap().len(), 1, "{report}");
    assert_eq!(report["findings"][0]["kind"], "condition_changed");
    assert_eq!(report["inconclusive"], 3);
    let args = ["review", "--against-memory", "receipt", "--include-deleted"];
    let report = read(&root, &args);
    assert_eq!(report["findings"][0]["kind"], "missing_write", "{report}");
    assert_eq!(report["findings"][0]["line"], 5);
    fs::write(root.join("pay.rs"), "fn f() { // send(state.receipt);\n }")?;
    assert_eq!(read(&root, &args)["findings"], json!([]));
    fs::write(root.join("pay.rs"), "fn f() { send(state.receipt); ")?;
    assert_eq!(read(&root, &args)["findings"], json!([]));
    Ok(())
}

#[test]
fn raw_history_is_opt_in_bound_to_project_and_checked_for_withdrawal() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = repo(tmp.path())?.canonicalize()?;
    let file = root.join(".codex/sessions/one.jsonl");
    fs::create_dir_all(file.parent().unwrap())?;
    let header = json!({"type":"session_meta","payload":{"cwd":root}});
    let msg = json!({"type":"response_item","payload":{"role":"assistant","type":"message","content":[{"type":"output_text","text":"refs.go must use `baseRef + \"..HEAD\"` here."}]}});
    fs::write(&file, format!("{header}\n{msg}\n"))?;
    read(&root, &["scan"]);
    assert_eq!(
        read(&root, &["review", "--against-memory"])["history_examined"],
        0
    );
    let args = ["review", "--against-memory", "baseRef", "--sessions"];
    let report = read(&root, &args);
    let item = &report["findings"][0];
    assert_eq!(item["kind"], "operand_changed", "{report}");
    assert_eq!(item["evidence"]["reviewed"], false);
    let occurrence = item["evidence"]["occurrence"].to_string();
    assert_eq!(
        read(&root, &["session", &occurrence])["messages"][0]["role"],
        "assistant"
    );
    let other = tmp.path().join("other");
    fs::create_dir(&other)?;
    git(&other, &["init", "-q"]);
    assert_eq!(read(&other, &args)["history_examined"], 0);
    fs::remove_file(file)?;
    read(&root, &["scan"]);
    assert_eq!(read(&root, &args)["history_examined"], 0);
    Ok(())
}
