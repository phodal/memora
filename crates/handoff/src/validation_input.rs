//! Historical check receipts are caller reports. The input comparison only
//! describes Git source and never upgrades a reported result to a live pass.

use crate::git::{
    literal_tree_entries, local_checkout_head as checkout_head, local_git_output as git_output,
    local_read_head as read_head, regular_tree_entry,
};
use crate::validate;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HistoricalValidation {
    pub name: String,
    pub reported_outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_paths: Vec<String>,
}

impl HistoricalValidation {
    pub(crate) fn validate(&self) -> Result<()> {
        validate::text(&self.name, "verification name", 160, true)?;
        ensure!(
            matches!(
                self.reported_outcome.as_str(),
                "passed" | "failed" | "inconclusive"
            ),
            "reported verification outcome must be passed, failed, or inconclusive"
        );
        if let Some(reference) = &self.execution_ref {
            validate::optional_text(Some(reference), "execution ref", 256)?;
            crate::domain::reject_path_like(reference, "execution ref")?;
        }
        if let Some(commit) = &self.source_commit {
            validate::git_object_id(Some(commit), "verification source commit")?;
            ensure!(
                matches!(commit.len(), 40 | 64) && self.execution_ref.is_some(),
                "verification source commit requires a full object id and execution ref"
            );
        }
        ensure!(
            self.input_paths.is_empty() || self.source_commit.is_some(),
            "verification input paths require a source commit"
        );
        // Match the existing context file-anchor allowance.
        validate::items(&self.input_paths, "verification input paths", 20)?;
        let mut seen = BTreeSet::new();
        for path in &self.input_paths {
            validate::project_relative_path(path)?;
            ensure!(
                !path.chars().any(char::is_control)
                    && path
                        .split('/')
                        .all(|part| !matches!(part, "" | "." | ".." | ".git"))
                    && seen.insert(path),
                "verification input paths must be distinct normalized file paths"
            );
        }
        Ok(())
    }

    /// Store the report with a fixed provenance marker. Old verification
    /// placeholders and completion results are not interpreted as these reports.
    pub fn pack_value(&self) -> Value {
        json!({"reported_at_handoff": self})
    }

