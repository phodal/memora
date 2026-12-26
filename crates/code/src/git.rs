//! Read-only Git revision and history access. Never writes objects, refs, or
//! the working tree. Callers pass a canonical repository root.
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Command,
};

fn drain(reader: &mut impl std::io::Read, mut left: usize) -> Result<()> {
    let mut buf = [0u8; 8192];
    while left > 0 {
        let take = left.min(buf.len());
        let n = reader.read(&mut buf[..take])?;
        ensure!(n > 0, "truncated git blob");
        left -= n;
    }
    Ok(())
}

fn git(root: &Path) -> Command {
    let mut git = Command::new(crate::tree::visibility::search_git());
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
    ] {
        git.env_remove(name);
    }
    git.current_dir(root).args([
        "--no-optional-locks",
        "--no-replace-objects",
        "-c",
        "core.fsmonitor=false",
    ]);
    git
}

fn run(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = git(root).args(args).output().context("git")?;
    ensure!(
        out.status.success(),
        "git {} failed: {}",
        args.first().copied().unwrap_or("git"),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(out.stdout)
}

fn text(root: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8(run(root, args)?)
        .context("git output is not UTF-8")?
        .trim_end_matches(['\r', '\n'])
        .to_owned())
}

/// Linked worktrees share the Git common directory. Include the filesystem
/// identity on Unix so a new clone at the same path gets its own cache.
pub(crate) fn repository_key(root: &Path) -> Result<[u8; 32]> {
    let common = run(root, &["rev-parse", "--git-common-dir"])?;
    let common = common
        .strip_suffix(b"\n")
        .context("invalid Git directory")?;
    let common = root.join(std::str::from_utf8(common)?).canonicalize()?;
    let mut hash = blake3::Hasher::new();
    hash.update(common.as_os_str().as_encoded_bytes());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = common.metadata()?;
        hash.update(&metadata.dev().to_le_bytes());
        hash.update(&metadata.ino().to_le_bytes());
    }
    Ok(*hash.finalize().as_bytes())
}

fn safe_ref(name: &str) -> Result<&str> {
    ensure!(
        !name.is_empty()
            && !name.starts_with('-')
            && !name.contains('\0')
            && !name.contains('\n')
            && name.len() <= 256,
        "invalid git ref"
    );
    Ok(name)
}

pub(crate) fn skip_revision_path(path: &str) -> bool {
    crate::vendored(path)
}

pub(crate) fn is_resolution_manifest(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|name| name.to_str()),
        Some("Cargo.toml" | "go.mod")
    )
}

fn safe_path(path: &str) -> Result<&str> {
    ensure!(
        !path.is_empty()
            && !path.contains('\0')
            && Path::new(path)
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_))),
        "invalid git path"
    );
    Ok(path)
}

#[derive(Clone, Debug, Serialize)]
pub struct CommitInfo {
    pub id: String,
    pub parents: Vec<String>,
    pub author: String,
    pub email: String,
    pub timestamp: i64,
    pub subject: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ChangedFile {
    pub status: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
}

#[derive(Clone, Debug)]
pub struct GitRepo {
    root: PathBuf,
}

#[derive(Clone, Copy, PartialEq)]
enum BlobKind {
    Requested,
    Source,
    Policy,
}

impl GitRepo {
    /// A memory-only task can run outside Git. Never treat a broken or
    /// inaccessible repository as an ordinary directory.
    pub fn optional(project: &str) -> Result<Option<Self>> {
        let root = Path::new(project);
        ensure!(
            root.is_dir() && root.canonicalize()? == root,
            "expected canonical project"
        );
        for dir in root.ancestors() {
            for marker in [".git", "HEAD"] {
                match dir.join(marker).symlink_metadata() {
                    Ok(_) if marker == ".git" || dir.join("objects").try_exists()? => {
                        return Self::open(project).map(Some);
                    }
                    Ok(_) => (),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    Err(e) => return Err(e.into()),
                }
            }
        }
        Ok(None)
    }

