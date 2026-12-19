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
    let mut git = Command::new("git");
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
    ] {
        git.env_remove(name);
    }
    git.current_dir(root)
        .args(["--no-optional-locks", "-c", "core.fsmonitor=false"]);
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

fn safe_path(path: &str) -> Result<&str> {
    ensure!(
        !path.is_empty()
            && !path.starts_with('-')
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

impl GitRepo {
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

    /// Stable identity for a linked-worktree repository. The common Git
    /// directory separates repositories without tying cache entries to one
    /// checkout path.
    pub(crate) fn repository_key(&self) -> Result<[u8; 32]> {
        let common = text(&self.root, &["rev-parse", "--git-common-dir"])?;
        let common = self.root.join(common).canonicalize()?;
        let mut hasher = blake3::Hasher::new();
        hasher.update(common.as_os_str().as_encoded_bytes());
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = common.metadata()?;
            hasher.update(&metadata.dev().to_le_bytes());
            hasher.update(&metadata.ino().to_le_bytes());
        }
        Ok(*hasher.finalize().as_bytes())
    }

    pub(crate) fn tree(&self, rev: &str) -> Result<String> {
        let rev = self.resolve(rev)?;
        text(&self.root, &["rev-parse", &format!("{rev}^{{tree}}")])
    }

    pub fn resolve(&self, rev: &str) -> Result<String> {
        let rev = safe_ref(rev)?;
        text(
            &self.root,
            &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
        )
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
        use std::io::{BufRead, BufReader, Read, Write};
        const MAX_BLOB: usize = 1_048_576;
        let rev = self.resolve(rev)?;
        let mut child = git(&self.root)
            .args(["cat-file", "--batch"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .context("git cat-file --batch")?;
        let mut stdin = child.stdin.take().context("git cat-file stdin")?;
        let requests = paths
            .iter()
            .map(|path| safe_path(path).map(|path| format!("{rev}:{path}")))
            .collect::<Result<Vec<_>>>()?;
        // Feed stdin while stdout is read. Writing every request first deadlocks
        // once git fills the stdout pipe and stops reading stdin.
        let writer = std::thread::spawn(move || -> Result<()> {
            for request in requests {
                writeln!(stdin, "{request}")?;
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
                    continue;
                }
                let size = header
                    .rsplit(' ')
                    .next()
                    .and_then(|s| s.parse::<usize>().ok())
                    .context("git cat-file header")?;
                if size > MAX_BLOB {
                    drain(&mut reader, size)?;
                    let mut newline = [0; 1];
                    reader.read_exact(&mut newline)?;
                    continue;
                }
                let mut buf = vec![0; size];
                reader.read_exact(&mut buf)?;
                let mut newline = [0; 1];
                reader.read_exact(&mut newline)?;
                if buf.contains(&0) {
                    continue;
                }
                if let Ok(src) = String::from_utf8(buf) {
                    found.insert(path.clone(), src);
                }
            }
            Ok(())
        })();
        let write_result = writer
            .join()
            .map_err(|_| anyhow::anyhow!("git cat-file writer panicked"))?;
        read_result?;
        write_result?;
        let status = child.wait()?;
        ensure!(status.success(), "git cat-file --batch failed");
        Ok(found)
    }

    pub fn blob(&self, rev: &str, path: &str) -> Result<Option<String>> {
        let rev = self.resolve(rev)?;
        let path = safe_path(path)?;
        let spec = format!("{rev}:{path}");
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
        let out = run(&self.root, &["ls-tree", "-r", "-z", "--name-only", &rev])?;
        let mut paths = Vec::new();
        for bytes in out.split(|b| *b == 0).filter(|p| !p.is_empty()) {
            let Ok(path) = std::str::from_utf8(bytes) else {
                continue;
            };
            let name = Path::new(path);
            if (name.ends_with("Cargo.toml")
                || name.file_name().and_then(|s| s.to_str()) == Some("go.mod"))
                && !skip_revision_path(path)
            {
                paths.push(path.to_owned());
            }
        }
        let blobs = self.blobs(&rev, &paths)?;
        Ok(paths
            .into_iter()
            .filter_map(|path| {
                blobs
                    .get(&path)
                    .cloned()
                    .map(|src| (std::path::PathBuf::from(path), src))
            })
            .collect())
    }

    pub fn source_files(&self, rev: &str) -> Result<Vec<String>> {
        let rev = self.resolve(rev)?;
        let out = run(&self.root, &["ls-tree", "-r", "-z", "--name-only", &rev])?;
        let mut paths = Vec::new();
        for bytes in out.split(|b| *b == 0).filter(|p| !p.is_empty()) {
            let Ok(path) = std::str::from_utf8(bytes) else {
                continue;
            };
            if !crate::vendored(path) && crate::parse::supports(Path::new(path)) {
                paths.push(path.to_owned());
            }
        }
        Ok(paths)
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
        let rev = self.resolve(rev)?;
        let path = safe_path(path)?;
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
            if current.contains(path) && current.len() > 1 && current.len() <= 50 {
                for other in current.iter() {
                    if other != path {
                        *counts.entry(other.clone()).or_default() += 1;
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
                .filter(|path| paths.contains(*path))
                .cloned()
                .collect::<Vec<_>>();
            for left in 0..selected.len() {
                for right in (left + 1)..selected.len() {
                    *counts
                        .entry((selected[left].clone(), selected[right].clone()))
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
