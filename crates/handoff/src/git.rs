use crate::envelope::{parse_envelope, verify_envelope};
use crate::model::{GIT_REF_PREFIX, HandoffEnvelope};
use crate::validate;
use anyhow::{Context as _, Result, ensure};
use std::path::Path;
use std::process::{Command, Stdio};

pub fn git_ref_name(token: &str) -> Result<String> {
    validate::ref_token(token)?;
    Ok(format!("{GIT_REF_PREFIX}{token}"))
}

pub fn write_ref(repo: &Path, token: &str, envelope: &HandoffEnvelope) -> Result<String> {
    Ok(write_ref_object(repo, token, envelope)?.0)
}

pub fn write_ref_object(
    repo: &Path,
    token: &str,
    envelope: &HandoffEnvelope,
) -> Result<(String, String)> {
    verify_envelope(envelope)?;
    let reference = git_ref_name(token)?;
    let json = serde_json::to_vec_pretty(envelope)?;
    let hash = git_stdin(repo, &["hash-object", "-w", "--stdin"], &json)?;
    git_ok(repo, &["update-ref", &reference, hash.trim()])?;
    Ok((reference, hash))
}

pub fn read_ref(repo: &Path, token: &str) -> Result<HandoffEnvelope> {
    let reference = git_ref_name(token)?;
    let bytes = git_stdout(repo, &["cat-file", "-p", &reference])?;
    parse_envelope(&bytes)
}

pub fn push_ref(repo: &Path, remote: &str, token: &str) -> Result<String> {
    let object = git_stdout(repo, &["rev-parse", &git_ref_name(token)?])?;
    let object = String::from_utf8(object)?.trim().to_string();
    push_object(repo, remote, token, &object)
}

pub fn push_object(repo: &Path, remote: &str, token: &str, object: &str) -> Result<String> {
    validate_remote(remote)?;
    validate::git_object_id(Some(object), "handoff object")?;
    let reference = git_ref_name(token)?;
    git_ok(
        repo,
        &["push", "--", remote, &format!("{object}:{reference}")],
    )?;
    Ok(reference)
}

pub fn fetch_refs(repo: &Path, remote: &str, token: Option<&str>) -> Result<Vec<String>> {
    validate_remote(remote)?;
    if let Some(token) = token {
        let reference = git_ref_name(token)?;
        git_ok(
            repo,
            &["fetch", "--", remote, &format!("+{reference}:{reference}")],
        )?;
        return Ok(vec![token.to_string()]);
    }
    git_ok(
        repo,
        &[
            "fetch",
            "--",
            remote,
            &format!("+{GIT_REF_PREFIX}*:{GIT_REF_PREFIX}*"),
        ],
    )?;
    list_local_tokens(repo)
}

pub(crate) fn fetch_entire_checkpoint_refs(repo: &Path, remote: &str) -> Result<tempfile::TempDir> {
    let url = checkpoint_remote_url(repo, remote, false)?;
    let temporary = temporary_checkpoint_repo(repo)?;

    let fetch = git(repo)
        .arg("--git-dir")
        .arg(temporary.path())
        .arg("--config-env=remote.memora-entire-import.url=MEMORA_ENTIRE_REMOTE_SOURCE")
        .env("MEMORA_ENTIRE_REMOTE_SOURCE", &url)
        .args([
            "fetch",
            "--depth=1",
            "--atomic",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-recurse-submodules",
            "--refmap=",
            "--",
            "memora-entire-import",
            "+refs/entire/checkpoints/*:refs/entire/checkpoints/*",
            "+refs/heads/entire/checkpoints/*:refs/heads/entire/checkpoints/*",
        ])
        .output()
        .context("fetch Entire checkpoints")?;
    ensure!(
        fetch.status.success(),
        "fetch Entire checkpoints from remote {remote:?} failed with {}",
        fetch.status
    );
    Ok(temporary)
}

pub(crate) fn checkpoint_remote_url(repo: &Path, remote: &str, push: bool) -> Result<String> {
    validate_remote(remote)?;
    ensure!(
        is_work_tree(repo),
        "checkpoint transport requires a Git working tree"
    );
    let mut command = git(repo);
    command.args(["remote", "get-url"]);
    if push {
        command.arg("--push");
    }
    let configured = command
        .args(["--", remote])
        .output()
        .context("resolve checkpoint remote")?;
    ensure!(configured.status.success(), "unknown Git remote {remote:?}");
    let url = String::from_utf8(configured.stdout)?
        .trim_end_matches(['\r', '\n'])
        .to_owned();
    ensure!(!url.is_empty(), "Git remote {remote:?} has no URL");
    Ok(url)
}

pub(crate) fn temporary_checkpoint_repo(repo: &Path) -> Result<tempfile::TempDir> {
    let object_format =
        String::from_utf8(git_stdout(repo, &["rev-parse", "--show-object-format"])?)?;
    let object_option = format!("--object-format={}", object_format.trim());
    let temporary = tempfile::tempdir()?;
    let init = git(repo)
        .args(["init", "--bare", "--quiet", &object_option])
        .arg(temporary.path())
        .output()
        .context("initialize temporary checkpoint repository")?;
    ensure!(
        init.status.success(),
        "initialize temporary checkpoint repository failed"
    );
    Ok(temporary)
}

fn validate_remote(remote: &str) -> Result<()> {
    validate::text(remote, "git remote", 128, true)?;
    ensure!(
        !remote.starts_with('-'),
        "git remote must not start with '-'"
    );
    Ok(())
}

