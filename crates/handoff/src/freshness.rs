use crate::git::{
    detect_branch, detect_head, dirty_paths, git_stdout, is_ancestor, resolve_commit,
};
use crate::model::Handoff;
use crate::validate;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FreshnessStatus {
    Aligned,
    Behind,
    Ahead,
    Diverged,
    Dirty,
    BranchMismatch,
    MissingCommit,
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct WorkspaceReport {
    pub status: FreshnessStatus,
    pub local_branch: Option<String>,
    pub local_head: Option<String>,
    pub expected_branch: Option<String>,
    pub expected_head: Option<String>,
    pub expected_base: Option<String>,
    pub dirty_files: Vec<String>,
    pub notes: Vec<String>,
    /// Net committed path changes when the current HEAD descends from the
    /// handoff HEAD in the expected branch. Separate from uncommitted edits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub committed_delta: Option<CommittedDelta>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CommittedDelta {
    pub paths: Vec<String>,
    pub omitted_paths: usize,
}

/// A current-revision line range for a path that changed after the handoff.
///
/// This is a locator for the successor's verification read. It carries no
/// source text and never upgrades a predecessor observation to a current fact.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CurrentSourceRange {
    pub path: String,
    pub start: u32,
    pub end: u32,
}

impl CurrentSourceRange {
    pub(crate) fn brief_line(&self) -> String {
        if self.start == self.end {
            format!("- {}:{}\n", self.path, self.start)
        } else {
            format!("- {}:{}-{}\n", self.path, self.start, self.end)
        }
    }
}

/// Locate added lines for the handoff's changed paths at the current HEAD.
///
/// Git's zero-context hunk headers provide stable coordinates without
/// copying source text into the handoff. Only added or modified files are
/// considered, and the result is bounded so a large change cannot consume the
/// resume budget.
pub fn current_source_ranges(
    repo: &Path,
    before: &str,
    after: &str,
    task_paths: &[String],
) -> Result<Vec<CurrentSourceRange>> {
    const MAX_RANGES: usize = 32;
    const MAX_RANGE_BYTES: usize = 1024;
    let mut ranges = Vec::new();
    let mut used_bytes = 0;
    for path in task_paths {
        let patch = git_stdout(
            repo,
            &[
                "-c",
                "core.quotePath=false",
                "--literal-pathspecs",
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--no-color",
                "--diff-filter=AM",
                "--unified=0",
                before,
                after,
                "--",
                path,
            ],
        )?;
        let text = String::from_utf8_lossy(&patch);
        let mut hunk_path = path.clone();
        let mut in_hunk = false;
        for line in text.lines() {
            if line.starts_with("diff --git ") {
                in_hunk = false;
                continue;
            }
            if !in_hunk && let Some(rest) = line.strip_prefix("+++ ") {
                if let Some(file) = diff_new_path(rest) {
                    hunk_path = file;
                }
                continue;
            }
            let Some(rest) = line.strip_prefix("@@ ") else {
                continue;
            };
            in_hunk = true;
            let Some((_, current)) = rest.split_once(" +") else {
                continue;
            };
            let Some(spec) = current.split_whitespace().next() else {
                continue;
            };
            let spec = spec.trim_start_matches('+');
            let (start, count) = spec.split_once(',').unwrap_or((spec, "1"));
            let Ok(start) = start.parse::<u32>() else {
                continue;
            };
            let Ok(count) = count.parse::<u32>() else {
                continue;
            };
            if start == 0 || count == 0 || hunk_path.ends_with('/') {
                continue;
            }
            let Some(end) = start.checked_add(count - 1) else {
                continue;
            };
            let cost = hunk_path.len() + 16;
            if used_bytes + cost > MAX_RANGE_BYTES {
                return Ok(ranges);
            }
            used_bytes += cost;
            ranges.push(CurrentSourceRange {
                path: hunk_path.clone(),
                start,
                end,
            });
            if ranges.len() >= MAX_RANGES {
                return Ok(ranges);
            }
        }
    }
    Ok(ranges)
}

fn diff_new_path(header: &str) -> Option<String> {
    let path = unquote_git_path(header)?;
    if path == "/dev/null" {
        return None;
    }
    Some(path.strip_prefix("b/").unwrap_or(path.as_str()).to_string())
}