    pub fn open(project: &str) -> Result<Self> {
        let root = Path::new(project);
        ensure!(
            root.is_absolute() && root.canonicalize()? == root,
            "expected canonical project"
        );
        let inside = text(root, &["rev-parse", "--is-inside-work-tree"])?;
        ensure!(inside == "true", "code graph requires a Git working tree");
        Ok(Self { root: root.into() })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Tracked, non-ignored project files for task evidence from all domains.
    pub fn evidence_paths(&self) -> Result<std::collections::HashSet<String>> {
        Ok(crate::tree::list_visible(&self.root, |_| true)?
            .context("Git project required")?
            .0
            .into_iter()
            .collect())
    }

    /// A review of committed revisions must not use staged or dirty worktree
    /// evidence. Untracked paths are already outside the evidence allowlist.
    pub fn tracked_checkout_clean(&self) -> Result<bool> {
        Ok(run(
            &self.root,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=no",
                "--ignore-submodules=none",
                "--",
                ".",
            ],
        )?
        .is_empty())
    }

    pub fn worktree_root(&self) -> Result<PathBuf> {
        let top = text(&self.root, &["rev-parse", "--show-toplevel"])?;
        Path::new(&top)
            .canonicalize()
            .context("Git worktree root is unavailable")
    }

    /// Private SDK cache identity. Linked worktrees share Git objects but
    /// must never acquire one another's writable index.
    pub fn index_namespace(&self, scope: &str) -> Result<String> {
        let mut hash = blake3::Hasher::new();
        hash.update(b"memora-sdk-lexical-v1");
        hash.update(&repository_key(&self.root)?);
        hash.update(&crate::blob::version());
        hash.update(self.root.as_os_str().as_encoded_bytes());
        hash.update(&[0]);
        hash.update(scope.as_bytes());
        Ok(hash.finalize().to_hex().to_string())
    }

    /// An unborn branch is a valid snapshot distinct from every commit.
    pub fn head(&self) -> Result<Option<String>> {
        let out = git(&self.root)
            .args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
            .output()?;
        if out.status.code() == Some(1) {
            return Ok(None);
        }
        ensure!(out.status.success(), "cannot resolve HEAD");
        Ok(Some(String::from_utf8(out.stdout)?.trim().to_owned()))
    }

    pub fn resolve(&self, rev: &str) -> Result<String> {
        let rev = safe_ref(rev)?;
        text(
            &self.root,
            &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
        )
    }

    pub(crate) fn tree_id(&self, commit: &str) -> Result<String> {
        let commit = safe_ref(commit)?;
        text(
            &self.root,
            &["rev-parse", "--verify", &format!("{commit}^{{tree}}")],
        )
    }

    pub(crate) fn scope(&self) -> Result<String> {
        let mut prefix = run(&self.root, &["rev-parse", "--show-prefix"])?;
        ensure!(prefix.pop() == Some(b'\n'), "invalid Git project prefix");
        String::from_utf8(prefix).context("Git project prefix is not UTF-8")
    }

    pub fn is_ancestor(&self, ancestor: &str, descendant: &str) -> Result<bool> {
        let ancestor = self.resolve(ancestor)?;
        let descendant = self.resolve(descendant)?;
        let status = git(&self.root)
            .args(["merge-base", "--is-ancestor", &ancestor, &descendant])
            .status()
            .context("git merge-base")?;
        Ok(status.success())
    }

    pub fn commit(&self, rev: &str) -> Result<CommitInfo> {
        let id = self.resolve(rev)?;
        let raw = text(
            &self.root,
            &["log", "-1", "--format=%H%n%P%n%an%n%ae%n%at%n%s", &id],
        )?;
        let mut lines = raw.lines();
        let id = lines.next().unwrap_or_default().to_owned();
        let parents = lines
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        Ok(CommitInfo {
            id,
            parents,
            author: lines.next().unwrap_or_default().to_owned(),
            email: lines.next().unwrap_or_default().to_owned(),
            timestamp: lines.next().unwrap_or("0").parse().unwrap_or(0),
            subject: lines.next().unwrap_or_default().to_owned(),
        })
    }

    pub fn first_parent(&self, rev: &str) -> Result<Option<String>> {
        Ok(self.commit(rev)?.parents.into_iter().next())
    }

