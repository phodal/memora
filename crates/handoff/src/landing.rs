//! Continue On workspace landing.
//!
//! Cursor moves one conversation onto This Mac, a worktree, or Cloud.
//! Memora lands the same three targets inside the bound repository:
//! stay on the local checkout, create an isolated worktree, or write a
//! portable bundle that another machine or product can import. A cloud VM
//! is not provisioned here.

use crate::git::{detect_branch, detect_head, git, git_ok, git_stdout, is_work_tree};
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContinueTarget {
    Local,
    Worktree,
    Bundle,
}

impl ContinueTarget {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "local" | "this-mac" | "this_mac" => Ok(Self::Local),
            "worktree" | "worktrees" => Ok(Self::Worktree),
            "bundle" | "cloud" => Ok(Self::Bundle),
            _ => bail!("unknown continue target: {value}"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Worktree => "worktree",
            Self::Bundle => "bundle",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DirtyPolicy {
    Fail,
    Stash,
    Keep,
}

impl DirtyPolicy {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "fail" => Ok(Self::Fail),
            "stash" => Ok(Self::Stash),
            "keep" => Ok(Self::Keep),
            _ => bail!("unknown dirty policy: {value}"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct LandingRequest {
    pub target: ContinueTarget,
    pub name: Option<String>,
    pub branch: Option<String>,
    pub dirty: DirtyPolicy,
    pub include_uncommitted: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct LandingReport {
    pub target: ContinueTarget,
    pub workspace_ref: String,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub worktree: Option<String>,
    pub stash: Option<String>,
    pub notes: Vec<String>,
}

pub fn land_workspace(repo: &Path, request: &LandingRequest) -> Result<LandingReport> {
    let name = sanitize_name(request.name.as_deref().unwrap_or("continue"));
    if request.target == ContinueTarget::Bundle && !is_work_tree(repo) {
        return Ok(LandingReport {
            target: ContinueTarget::Bundle,
            workspace_ref: "bundle".into(),
            branch: request.branch.clone(),
            head: None,
            worktree: None,
            stash: None,
            notes: vec![
                "bundle is the portable Continue On target; Memora does not provision a cloud VM"
                    .into(),
                "no Git work tree was available, so the bundle carries conversation only".into(),
            ],
        });
    }
    ensure!(is_work_tree(repo), "continue requires a Git work tree");
    match request.target {
        ContinueTarget::Bundle => land_bundle(repo, request),
        ContinueTarget::Local => land_local(repo, request),
        ContinueTarget::Worktree => land_worktree(repo, request, &name),
    }
}

fn land_bundle(repo: &Path, request: &LandingRequest) -> Result<LandingReport> {
    let mut notes = vec![
        "bundle is the portable Continue On target; Memora does not provision a cloud VM".into(),
    ];
    if request.include_uncommitted && working_tree_dirty(repo)? {
        notes.push("uncommitted changes stay on this machine unless they are committed or stashed before transfer".into());
    }
    Ok(LandingReport {
        target: ContinueTarget::Bundle,
        workspace_ref: "bundle".into(),
        branch: request.branch.clone().or(detect_branch(repo)?),
        head: detect_head(repo)?,
        worktree: None,
        stash: None,
        notes,
    })
}

fn land_local(repo: &Path, request: &LandingRequest) -> Result<LandingReport> {
    let current = detect_branch(repo)?;
    let mut notes = Vec::new();
    let mut stash = None;
    if let Some(branch) = &request.branch
        && current.as_deref() != Some(branch.as_str())
    {
        if working_tree_dirty(repo)? {
            match request.dirty {
                DirtyPolicy::Fail => {
                    bail!("local checkout is dirty; pass --dirty stash or --dirty keep")
                }
                DirtyPolicy::Stash => {
                    stash = stash_push(repo)?;
                    notes.push("stashed local changes before checkout".into());
                }
                DirtyPolicy::Keep => {
                    notes.push("kept the dirty checkout and did not switch branches".into());
                    return report(repo, ContinueTarget::Local, None, stash, notes);
                }
            }
        }
        ensure!(
            !branch.starts_with('-') && !branch.contains(".."),
            "branch name is not allowed"
        );
        git_ok(repo, &["checkout", branch])?;
        notes.push(format!("checked out {branch}"));
    } else if working_tree_dirty(repo)?
        && request.dirty == DirtyPolicy::Fail
        && request.include_uncommitted
    {
        notes.push("uncommitted changes remain in the current checkout".into());
    }
    report(repo, ContinueTarget::Local, None, stash, notes)
}

fn land_worktree(repo: &Path, request: &LandingRequest, name: &str) -> Result<LandingReport> {
    let relative = format!(".memora/worktrees/{name}");
    let path = repo.join(&relative);
    if path.exists() {
        bail!("worktree {relative} already exists");
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let branch = request
        .branch
        .clone()
        .unwrap_or_else(|| format!("memora/{name}"));
    let mut notes = Vec::new();
    if branch_exists(repo, &branch)? {
        git_ok(repo, &["worktree", "add", &relative, &branch])?;
        notes.push(format!("attached existing branch {branch}"));
    } else {
        git_ok(repo, &["worktree", "add", "-b", &branch, &relative, "HEAD"])?;
        notes.push(format!("created branch {branch}"));
    }
    let mut stash = None;
    if request.include_uncommitted
        && working_tree_dirty(repo)?
        && let Some(created) = stash_create(repo)?
    {
        let applied = git(&path).args(["stash", "apply", &created]).output()?;
        if applied.status.success() {
            stash = Some(created);
            notes.push("applied uncommitted changes into the worktree".into());
        } else {
            notes.push("could not apply uncommitted changes into the worktree".into());
        }
    }
    Ok(LandingReport {
        target: ContinueTarget::Worktree,
        workspace_ref: relative.clone(),
        branch: Some(branch),
        head: detect_head(&path)?,
        worktree: Some(relative),
        stash,
        notes,
    })
}

fn report(
    repo: &Path,
    target: ContinueTarget,
    worktree: Option<String>,
    stash: Option<String>,
    notes: Vec<String>,
) -> Result<LandingReport> {
    Ok(LandingReport {
        target,
        workspace_ref: worktree.clone().unwrap_or_else(|| ".".into()),
        branch: detect_branch(repo)?,
        head: detect_head(repo)?,
        worktree,
        stash,
        notes,
    })
}

fn working_tree_dirty(repo: &Path) -> Result<bool> {
    let output = git_stdout(repo, &["status", "--porcelain"])?;
    Ok(!output.is_empty())
}

fn branch_exists(repo: &Path, branch: &str) -> Result<bool> {
    let status = git(repo)
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .status()?;
    Ok(status.success())
}

fn stash_create(repo: &Path) -> Result<Option<String>> {
    let output = git_stdout(repo, &["stash", "create"])?;
    let text = String::from_utf8(output)?.trim().to_string();
    if text.is_empty() {
        Ok(None)
    } else {
        Ok(Some(text))
    }
}

fn stash_push(repo: &Path) -> Result<Option<String>> {
    git_ok(repo, &["stash", "push", "-u", "-m", "memora continue"])?;
    let output = git_stdout(repo, &["rev-parse", "stash@{0}"])?;
    Ok(Some(String::from_utf8(output)?.trim().to_string()))
}

fn sanitize_name(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        } else if ch.is_whitespace() || ch == '/' {
            out.push('-');
        }
        if out.len() >= 48 {
            break;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "continue".into()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main"]);
        git(dir.path(), &["config", "user.email", "memora@example.com"]);
        git(dir.path(), &["config", "user.name", "Memora"]);
        fs::write(dir.path().join("file.txt"), "seed\n").unwrap();
        git(dir.path(), &["add", "file.txt"]);
        git(dir.path(), &["commit", "-q", "-m", "seed"]);
        dir
    }

    #[test]
    fn worktree_lands_on_a_new_branch() {
        let dir = repo();
        let report = land_workspace(
            dir.path(),
            &LandingRequest {
                target: ContinueTarget::Worktree,
                name: Some("Rate Limiter".into()),
                branch: None,
                dirty: DirtyPolicy::Fail,
                include_uncommitted: false,
            },
        )
        .unwrap();
        assert_eq!(
            report.worktree.as_deref(),
            Some(".memora/worktrees/rate-limiter")
        );
        assert_eq!(report.branch.as_deref(), Some("memora/rate-limiter"));
        assert!(
            dir.path()
                .join(".memora/worktrees/rate-limiter/file.txt")
                .is_file()
        );
    }

    #[test]
    fn dirty_local_checkout_requires_an_explicit_policy() {
        let dir = repo();
        fs::write(dir.path().join("file.txt"), "dirty\n").unwrap();
        let error = land_workspace(
            dir.path(),
            &LandingRequest {
                target: ContinueTarget::Local,
                name: None,
                branch: Some("other".into()),
                dirty: DirtyPolicy::Fail,
                include_uncommitted: false,
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("dirty"));
    }

    #[test]
    fn worktree_can_carry_uncommitted_changes() {
        let dir = repo();
        fs::write(dir.path().join("file.txt"), "dirty\n").unwrap();
        let report = land_workspace(
            dir.path(),
            &LandingRequest {
                target: ContinueTarget::Worktree,
                name: Some("dirty".into()),
                branch: None,
                dirty: DirtyPolicy::Fail,
                include_uncommitted: true,
            },
        )
        .unwrap();
        let landed =
            fs::read_to_string(dir.path().join(".memora/worktrees/dirty/file.txt")).unwrap();
        assert_eq!(landed, "dirty\n");
        assert_eq!(
            fs::read_to_string(dir.path().join("file.txt")).unwrap(),
            "dirty\n"
        );
        assert!(report.stash.is_some());
    }
}
