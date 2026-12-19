//! A cheap change detector for an open Git project. Metadata only wakes the
//! indexer. The content digest remains authoritative whenever we refresh.
use crate::parse;
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

// A subprocess inherited from a hook must still inspect the selected worktree.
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

/// Tracked Cargo manifests are not source files. Their path dependencies are
/// resolved during linking and their text is never indexed.
pub(super) fn cargo_manifests(root: &Path) -> Result<Vec<(PathBuf, String)>> {
    let out = git(root)
        .args(["ls-files", "--cached", "-z", "--deduplicate", "--", "."])
        .output()
        .context("git ls-files")?;
    ensure!(
        out.status.success(),
        "code-index requires a Git working tree"
    );
    let mut found = Vec::new();
    for bytes in out.stdout.split(|&b| b == 0).filter(|p| !p.is_empty()) {
        let Ok(path) = std::str::from_utf8(bytes) else {
            continue;
        };
        if !Path::new(path).ends_with("Cargo.toml") {
            continue;
        }
        if let Some(src) = crate::read(root, path)? {
            found.push((PathBuf::from(path), src));
        }
    }
    Ok(found)
}

/// Use the same allowlist for opening, watching, literal search and validating
/// hits. Git normally keeps tracked files even if an ignore rule now matches.
/// Explicitly subtract those, including force-added files. No untracked reads.
pub(super) fn visible(root: &Path) -> Result<Option<(Vec<String>, usize)>> {
    let list = |extra: &[&str]| {
        git(root)
            .args(["ls-files", "--cached", "-z", "--deduplicate"])
            .args(extra)
            .args(["--", "."])
            .output()
            .context("git ls-files")
    };
    // Recheck both lists on each query. Overlap the two independent Git
    // walks instead of caching visibility across .gitignore changes.
    let (tracked, ignored) = std::thread::scope(|scope| {
        let tracked = scope.spawn(|| list(&[]));
        let ignored = list(&["--ignored", "--exclude-standard"]);
        (tracked.join(), ignored)
    });
    let tracked = tracked.map_err(|_| anyhow::anyhow!("git file listing failed"))??;
    if !tracked.status.success() {
        return Ok(None);
    }
    let ignored = ignored?;
    ensure!(
        ignored.status.success(),
        "could not check ignored Git files"
    );
    let ignored = ignored.stdout.split(|&b| b == 0).collect::<HashSet<_>>();
    let mut paths = Vec::new();
    let mut skipped = 0;
    for bytes in tracked.stdout.split(|&b| b == 0).filter(|p| !p.is_empty()) {
        let Ok(path) = std::str::from_utf8(bytes) else {
            skipped += 1;
            continue;
        };
        if parse::grammar(Path::new(path)).is_none() || crate::vendored(path) {
            skipped += usize::from(crate::vendored(path));
            continue;
        }
        if ignored.contains(bytes) {
            skipped += 1;
            continue;
        }
        paths.push(path.to_owned());
    }
    Ok(Some((paths, skipped)))
}

// Linked worktrees share this directory. A matching remote or commit does not
// confer membership. Include filesystem identity on Unix to handle reclones.
fn repository_key(root: &Path) -> Result<[u8; 32]> {
    let out = git(root).args(["rev-parse", "--git-common-dir"]).output()?;
    ensure!(out.status.success(), "could not identify Git repository");
    let path = std::str::from_utf8(&out.stdout)?.trim_end_matches(['\r', '\n']);
    let common = root.join(path).canonicalize()?;
    let mut hash = blake3::Hasher::new();
    hash.update(common.as_os_str().as_encoded_bytes());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = common.metadata()?;
        hash.update(&meta.dev().to_le_bytes());
        hash.update(&meta.ino().to_le_bytes());
    }
    Ok(*hash.finalize().as_bytes())
}

#[derive(PartialEq, Eq)]
pub struct TrackedTree {
    pub(super) root: PathBuf,
    pub(super) repository: [u8; 32],
    pub(super) files: Vec<(String, Option<(SystemTime, u64)>)>,
    pub(super) skipped: usize,
}