    /// A bounded first-parent lineage, including the selected commit.
    pub(crate) fn first_parent_history(&self, rev: &str, limit: usize) -> Result<Vec<String>> {
        let rev = self.resolve(rev)?;
        let limit = limit.clamp(1, 512).to_string();
        Ok(text(
            &self.root,
            &["rev-list", "--first-parent", "-n", &limit, &rev],
        )?
        .lines()
        .map(str::to_owned)
        .collect())
    }

    pub fn changed_files(&self, base: &str, head: &str) -> Result<Vec<ChangedFile>> {
        let base = self.resolve(base)?;
        let head = self.resolve(head)?;
        let out = run(
            &self.root,
            &["diff", "--name-status", "-z", "-M", &base, &head],
        )?;
        let mut files = Vec::new();
        let mut parts = out.split(|b| *b == 0).filter(|p| !p.is_empty());
        while let Some(status) = parts.next() {
            let status = std::str::from_utf8(status).context("diff status")?;
            if status.starts_with('R') || status.starts_with('C') {
                let old = std::str::from_utf8(parts.next().context("rename source")?)?;
                let new = std::str::from_utf8(parts.next().context("rename target")?)?;
                files.push(ChangedFile {
                    status: status.chars().next().unwrap_or('R').to_string(),
                    path: new.to_owned(),
                    old_path: Some(old.to_owned()),
                });
            } else {
                let path = std::str::from_utf8(parts.next().context("diff path")?)?;
                files.push(ChangedFile {
                    status: status.to_owned(),
                    path: path.to_owned(),
                    old_path: None,
                });
            }
        }
        Ok(files)
    }

    pub fn blobs(&self, rev: &str, paths: &[String]) -> Result<BTreeMap<String, String>> {
        self.read_blobs(rev, paths, BlobKind::Requested)
    }

    pub(crate) fn tree_blobs(
        &self,
        rev: &str,
        paths: &[String],
    ) -> Result<BTreeMap<String, String>> {
        self.read_blobs(rev, paths, BlobKind::Source)
    }

    pub(crate) fn policy_blobs(
        &self,
        rev: &str,
        paths: &[String],
    ) -> Result<BTreeMap<String, String>> {
        self.read_blobs(rev, paths, BlobKind::Policy)
    }