fn unquote_git_path(raw: &str) -> Option<String> {
    let raw = raw.strip_suffix('\t').unwrap_or(raw);
    if !(raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2) {
        return Some(raw.to_string());
    }
    let inner = &raw.as_bytes()[1..raw.len() - 1];
    let mut out = Vec::with_capacity(inner.len());
    let mut i = 0;
    while i < inner.len() {
        if inner[i] != b'\\' {
            out.push(inner[i]);
            i += 1;
            continue;
        }
        i += 1;
        let esc = *inner.get(i)?;
        i += 1;
        match esc {
            b'\\' => out.push(b'\\'),
            b'"' => out.push(b'"'),
            b't' => out.push(b'\t'),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b'0'..=b'7' => {
                let mut value = u32::from(esc - b'0');
                for _ in 0..2 {
                    match inner.get(i) {
                        Some(digit @ b'0'..=b'7') => {
                            value = value * 8 + u32::from(digit - b'0');
                            i += 1;
                        }
                        _ => break,
                    }
                }
                out.push(u8::try_from(value).ok()?);
            }
            other => out.push(other),
        }
    }
    String::from_utf8(out).ok()
}

fn committed_delta(
    repo: &Path,
    before: &str,
    after: &str,
    task: &[String],
) -> Result<CommittedDelta> {
    let bytes = git_stdout(
        repo,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--name-only",
            "-z",
            before,
            after,
            "--",
        ],
    )?;
    let mut paths = Vec::new();
    let mut omitted_paths = 0;
    for raw in bytes
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
    {
        if let Ok(path) = std::str::from_utf8(raw)
            && !path.chars().any(char::is_control)
            && validate::project_relative_path(path).is_ok()
        {
            paths.push(path);
        } else {
            omitted_paths += 1;
        }
    }
    let task: std::collections::HashSet<_> = task.iter().map(String::as_str).collect();
    paths.sort_by_key(|path| (!task.contains(path), *path));
    // Keep the path list at most half of the 4 KiB resume recall budget.
    const PATH_BYTES: usize = 2048;
    let mut used = 0;
    let paths = paths
        .into_iter()
        .filter(|path| {
            let cost = path.len() + 3; // "- " and the trailing newline
            if used + cost > PATH_BYTES {
                omitted_paths += 1;
                return false;
            }
            used += cost;
            true
        })
        .map(str::to_owned)
        .collect();
    Ok(CommittedDelta {
        paths,
        omitted_paths,
    })
}

pub fn inspect_workspace(repo: &Path, handoff: &Handoff) -> Result<WorkspaceReport> {
    let local_branch = detect_branch(repo)?;
    let local_head = detect_head(repo)?;
    let mut notes = Vec::new();
    let dirty_files = match dirty_paths(repo, &handoff.changed_files) {
        Ok(files) => files,
        Err(error) => {
            notes.push(format!("workspace dirty check failed: {error}"));
            return Ok(WorkspaceReport {
                status: FreshnessStatus::Unknown,
                local_branch,
                local_head,
                expected_branch: handoff.git_branch.clone(),
                expected_head: handoff.head_commit.clone(),
                expected_base: handoff.base_commit.clone(),
                dirty_files: Vec::new(),
                notes,
                committed_delta: None,
            });
        }
    };

    if local_head.is_none() {
        notes.push("local Git HEAD is unavailable".into());
        return Ok(WorkspaceReport {
            status: FreshnessStatus::Unknown,
            local_branch,
            local_head,
            expected_branch: handoff.git_branch.clone(),
            expected_head: handoff.head_commit.clone(),
            expected_base: handoff.base_commit.clone(),
            dirty_files,
            notes,
            committed_delta: None,
        });
    }

    let local_head_value = local_head.clone().unwrap_or_default();
    if let Some(expected_branch) = &handoff.git_branch
        && local_branch.as_deref() != Some(expected_branch.as_str())
    {
        notes.push(format!(
            "local branch {:?} does not match handoff branch {expected_branch}",
            local_branch
        ));
        return Ok(report(
            FreshnessStatus::BranchMismatch,
            local_branch,
            local_head,
            handoff,
            dirty_files,
            notes,
        ));
    }

    if let Some(head_commit) = &handoff.head_commit {
        let Some(resolved_head) = resolve_commit(repo, head_commit)? else {
            notes.push(format!(
                "handoff head commit {head_commit} is not present in the local repository"
            ));
            return Ok(report(
                FreshnessStatus::MissingCommit,
                local_branch,
                local_head,
                handoff,
                dirty_files,
                notes,
            ));
        };
        if local_head_value != resolved_head {
            let local_is_ancestor = is_ancestor(repo, &local_head_value, &resolved_head)?;
            let head_is_ancestor = is_ancestor(repo, &resolved_head, &local_head_value)?;
            let status = match (local_is_ancestor, head_is_ancestor) {
                (true, false) => {
                    notes.push(format!(
                        "local HEAD {local_head_value} is behind handoff head {head_commit}"
                    ));
                    FreshnessStatus::Behind
                }
                (false, true) => {
                    notes.push(format!(
                        "local HEAD {local_head_value} is ahead of handoff head {head_commit}"
                    ));
                    FreshnessStatus::Ahead
                }
                _ => {
                    notes.push(format!(
                        "local HEAD {local_head_value} has diverged from handoff head {head_commit}"
                    ));
                    FreshnessStatus::Diverged
                }
            };
            let delta = (status == FreshnessStatus::Ahead).then(|| {
                committed_delta(
                    repo,
                    &resolved_head,
                    &local_head_value,
                    &handoff.changed_files,
                )
            });
            let committed_delta = match delta {
                Some(Ok(delta)) => Some(delta),
                Some(Err(_)) => {
                    notes.push("committed path changes could not be compared".into());
                    None
                }
                None => None,
            };
            let mut report = report(
                status,
                local_branch,
                local_head,
                handoff,
                dirty_files,
                notes,
            );
            report.committed_delta = committed_delta;
            return Ok(report);
        }
    }

    if let Some(base_commit) = &handoff.base_commit {
        let Some(resolved_base) = resolve_commit(repo, base_commit)? else {
            notes.push(format!(
                "handoff base commit {base_commit} is not present in the local repository"
            ));
            return Ok(report(
                FreshnessStatus::MissingCommit,
                local_branch,
                local_head,
                handoff,
                dirty_files,
                notes,
            ));
        };
        if !is_ancestor(repo, &resolved_base, &local_head_value)? {
            notes.push(format!(
                "local HEAD does not contain handoff base commit {base_commit}"
            ));
            return Ok(report(
                FreshnessStatus::Diverged,
                local_branch,
                local_head,
                handoff,
                dirty_files,
                notes,
            ));
        }
    }

    if !dirty_files.is_empty() {
        notes.push("changed files have uncommitted local modifications".into());
        return Ok(report(
            FreshnessStatus::Dirty,
            local_branch,
            local_head,
            handoff,
            dirty_files,
            notes,
        ));
    }

    notes.push("local workspace matches the handoff Git boundary".into());
    Ok(report(
        FreshnessStatus::Aligned,
        local_branch,
        local_head,
        handoff,
        dirty_files,
        notes,
    ))
}