impl TrackedTree {
    pub fn read(project: &str) -> Result<Self> {
        Self::discover(project)?.context("code-index requires a Git working tree")
    }

    /// A folder may be opened for memory only, outside any Git project.
    pub fn discover(project: &str) -> Result<Option<Self>> {
        let mut timer = crate::IndexTimer::start();
        let root = Path::new(project);
        ensure!(
            root.is_absolute() && root.canonicalize()? == root,
            "expected canonical project"
        );
        let Some((paths, skipped)) = visible(root)? else {
            return Ok(None);
        };
        let repository = repository_key(root)?;
        timer.lap("tree.git", paths.len());
        let mut files = Vec::with_capacity(paths.len());
        for path in paths {
            let stamp = match root.join(&path).symlink_metadata() {
                Ok(m) if m.is_file() => Some((m.modified()?, m.len())),
                Ok(_) => None,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.into()),
            };
            files.push((path, stamp));
        }
        timer.lap("tree.stat", files.len());
        Ok(Some(Self {
            root: root.into(),
            repository,
            files,
            skipped,
        }))
    }

    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Break timestamp ties by the stable Git path order.
    pub fn recent(&self, limit: usize) -> Vec<&str> {
        let mut files = self
            .files
            .iter()
            .filter_map(|(path, stamp)| {
                stamp.map(|(time, _)| (std::cmp::Reverse(time), path.as_str()))
            })
            .collect::<Vec<_>>();
        files.sort_unstable();
        files
            .into_iter()
            .take(limit)
            .map(|(_, path)| path)
            .collect()
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct ParsedFile {
    pub digest: String,
    pub symbols: Vec<parse::Symbol>,
    pub imports: Vec<crate::imports::Import>,
}

pub(super) enum Change {
    Skipped,
    Unchanged,
    Updated(crate::blob::Key, ParsedFile),
    Cached(i64),
}

impl TrackedTree {
    // Use independent parsers and a bounded read-ahead per core. Only the
    // caller writes SQLite, always in Git order (including after cancellation).
    pub(super) fn parse_files(
        &self,
        cache: &crate::blob::Cache,
        previous: &std::collections::BTreeMap<String, String>,
        mut accept: impl FnMut(&str, Change) -> Result<()>,
    ) -> Result<()> {
        let parse_one = |path: &str| -> Result<Change> {
            let mut timer = crate::IndexTimer::start();
            let Some(src) = crate::read(&self.root, path)? else {
                return Ok(Change::Skipped);
            };
            let digest = crate::digest(&src);
            timer.lap("file.read_hash", 1);
            if previous.get(path) == Some(&digest) {
                return Ok(Change::Unchanged);
            }
            let key = crate::blob::Key::new(path, &src, digest.clone());
            if let Some(id) = cache.lookup(&key) {
                timer.lap("file.blob_hit", 1);
                return Ok(Change::Cached(id));
            }
            let language = parse::grammar(Path::new(path)).context("unsupported tracked source")?;
            let extended = !matches!(
                crate::identity::language(path),
                "Rust" | "JavaScript" | "TypeScript" | "Python"
            );
            let (symbols, imports) = parse::extract_with(language, &src, extended)?;
            timer.lap("file.parse", 1);
            Ok(Change::Updated(
                key,
                ParsedFile {
                    digest,
                    symbols,
                    imports,
                },
            ))
        };
        let lanes = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(4);
        if lanes == 1 || self.files.len() < 32 {
            for (path, _) in &self.files {
                accept(path, parse_one(path)?)?;
            }
            return Ok(());
        }
        std::thread::scope(|scope| {
            let mut receivers = Vec::with_capacity(lanes);
            for i in 0..lanes {
                let (tx, rx) = std::sync::mpsc::sync_channel(2);
                receivers.push(rx);
                scope.spawn(move || {
                    for (path, _) in self.files.iter().skip(i).step_by(lanes) {
                        if tx.send(parse_one(path)).is_err() {
                            break;
                        }
                    }
                });
            }
            for (i, (path, _)) in self.files.iter().enumerate() {
                accept(path, receivers[i % lanes].recv()??)?;
            }
            Ok(())
        })
    }
}