    fn read_blobs(
        &self,
        rev: &str,
        paths: &[String],
        kind: BlobKind,
    ) -> Result<BTreeMap<String, String>> {
        use std::io::{BufRead, BufReader, Read, Write};
        let max_blob = if kind == BlobKind::Policy {
            crate::revision_paths::MAX_RULE_BYTES
        } else {
            1_048_576
        };
        let rev = self.resolve(rev)?;
        if paths.is_empty() {
            return Ok(BTreeMap::new());
        }
        let requests = paths
            .iter()
            .map(|path| safe_path(path).map(|path| format!("{rev}:./{path}\0")))
            .collect::<Result<Vec<_>>>()?;
        let mut child = git(&self.root)
            .args(["cat-file", "--batch", "-z"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .context("git cat-file --batch")?;
        let mut stdin = child.stdin.take().context("git cat-file stdin")?;
        // Feed stdin while stdout is read. Writing every request first deadlocks
        // once git fills the stdout pipe and stops reading stdin.
        let writer = std::thread::spawn(move || -> Result<()> {
            for request in requests {
                stdin.write_all(request.as_bytes())?;
            }
            Ok(())
        });
        let mut reader = BufReader::new(child.stdout.take().context("git cat-file stdout")?);
        let mut found = BTreeMap::new();
        let read_result = (|| -> Result<()> {
            for path in paths {
                let mut header = String::new();
                reader.read_line(&mut header)?;
                let header = header.trim_end();
                if header.ends_with(" missing") {
                    ensure!(
                        kind == BlobKind::Requested,
                        "missing Git tree blob for {path:?}"
                    );
                    continue;
                }
                let (_, metadata) = header.split_once(' ').context("git cat-file header")?;
                let (object_type, size) =
                    metadata.split_once(' ').context("git cat-file metadata")?;
                let size = size.parse::<usize>().context("git cat-file size")?;
                ensure!(
                    kind == BlobKind::Requested || object_type == "blob",
                    "expected Git blob for {path:?}"
                );
                ensure!(
                    kind != BlobKind::Policy || size <= max_blob,
                    "committed path rule file {path:?} exceeds {max_blob} bytes"
                );
                if object_type != "blob" || size > max_blob {
                    drain(&mut reader, size)?;
                    let mut newline = [0; 1];
                    reader.read_exact(&mut newline)?;
                    continue;
                }
                let mut buf = vec![0; size];
                reader.read_exact(&mut buf)?;
                let mut newline = [0; 1];
                reader.read_exact(&mut newline)?;
                let source = if buf.contains(&0) {
                    None
                } else {
                    String::from_utf8(buf).ok()
                };
                match source {
                    Some(src) => {
                        found.insert(path.clone(), src);
                    }
                    None => ensure!(
                        kind != BlobKind::Policy,
                        "committed path rule file {path:?} is not UTF-8 text"
                    ),
                }
            }
            Ok(())
        })();
        // A malformed response may leave Git blocked writing the rest of the
        // batch. Close the pipe before joining the request writer.
        drop(reader);
        let write_result = writer
            .join()
            .map_err(|_| anyhow::anyhow!("git cat-file writer panicked"))?;
        let status = child.wait()?;
        read_result?;
        write_result?;
        ensure!(status.success(), "git cat-file --batch failed");
        Ok(found)
    }

    pub fn blob(&self, rev: &str, path: &str) -> Result<Option<String>> {
        let rev = self.resolve(rev)?;
        let path = safe_path(path)?;
        let spec = format!("{rev}:./{path}");
        let out = git(&self.root)
            .args(["cat-file", "-p", &spec])
            .output()
            .context("git cat-file")?;
        if !out.status.success() {
            return Ok(None);
        }
        if out.stdout.len() > 1_048_576 || out.stdout.contains(&0) {
            return Ok(None);
        }
        Ok(String::from_utf8(out.stdout).ok())
    }

    pub fn manifests(&self, rev: &str) -> Result<Vec<(std::path::PathBuf, String)>> {
        let rev = self.resolve(rev)?;
        let paths = self.regular_tree_paths(&rev, |path| {
            is_resolution_manifest(Path::new(path)) && !skip_revision_path(path)
        })?;
        Ok(self
            .tree_blobs(&rev, &paths)?
            .into_iter()
            .map(|(path, src)| (PathBuf::from(path), src))
            .collect())
    }

    /// Regular source and project files for an isolated language server workspace.
    pub fn analysis_files(&self, rev: &str) -> Result<Vec<String>> {
        let rev = self.resolve(rev)?;
        self.regular_tree_paths(&rev, |path| {
            let file = Path::new(path);
            !skip_revision_path(path)
                && (crate::parse::supports(file)
                    || matches!(
                        file.file_name().and_then(|s| s.to_str()),
                        Some(
                            "Cargo.toml"
                                | "Cargo.lock"
                                | "go.mod"
                                | "go.sum"
                                | "package.json"
                                | "tsconfig.json"
                                | "jsconfig.json"
                        )
                    ))
        })
    }

    pub fn source_files(&self, rev: &str) -> Result<Vec<String>> {
        let rev = self.resolve(rev)?;
        self.regular_tree_paths(&rev, |path| {
            crate::parse::supports(Path::new(path)) && !skip_revision_path(path)
        })
    }

    pub(crate) fn regular_tree_paths(
        &self,
        commit: &str,
        include: impl Fn(&str) -> bool,
    ) -> Result<Vec<String>> {
        let listing = run(&self.root, &["ls-tree", "-rz", commit])?;
        Ok(listing
            .split(|byte| *byte == 0)
            .filter_map(|record| {
                let (metadata, path) = std::str::from_utf8(record).ok()?.split_once('\t')?;
                let mode = metadata.split_once(' ')?.0;
                (matches!(mode, "100644" | "100755") && safe_path(path).is_ok() && include(path))
                    .then(|| path.to_owned())
            })
            .collect())
    }

    pub fn history(&self, rev: &str, limit: usize) -> Result<Vec<CommitInfo>> {
        let rev = self.resolve(rev)?;
        let limit = limit.clamp(1, 512).to_string();
        let raw = text(
            &self.root,
            &[
                "log",
                "-n",
                &limit,
                "--format=%H%x00%P%x00%an%x00%ae%x00%at%x00%s",
                &rev,
            ],
        )?;
        let mut commits = Vec::new();
        for line in raw.lines() {
            let mut parts = line.split('\0');
            commits.push(CommitInfo {
                id: parts.next().unwrap_or_default().to_owned(),
                parents: parts
                    .next()
                    .unwrap_or_default()
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect(),
                author: parts.next().unwrap_or_default().to_owned(),
                email: parts.next().unwrap_or_default().to_owned(),
                timestamp: parts.next().unwrap_or("0").parse().unwrap_or(0),
                subject: parts.next().unwrap_or_default().to_owned(),
            });
        }
        Ok(commits)
    }

    /// Files that historically changed in the same commits as `path`.
    pub fn cochange(
        &self,
        rev: &str,
        path: &str,
        max_commits: usize,
    ) -> Result<Vec<(String, usize)>> {
        self.cochange_selected(rev, path, max_commits, |_| true)
    }

    pub(crate) fn cochange_selected(
        &self,
        rev: &str,
        path: &str,
        max_commits: usize,
        selected: impl Fn(&str) -> bool,
    ) -> Result<Vec<(String, usize)>> {
        let rev = self.resolve(rev)?;
        let path = safe_path(path)?;
        let scope = self.scope()?;
        let scoped_path = format!("{scope}{path}");
        let max_commits = max_commits.clamp(1, 256);
        let out = run(
            &self.root,
            &[
                "-c",
                "i18n.logOutputEncoding=UTF-8",
                "log",
                "--no-relative",
                "-z",
                "--name-only",
                "--pretty=format:--memora-commit--",
                "-n",
                &max_commits.to_string(),
                &rev,
            ],
        )?;
        let text = String::from_utf8_lossy(&out);
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut current = BTreeSet::new();
        let flush = |current: &mut BTreeSet<String>, counts: &mut BTreeMap<String, usize>| {
            if current.contains(&scoped_path) && current.len() > 1 && current.len() <= 50 {
                for other in current.iter() {
                    if let Some(other) = other.strip_prefix(&scope)
                        && other != path
                        && selected(other)
                    {
                        *counts.entry(other.to_owned()).or_default() += 1;
                    }
                }
            }
            current.clear();
        };
        for token in text.split('\0') {
            let token = token.trim_start_matches('\n');
            if token.is_empty() {
                continue;
            }
            if token == "--memora-commit--" || token.starts_with("--memora-commit--") {
                flush(&mut current, &mut counts);
                let rest = token.trim_start_matches("--memora-commit--").trim();
                if !rest.is_empty() {
                    current.insert(rest.to_owned());
                }
                continue;
            }
            current.insert(token.to_owned());
        }
        flush(&mut current, &mut counts);
        let mut ranked: Vec<_> = counts.into_iter().collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        ranked.truncate(16);
        Ok(ranked)
    }

    /// Count file pairs that changed together in the same commits.
    pub fn cochange_pairs(
        &self,
        rev: &str,
        paths: &BTreeSet<String>,
        max_commits: usize,
    ) -> Result<Vec<(String, String, usize)>> {
        let rev = self.resolve(rev)?;
        let scope = self.scope()?;
        let max_commits = max_commits.clamp(1, 256);
        let out = run(
            &self.root,
            &[
                "-c",
                "i18n.logOutputEncoding=UTF-8",
                "log",
                "--no-relative",
                "-z",
                "--name-only",
                "--pretty=format:--memora-commit--",
                "-n",
                &max_commits.to_string(),
                &rev,
            ],
        )?;
        let text = String::from_utf8_lossy(&out);
        let mut counts: BTreeMap<(String, String), usize> = BTreeMap::new();
        let mut current = BTreeSet::new();
        let mut flush = |current: &mut BTreeSet<String>| {
            if current.len() <= 1 || current.len() > 50 {
                current.clear();
                return;
            }
            let selected = current
                .iter()
                .filter_map(|path| path.strip_prefix(&scope))
                .filter(|path| paths.contains(*path))
                .collect::<Vec<_>>();
            for left in 0..selected.len() {
                for right in (left + 1)..selected.len() {
                    *counts
                        .entry((selected[left].to_owned(), selected[right].to_owned()))
                        .or_default() += 1;
                }
            }
            current.clear();
        };
        for token in text.split('\0') {
            let token = token.trim_start_matches('\n');
            if token.is_empty() {
                continue;
            }
            if token == "--memora-commit--" || token.starts_with("--memora-commit--") {
                flush(&mut current);
                let rest = token.trim_start_matches("--memora-commit--").trim();
                if !rest.is_empty() {
                    current.insert(rest.to_owned());
                }
                continue;
            }
            current.insert(token.to_owned());
        }
        flush(&mut current);
        let mut pairs = counts
            .into_iter()
            .map(|((left, right), count)| (left, right, count))
            .collect::<Vec<_>>();
        pairs.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)).then(a.1.cmp(&b.1)));
        pairs.truncate(4096);
        Ok(pairs)
    }
}