fn report(
    status: FreshnessStatus,
    local_branch: Option<String>,
    local_head: Option<String>,
    handoff: &Handoff,
    dirty_files: Vec<String>,
    notes: Vec<String>,
) -> WorkspaceReport {
    WorkspaceReport {
        status,
        local_branch,
        local_head,
        expected_branch: handoff.git_branch.clone(),
        expected_head: handoff.head_commit.clone(),
        expected_base: handoff.base_commit.clone(),
        dirty_files,
        notes,
        committed_delta: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    fn git(repo: &Path, args: &[&str]) {
        let output = Command::new("git")
            .args(args)
            .current_dir(repo)
            .output()
            .expect("git should start");
        assert!(
            output.status.success(),
            "git {:?}: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn current_ranges_follow_added_lines_at_the_successor_head() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let repo = dir.path();
        git(repo, &["init", "-q", "-b", "main"]);
        git(repo, &["config", "user.email", "memora@example.com"]);
        git(repo, &["config", "user.name", "Memora"]);
        fs::write(repo.join("work.rs"), "fn work() {\n    old();\n}\n")?;
        git(repo, &["add", "--", "work.rs"]);
        git(repo, &["commit", "-qm", "seed"]);
        let before = detect_head(repo)?.expect("seed head");
        fs::write(repo.join("work.rs"), "fn work() {\n    current();\n}\n")?;
        git(repo, &["add", "--", "work.rs"]);
        git(repo, &["commit", "-qm", "change"]);
        let after = detect_head(repo)?.expect("successor head");
        let ranges = current_source_ranges(repo, &before, &after, &["work.rs".into()])?;
        assert_eq!(
            ranges,
            vec![CurrentSourceRange {
                path: "work.rs".into(),
                start: 2,
                end: 2,
            }]
        );
        Ok(())
    }

    #[test]
    fn directory_task_paths_bind_ranges_to_the_hunk_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let repo = dir.path();
        git(repo, &["init", "-q", "-b", "main"]);
        git(repo, &["config", "user.email", "memora@example.com"]);
        git(repo, &["config", "user.name", "Memora"]);
        fs::create_dir(repo.join("src"))?;
        fs::write(repo.join("src/a.rs"), "fn a() {\n    old();\n}\n")?;
        fs::write(repo.join("src/b.rs"), "fn b() {\n    old();\n}\n")?;
        git(repo, &["add", "--", "src/a.rs", "src/b.rs"]);
        git(repo, &["commit", "-qm", "seed"]);
        let before = detect_head(repo)?.expect("seed head");
        fs::write(repo.join("src/a.rs"), "fn a() {\n    current();\n}\n")?;
        fs::write(repo.join("src/b.rs"), "fn b() {\n    current();\n}\n")?;
        git(repo, &["add", "--", "src/a.rs", "src/b.rs"]);
        git(repo, &["commit", "-qm", "change"]);
        let after = detect_head(repo)?.expect("successor head");
        let ranges = current_source_ranges(repo, &before, &after, &["src/".into()])?;
        assert!(
            ranges.iter().all(|range| range.path != "src/"),
            "{ranges:?}"
        );
        assert!(
            ranges.iter().any(|range| range.path == "src/a.rs"),
            "{ranges:?}"
        );
        assert!(
            ranges.iter().any(|range| range.path == "src/b.rs"),
            "{ranges:?}"
        );
        Ok(())
    }

    #[test]
    fn diff_headers_keep_paths_with_spaces_and_quotes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let repo = dir.path();
        git(repo, &["init", "-q", "-b", "main"]);
        git(repo, &["config", "user.email", "memora@example.com"]);
        git(repo, &["config", "user.name", "Memora"]);
        fs::create_dir(repo.join("src"))?;
        fs::write(repo.join("src/a b.rs"), "fn a() {\n    old();\n}\n")?;
        fs::write(repo.join("src/quo\"te.rs"), "fn q() {\n    old();\n}\n")?;
        git(repo, &["add", "--", "src/a b.rs", "src/quo\"te.rs"]);
        git(repo, &["commit", "-qm", "seed"]);
        let before = detect_head(repo)?.expect("seed head");
        fs::write(repo.join("src/a b.rs"), "fn a() {\n    current();\n}\n")?;
        fs::write(repo.join("src/quo\"te.rs"), "fn q() {\n    current();\n}\n")?;
        git(repo, &["add", "--", "src/a b.rs", "src/quo\"te.rs"]);
        git(repo, &["commit", "-qm", "change"]);
        let after = detect_head(repo)?.expect("successor head");
        let spaced = current_source_ranges(repo, &before, &after, &["src/a b.rs".into()])?;
        assert_eq!(
            spaced,
            vec![CurrentSourceRange {
                path: "src/a b.rs".into(),
                start: 2,
                end: 2,
            }]
        );
        let quoted = current_source_ranges(repo, &before, &after, &["src/quo\"te.rs".into()])?;
        assert_eq!(
            quoted,
            vec![CurrentSourceRange {
                path: "src/quo\"te.rs".into(),
                start: 2,
                end: 2,
            }]
        );
        Ok(())
    }

    #[test]
    fn unquote_git_path_strips_tabs_and_c_escapes() {
        assert_eq!(
            unquote_git_path("b/src/a b.rs\t").as_deref(),
            Some("b/src/a b.rs")
        );
        assert_eq!(
            unquote_git_path("\"b/src/quo\\\"te.rs\"").as_deref(),
            Some("b/src/quo\"te.rs")
        );
        assert_eq!(
            diff_new_path("\"b/src/quo\\\"te.rs\"").as_deref(),
            Some("src/quo\"te.rs")
        );
        assert_eq!(
            diff_new_path("\"b/\\346\\250\\241\\345\\235\\227.rs\"").as_deref(),
            Some("模块.rs")
        );
    }

    #[test]
    fn added_plusplus_lines_do_not_replace_the_hunk_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let repo = dir.path();
        git(repo, &["init", "-q", "-b", "main"]);
        git(repo, &["config", "user.email", "memora@example.com"]);
        git(repo, &["config", "user.name", "Memora"]);
        fs::write(
            repo.join("work.cpp"),
            "int work() {\n    int counter = 0;\n    return counter;\n}\n",
        )?;
        git(repo, &["add", "--", "work.cpp"]);
        git(repo, &["commit", "-qm", "seed"]);
        let before = detect_head(repo)?.expect("seed head");
        fs::write(
            repo.join("work.cpp"),
            "int work() {\n    int counter = 0;\n    ++ counter;\n    return counter;\n}\n\nint later() {\n    return 1;\n}\n",
        )?;
        git(repo, &["add", "--", "work.cpp"]);
        git(repo, &["commit", "-qm", "change"]);
        let after = detect_head(repo)?.expect("successor head");
        let ranges = current_source_ranges(repo, &before, &after, &["work.cpp".into()])?;
        assert!(
            ranges.iter().all(|range| range.path == "work.cpp"),
            "{ranges:?}"
        );
        assert!(ranges.iter().any(|range| range.start == 3), "{ranges:?}");
        assert!(ranges.iter().any(|range| range.start >= 6), "{ranges:?}");
        Ok(())
    }
}