    pub fn from_pack(value: &Value) -> Option<Self> {
        let receipt: Self =
            serde_json::from_value(value.get("reported_at_handoff")?.clone()).ok()?;
        receipt.validate().ok()?;
        Some(receipt)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValidationSourceState {
    Unbound,
    Unavailable,
    CommittedInputsChanged,
    WorkingTreeChanged,
    MatchingCommittedInputs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationSourceComparison {
    /// Zero-based index into the sealed verification section.
    pub index: usize,
    pub source_state: ValidationSourceState,
}

pub fn compare_validation_sources(
    repo: &Path,
    values: &[Value],
) -> Vec<ValidationSourceComparison> {
    let mut head = None;
    let mut resolved_commits = BTreeMap::new();
    let mut compared = BTreeMap::new();
    let mut comparison: Vec<_> = values
        .iter()
        .enumerate()
        .filter_map(|(index, value)| {
            let receipt = HistoricalValidation::from_pack(value)?;
            let mut paths = receipt.input_paths;
            paths.sort_unstable();
            let key = (
                receipt
                    .source_commit
                    .map(|commit| commit.to_ascii_lowercase()),
                paths,
            );
            let source_state = *compared.entry(key).or_insert_with_key(|(source, paths)| {
                let Some(source) = source else {
                    return ValidationSourceState::Unbound;
                };
                let Some(head) = head.get_or_insert_with(|| checkout_head(repo)) else {
                    return ValidationSourceState::Unavailable;
                };
                let resolved = resolved_commits
                    .entry(source.clone())
                    .or_insert_with(|| is_commit(repo, source));
                if *resolved {
                    compare_inputs(repo, source, head, paths)
                } else {
                    ValidationSourceState::Unavailable
                }
            });
            Some(ValidationSourceComparison {
                index,
                source_state,
            })
        })
        .collect();
    // All comparisons in a reply refer to the same checkout. A concurrent
    // checkout makes their current-source states unavailable.
    if let Some(Some(head)) = head
        && read_head(repo).as_deref() != Some(head.as_str())
    {
        for item in &mut comparison {
            if item.source_state != ValidationSourceState::Unbound {
                item.source_state = ValidationSourceState::Unavailable;
            }
        }
    }
    comparison
}

fn is_commit(repo: &Path, source: &str) -> bool {
    let resolved = git_output(
        repo,
        &["rev-parse", "--verify", &format!("{source}^{{commit}}")],
    );
    resolved
        .as_deref()
        .and_then(|output| output.strip_suffix(b"\n"))
        == Some(source.as_bytes())
}

fn compare_inputs(
    repo: &Path,
    source: &str,
    head: &str,
    paths: &[String],
) -> ValidationSourceState {
    use ValidationSourceState::*;
    let result = (|| {
        let (same, expected) = if paths.is_empty() {
            (tree(repo, source)? == tree(repo, head)?, None)
        } else {
            let expected = file_entries(repo, source, paths)?;
            (git_entries(repo, head, paths)? == expected, Some(expected))
        };
        let outcome = if !same {
            CommittedInputsChanged
        } else {
            let mut status = vec![
                "--literal-pathspecs",
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=normal",
                "--ignore-submodules=none",
                "--no-renames",
                "--",
            ];
            status.extend(paths.iter().map(String::as_str));
            if git_output(repo, &status)?.is_empty() {
                let mut indexed = vec!["--literal-pathspecs", "ls-files", "-v", "-z", "--"];
                indexed.extend(paths.iter().map(String::as_str));
                // Git status can hide edits at these index entries.
                if git_output(repo, &indexed)?
                    .split(|&byte| byte == 0)
                    .any(|entry| {
                        entry
                            .first()
                            .is_some_and(|flag| *flag == b'S' || flag.is_ascii_lowercase())
                    })
                {
                    return None;
                }
                // Git can consider a checkout clean after applying a text
                // conversion or a smudge filter. Explicitly declared inputs
                // are read by the check as worktree bytes, so compare them
                // without applying repository filters.
                if let Some(expected) = expected
                    && !worktree_blobs_match(repo, paths, &expected)?
                {
                    WorkingTreeChanged
                } else {
                    // This does not compare ignored files, check configuration
                    // or dependencies outside scope, or rerun the check.
                    MatchingCommittedInputs
                }
            } else {
                WorkingTreeChanged
            }
        };
        Some(outcome)
    })();
    result.unwrap_or(Unavailable)
}

fn worktree_blobs_match(repo: &Path, paths: &[String], entries: &[u8]) -> Option<bool> {
    let root = repo.canonicalize().ok()?;
    let mut expected = BTreeMap::new();
    for entry in entries
        .split(|&byte| byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        let (path, oid) = regular_tree_entry(entry)?;
        expected.insert(path, oid);
    }
    let mut args = vec!["hash-object", "--no-filters", "--"];
    for path in paths {
        let absolute = root.join(path);
        if !absolute.symlink_metadata().ok()?.is_file() || absolute.canonicalize().ok()? != absolute
        {
            return None;
        }
        args.push(path);
    }
    let output = git_output(repo, &args)?;
    let actual: Vec<_> = std::str::from_utf8(&output).ok()?.lines().collect();
    if actual.len() != paths.len() {
        return None;
    }
    Some(
        paths
            .iter()
            .zip(actual)
            .all(|(path, oid)| expected.get(path.as_str()) == Some(&oid)),
    )
}

fn tree(repo: &Path, commit: &str) -> Option<Vec<u8>> {
    git_output(
        repo,
        &["rev-parse", "--verify", &format!("{commit}^{{tree}}")],
    )
}

fn git_entries(repo: &Path, commit: &str, paths: &[String]) -> Option<Vec<u8>> {
    literal_tree_entries(repo, commit, paths.iter().map(String::as_str))
}

fn file_entries(repo: &Path, commit: &str, paths: &[String]) -> Option<Vec<u8>> {
    let entries = git_entries(repo, commit, paths)?;
    let mut seen = BTreeSet::new();
    for entry in entries
        .split(|&byte| byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        let (path, _) = regular_tree_entry(entry)?;
        if !paths.iter().any(|requested| requested == path) {
            return None;
        }
        seen.insert(path);
    }
    (seen.len() == paths.len()).then_some(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::git;
    use std::fs;
    use tempfile::TempDir;

    fn compare(repo: &Path, source: Option<&str>, paths: &[String]) -> ValidationSourceState {
        compare_validation_sources(
            repo,
            &[HistoricalValidation {
                name: "Source test".into(),
                reported_outcome: "passed".into(),
                execution_ref: source.map(|_| "run-042".into()),
                source_commit: source.map(str::to_owned),
                input_paths: paths.to_vec(),
            }
            .pack_value()],
        )[0]
        .source_state
    }

    fn run(repo: &Path, args: &[&str]) -> String {
        let result = git(repo)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap().trim().into()
    }

    fn fixture() -> (TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        run(repo, &["init", "-q", "-b", "main"]);
        fs::create_dir(repo.join("src")).unwrap();
        fs::write(repo.join("src/check[1]"), "version one\n").unwrap();
        fs::write(repo.join("src/check1"), "unrelated\n").unwrap();
        run(repo, &["add", "-A"]);
        run(repo, &["commit", "-qm", "Initial source"]);
        let head = run(repo, &["rev-parse", "HEAD"]);
        (dir, head)
    }

    #[test]
    fn compares_literal_input_entries_across_worktree_and_history() {
        use ValidationSourceState::*;
        let (dir, head) = fixture();
        let repo = dir.path();
        let path = "src/check[1]";
        let scoped = || compare(repo, Some(&head), &[path.into()]);
        let tree = || compare(repo, Some(&head), &[]);
        assert_eq!(scoped(), MatchingCommittedInputs);
        assert_eq!(tree(), MatchingCommittedInputs);
        assert_eq!(compare(&repo.join("src"), Some(&head), &[]), Unavailable);

        fs::write(repo.join("src/check1"), "unrelated edit\n").unwrap();
        assert_eq!(scoped(), MatchingCommittedInputs);
        assert_eq!(tree(), WorkingTreeChanged);
        run(repo, &["commit", "-qam", "Unrelated edit"]);
        assert_eq!(scoped(), MatchingCommittedInputs);
        assert_eq!(tree(), CommittedInputsChanged);

        fs::write(repo.join(path), "uncommitted edit\n").unwrap();
        assert_eq!(scoped(), WorkingTreeChanged);
        run(repo, &["--literal-pathspecs", "add", "--", path]);
        assert_eq!(scoped(), WorkingTreeChanged);
        run(
            repo,
            &[
                "--literal-pathspecs",
                "restore",
                "--source=HEAD",
                "--staged",
                "--worktree",
                "--",
                path,
            ],
        );
        run(repo, &["update-index", "--assume-unchanged", "--", path]);
        fs::write(repo.join(path), "edit hidden from Git status\n").unwrap();
        assert_eq!(scoped(), Unavailable);
        run(repo, &["update-index", "--no-assume-unchanged", "--", path]);
        run(repo, &["--literal-pathspecs", "restore", "--", path]);
        run(
            repo,
            &[
                "--literal-pathspecs",
                "update-index",
                "--chmod=+x",
                "--",
                path,
            ],
        );
        assert_eq!(scoped(), WorkingTreeChanged);
        run(repo, &["commit", "-qm", "Change executable bit"]);
        assert_eq!(scoped(), CommittedInputsChanged);

        run(repo, &["reset", "--hard", &head]);
        run(
            repo,
            &["--literal-pathspecs", "mv", "--", path, "src/renamed"],
        );
        run(repo, &["commit", "-qm", "Rename input"]);
        assert_eq!(scoped(), CommittedInputsChanged);
        run(repo, &["reset", "--hard", &head]);
        run(repo, &["--literal-pathspecs", "rm", "--", path]);
        run(repo, &["commit", "-qm", "Delete input"]);
        assert_eq!(scoped(), CommittedInputsChanged);
    }

    #[test]
    fn compares_raw_declared_inputs_even_when_git_normalizes_a_clean_checkout() {
        use ValidationSourceState::*;
        let (dir, head) = fixture();
        let repo = dir.path();
        let path = "src/check[1]";
        run(repo, &["config", "core.autocrlf", "true"]);
        fs::remove_file(repo.join(path)).unwrap();
        run(
            repo,
            &["--literal-pathspecs", "checkout", "HEAD", "--", path],
        );
        assert_eq!(fs::read(repo.join(path)).unwrap(), b"version one\r\n");
        assert_eq!(run(repo, &["status", "--porcelain"]), "");
        assert_eq!(
            compare(repo, Some(&head), &[path.into()]),
            WorkingTreeChanged
        );
        assert_eq!(
            compare(repo, Some(&head), &["src/check1".into()]),
            MatchingCommittedInputs
        );
        // An unscoped report still compares committed trees and Git status.
        assert_eq!(compare(repo, Some(&head), &[]), MatchingCommittedInputs);
        run(repo, &["config", "core.autocrlf", "false"]);
        fs::remove_file(repo.join(path)).unwrap();
        run(
            repo,
            &["--literal-pathspecs", "checkout", "HEAD", "--", path],
        );
        assert_eq!(fs::read(repo.join(path)).unwrap(), b"version one\n");
        assert_eq!(
            compare(repo, Some(&head), &[path.into()]),
            MatchingCommittedInputs
        );
    }

    #[test]
    fn requires_a_resolvable_commit_and_regular_declared_inputs() {
        use ValidationSourceState::*;
        let (dir, head) = fixture();
        let repo = dir.path();
        assert_eq!(compare(repo, None, &[]), Unbound);
        assert_eq!(compare(repo, Some(&"1".repeat(40)), &[]), Unavailable);
        let blob = run(repo, &["rev-parse", "HEAD:src/check1"]);
        assert_eq!(compare(repo, Some(&blob), &[]), Unavailable);
        for path in ["src", "missing"] {
            assert_eq!(compare(repo, Some(&head), &[path.into()]), Unavailable);
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("src/check1", repo.join("link")).unwrap();
            run(repo, &["add", "link"]);
            run(repo, &["commit", "-qm", "Track symbolic link"]);
            let source = run(repo, &["rev-parse", "HEAD"]);
            assert_eq!(compare(repo, Some(&source), &["link".into()]), Unavailable);
        }
    }

    #[test]
    fn rejects_path_and_reference_inputs_that_lack_a_stable_binding() {
        let mut receipt = HistoricalValidation {
            name: "Smoke check".into(),
            reported_outcome: "passed".into(),
            execution_ref: None,
            source_commit: Some("a".repeat(40)),
            input_paths: Vec::new(),
        };
        assert!(receipt.validate().is_err());
        receipt.execution_ref = Some("../runner".into());
        assert!(receipt.validate().is_err());
        receipt.execution_ref = Some("run-042".into());
        for path in [
            "../source",
            "/source",
            "x/./source",
            "x//source",
            "x/.git/source",
        ] {
            receipt.input_paths = vec![path.into()];
            assert!(receipt.validate().is_err(), "{path}");
        }
        receipt.input_paths = vec!["src/check[1]".into(); 2];
        assert!(receipt.validate().is_err());
        receipt.input_paths.pop();
        assert_eq!(
            HistoricalValidation::from_pack(&receipt.pack_value()),
            Some(receipt)
        );
    }
}