/// Only the parents of the checked-out snapshot and their ancestors. Exclude
/// merges, roots and shallow boundaries (their diff can be the entire tree).
pub(crate) fn prior_changes(root: &Path) -> Result<Vec<Vec<String>>> {
    use std::io::Read;
    use std::process::Stdio;
    const LIMIT: u64 = 512 * 1024;
    let mut child = git(root)
        .env("GIT_NO_LAZY_FETCH", "1")
        .args([
            "log",
            "--no-show-signature",
            "--relative",
            "--no-ext-diff",
            "--no-renames",
            "--min-parents=1",
            "--no-merges",
            "-160",
            "--name-only",
            "--format=%x00",
            "-z",
            "HEAD^@",
            "--",
        ])
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut data = Vec::new();
    let result = child
        .stdout
        .take()
        .unwrap()
        .take(LIMIT + 1)
        .read_to_end(&mut data);
    if result.is_err() || data.len() as u64 > LIMIT {
        let _ = child.kill();
    }
    let status = child.wait()?;
    result?;
    ensure!(
        status.success() && data.len() as u64 <= LIMIT,
        "history unavailable or too large"
    );
    let mut commits = Vec::new();
    let mut paths = Vec::new();
    for raw in data.split(|&b| b == 0) {
        if raw.is_empty() {
            if (2..=16).contains(&paths.len()) {
                commits.push(std::mem::take(&mut paths));
            }
            paths.clear();
        } else if paths.len() <= 16 {
            let raw = if paths.is_empty() {
                raw.strip_prefix(b"\n").unwrap_or(raw)
            } else {
                raw
            };
            paths.push(std::str::from_utf8(raw).unwrap_or_default().to_owned());
        }
    }
    Ok(commits)
}