pub fn list_local_tokens(repo: &Path) -> Result<Vec<String>> {
    let output = git_stdout(
        repo,
        &["for-each-ref", "--format=%(refname)", GIT_REF_PREFIX],
    )?;
    let text = String::from_utf8(output).context("git ref list is not UTF-8")?;
    Ok(text
        .lines()
        .filter_map(|line| line.strip_prefix(GIT_REF_PREFIX))
        .filter(|token| !token.is_empty())
        .map(ToOwned::to_owned)
        .collect())
}

pub fn is_work_tree(repo: &Path) -> bool {
    git_stdout(repo, &["rev-parse", "--is-inside-work-tree"])
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .is_some_and(|value| value.trim() == "true")
}

pub fn detect_branch(repo: &Path) -> Result<Option<String>> {
    match git_stdout(repo, &["rev-parse", "--abbrev-ref", "HEAD"]) {
        Ok(bytes) => {
            let branch = String::from_utf8(bytes)?.trim().to_string();
            if branch.is_empty() || branch == "HEAD" {
                Ok(None)
            } else {
                Ok(Some(branch))
            }
        }
        Err(_) => Ok(None),
    }
}

pub fn detect_head(repo: &Path) -> Result<Option<String>> {
    match git_stdout(repo, &["rev-parse", "HEAD"]) {
        Ok(bytes) => Ok(Some(String::from_utf8(bytes)?.trim().to_string())),
        Err(_) => Ok(None),
    }
}

pub(crate) fn git_ok(repo: &Path, args: &[&str]) -> Result<()> {
    let output = git(repo).args(args).output().context("git command")?;
    ensure!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

pub(crate) fn git_stdout(repo: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = git(repo).args(args).output().context("git command")?;
    ensure!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

/// Read local Git objects without replacement refs or lazy fetching.
pub(crate) fn local_git_output(repo: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let output = git(repo)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .arg("--no-replace-objects")
        .args(args)
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}

pub(crate) fn local_checkout_head(repo: &Path) -> Option<String> {
    if local_git_output(
        repo,
        &["rev-parse", "--is-inside-work-tree", "--show-prefix"],
    )? != b"true\n\n"
    {
        return None;
    }
    local_read_head(repo)
}

pub(crate) fn local_read_head(repo: &Path) -> Option<String> {
    let output = local_git_output(repo, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    Some(std::str::from_utf8(&output).ok()?.trim_end().into())
}

pub(crate) fn literal_tree_entries<'a>(
    repo: &Path,
    commit: &'a str,
    paths: impl IntoIterator<Item = &'a str>,
) -> Option<Vec<u8>> {
    let mut args = vec![
        "--literal-pathspecs",
        "ls-tree",
        "--full-tree",
        "-z",
        commit,
        "--",
    ];
    args.extend(paths);
    local_git_output(repo, &args)
}

pub(crate) fn regular_tree_entry(entry: &[u8]) -> Option<(&str, &str)> {
    let (metadata, path) = std::str::from_utf8(entry).ok()?.split_once('\t')?;
    let oid = metadata
        .strip_prefix("100644 blob ")
        .or_else(|| metadata.strip_prefix("100755 blob "))?;
    (matches!(oid.len(), 40 | 64) && oid.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then_some((path, oid))
}

pub(crate) fn git_stdin(repo: &Path, args: &[&str], stdin: &[u8]) -> Result<String> {
    let mut child = git(repo)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("git command")?;
    use std::io::Write;
    child
        .stdin
        .as_mut()
        .context("git stdin")?
        .write_all(stdin)?;
    let output = child.wait_with_output()?;
    ensure!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_string())
}

pub(crate) fn git(repo: &Path) -> Command {
    let mut git = Command::new("git");
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
    ] {
        git.env_remove(name);
    }
    git.env("GIT_TERMINAL_PROMPT", "0").current_dir(repo).args([
        "--no-optional-locks",
        "-c",
        "core.fsmonitor=false",
    ]);
    git
}

pub(crate) fn resolve_commit(repo: &Path, commit: &str) -> Result<Option<String>> {
    match git_stdout(
        repo,
        &["rev-parse", "--verify", &format!("{commit}^{{commit}}")],
    ) {
        Ok(bytes) => Ok(Some(String::from_utf8(bytes)?.trim().to_string())),
        Err(_) => Ok(None),
    }
}

pub(crate) fn is_ancestor(repo: &Path, ancestor: &str, descendant: &str) -> Result<bool> {
    let status = git(repo)
        .args(["merge-base", "--is-ancestor", ancestor, descendant])
        .status()
        .context("git merge-base")?;
    Ok(status.success())
}

pub(crate) fn dirty_paths(repo: &Path, paths: &[String]) -> Result<Vec<String>> {
    if paths.is_empty() {
        let output = git_stdout(
            repo,
            &["--literal-pathspecs", "status", "--porcelain", "-uall"],
        )?;
        return Ok(if output.is_empty() {
            Vec::new()
        } else {
            vec!["<working-tree>".into()]
        });
    }
    let mut args = vec![
        "--literal-pathspecs",
        "status",
        "--porcelain",
        "-uall",
        "--",
    ];
    let owned: Vec<&str> = paths.iter().map(String::as_str).collect();
    args.extend(owned);
    let output = git_stdout(repo, &args)?;
    let text = String::from_utf8(output)?;
    Ok(text
        .lines()
        .filter_map(|line| {
            let path = line
                .get(3..)
                .map(str::trim)
                .filter(|path| !path.is_empty())?;
            Some(path.trim_start_matches("-> ").to_string())
        })
        .collect())
}