impl GitRepo {
    /// Compare merge commits against their first parent. Keep paths relative
    /// to the selected directory even when it is below the repository root.
    pub(crate) fn lineage_stats(&self, commit: &CommitInfo) -> Result<Vec<(String, usize, usize)>> {
        let mut args = vec![
            "diff-tree",
            "--relative",
            "--root",
            "--no-commit-id",
            "--no-renames",
            "-r",
            "-z",
            "--numstat",
            "--no-ext-diff",
            "--no-textconv",
        ];
        if let Some(parent) = commit.parents.first() {
            args.push(parent);
        }
        args.extend([&commit.id, "--", "."]);
        Ok(run(&self.root, &args)?
            .split(|b| *b == 0)
            .filter_map(|b| std::str::from_utf8(b).ok())
            .filter_map(|line| {
                let mut parts = line.splitn(3, '\t');
                let added = parts.next()?.parse().ok()?;
                let removed = parts.next()?.parse().ok()?;
                let path = safe_path(parts.next()?).ok()?;
                Some((path.to_owned(), added, removed))
            })
            .collect())
    }

    pub(crate) fn rationale(&self, id: &str) -> Result<String> {
        let body = text(&self.root, &["show", "-s", "--format=%b", safe_ref(id)?])?;
        Ok(body
            .lines()
            .map(str::trim)
            .find(|s| !s.is_empty() && !s.contains('@') && !memora_storage::sensitive(s))
            .unwrap_or_default()
            .chars()
            .take(240)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_root_keeps_trailing_space() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo ");
        std::fs::create_dir(&root).unwrap();
        let status = Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(status.success());
        let canonical = root.canonicalize().unwrap();
        let repo = GitRepo::open(canonical.to_str().unwrap()).unwrap();
        assert_eq!(repo.worktree_root().unwrap(), canonical);
    }
}
