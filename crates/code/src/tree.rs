//! A cheap change detector for an open Git project. Metadata only wakes the
//! indexer. Digest reuse is scoped to a live watch or navigation session.
pub(super) mod visibility;
use crate::{RevisionPathRules, parse};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

// A subprocess inherited from a hook must still inspect the selected worktree.
fn git(root: &Path) -> Command {
    git_command(root, visibility::search_git())
}

/// Optional tail signal. A shallow checkout, detached root commit or missing
/// Git history simply contributes no changed paths. Never fetch missing objects.
#[cfg(feature = "local-model")]
pub(crate) fn last_change(project: &str) -> HashSet<String> {
    let Ok(out) = git(Path::new(project))
        .env("GIT_NO_LAZY_FETCH", "1")
        .args([
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--relative",
            "--name-only",
            "-z",
            "HEAD^",
            "HEAD",
            "--",
            ".",
        ])
        .output()
    else {
        return HashSet::new();
    };
    if !out.status.success() {
        return HashSet::new();
    }
    out.stdout
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .filter_map(|p| std::str::from_utf8(p).ok().map(str::to_owned))
        .collect()
}

fn git_command(root: &Path, program: &Path) -> Command {
    let mut git = Command::new(program);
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

/// Use the same allowlist for opening, watching, literal search and validating
/// hits. Git normally keeps tracked files even if an ignore rule now matches.
/// Explicitly subtract those, including force-added files. No untracked reads.
pub(super) fn visible(root: &Path, manifests: bool) -> Result<Option<(Vec<String>, usize)>> {
    list_visible(root, |path| working_graph_file(path, manifests))
}

fn working_graph_file(path: &Path, manifests: bool) -> bool {
    TrackedTree::supports(path)
        || manifests && (path.ends_with("Cargo.toml") || path.ends_with("go.mod"))
}

pub(super) fn list_visible(
    root: &Path,
    accept: impl Fn(&Path) -> bool,
) -> Result<Option<(Vec<String>, usize)>> {
    list_visible_with_rules(root, accept, None)
}

fn list_visible_with_rules(
    root: &Path,
    accept: impl Fn(&Path) -> bool,
    rules: Option<&RevisionPathRules>,
) -> Result<Option<(Vec<String>, usize)>> {
    let list = |extra: &[&str]| {
        let mut command = git(root);
        if rules.is_some() {
            // Provider exports with caller rules use repository ignore policy.
            command.args(["-c", "core.excludesFile="]);
        }
        let mut timer = crate::IndexTimer::start();
        let result = command
            .args(["ls-files", "--cached", "-z", "--deduplicate"])
            .args(extra)
            .args(["--", "."])
            .output()
            .context("git ls-files");
        timer.lap(
            if extra.is_empty() {
                "git.tracked"
            } else {
                "git.ignored"
            },
            1,
        );
        result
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
    let mut timer = crate::IndexTimer::start();
    let ignored = ignored.stdout.split(|&b| b == 0).collect::<HashSet<_>>();
    let mut paths = Vec::new();
    let mut skipped = 0;
    for bytes in tracked.stdout.split(|&b| b == 0).filter(|p| !p.is_empty()) {
        let Ok(path) = std::str::from_utf8(bytes) else {
            skipped += 1;
            continue;
        };
        if crate::vendored(path) {
            skipped += 1;
            continue;
        }
        if !accept(Path::new(path)) {
            continue;
        }
        let visible = rules
            .and_then(|rules| rules.explicit_verdict(Path::new(path)))
            .unwrap_or_else(|| !ignored.contains(bytes));
        if !visible {
            skipped += 1;
            continue;
        }
        paths.push(path.to_owned());
    }
    timer.lap("git.filter", paths.len());
    Ok(Some((paths, skipped)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    modified: SystemTime,
    len: u64,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

#[derive(PartialEq, Eq)]
pub struct TrackedTree {
    pub(super) root: PathBuf,
    pub(super) repository: [u8; 32],
    pub(super) files: Vec<(String, Option<Stamp>)>,
    manifests: Vec<(String, Option<Stamp>)>,
    pub(super) skipped: usize,
}

/// Ephemeral evidence for one watch or task session. Never persisted across
/// opens. A different database digest or parser forces a fresh read.
#[derive(Default)]
pub struct FileChecks {
    root: PathBuf,
    repository: [u8; 32],
    checked: HashMap<String, (Stamp, String)>,
}

impl Stamp {
    pub(crate) fn reusable(self) -> bool {
        #[cfg(unix)]
        {
            // Do not reuse whole-second change times on coarse filesystems.
            self.identity.3 != 0
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    pub(crate) fn of(path: &Path) -> Result<Option<Self>> {
        match path.symlink_metadata() {
            Ok(m) if m.is_file() => {
                #[cfg(unix)]
                use std::os::unix::fs::MetadataExt;
                Ok(Some(Self {
                    modified: m.modified()?,
                    len: m.len(),
                    #[cfg(unix)]
                    identity: (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()),
                }))
            }
            Ok(_) => Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}

impl FileChecks {
    pub(super) fn record(
        tree: &TrackedTree,
        hashes: &std::collections::BTreeMap<String, String>,
    ) -> Self {
        let checked = tree
            .files
            .iter()
            .filter_map(|(path, stamp)| {
                let stamp = (*stamp).filter(|s| s.reusable())?;
                Some((path.clone(), (stamp, hashes.get(path)?.clone())))
            })
            .collect();
        Self {
            root: tree.root.clone(),
            repository: tree.repository,
            checked,
        }
    }
}

impl TrackedTree {
    /// Resolve the macOS launcher while the CLI opens storage. This does not
    /// enumerate files, run Git or retain any working-tree state.
    #[cfg(target_os = "macos")]
    pub fn prepare_search_git() {
        let _ = std::thread::Builder::new()
            .name("memora-git-resolve".into())
            .spawn(visibility::search_git);
    }

    pub fn supports(path: &Path) -> bool {
        parse::supports(path) || text_file(path)
    }

    pub fn read(project: &str) -> Result<Self> {
        Self::discover(project)?.context("code-index requires a Git working tree")
    }

    pub(super) fn read_for_graph(project: &str, rules: &RevisionPathRules) -> Result<Self> {
        Self::discover_with_rules(project, Some(rules), None)?
            .context("graph export requires a Git working tree")
    }

    /// A folder may be opened for memory only, outside any Git project.
    pub fn discover(project: &str) -> Result<Option<Self>> {
        Self::discover_with_rules(project, None, None)
    }

    pub(crate) fn task_tree(project: &str) -> Result<(Self, HashSet<String>)> {
        let mut allowed = HashSet::new();
        let tree = Self::discover_with_rules(project, None, Some(&mut allowed))?
            .context("task requires a Git working tree")?;
        Ok((tree, allowed))
    }

    fn discover_with_rules(
        project: &str,
        rules: Option<&RevisionPathRules>,
        mut allowed: Option<&mut HashSet<String>>,
    ) -> Result<Option<Self>> {
        let mut timer = crate::IndexTimer::start();
        let root = Path::new(project);
        ensure!(
            root.is_absolute() && root.canonicalize()? == root,
            "expected canonical project"
        );
        let Some((paths, skipped)) = list_visible_with_rules(
            root,
            |path| {
                working_graph_file(path, true)
                    || (allowed.is_some() && crate::navigation::text_path(path))
            },
            rules,
        )?
        else {
            return Ok(None);
        };
        let repository = crate::git::repository_key(root)?;
        timer.lap("tree.git", paths.len());
        let mut files = Vec::with_capacity(paths.len());
        let mut manifests = Vec::new();
        for path in paths {
            if let Some(paths) = allowed.as_deref_mut() {
                let p = Path::new(&path);
                if Self::supports(p) || crate::navigation::text_path(p) {
                    paths.insert(path.clone());
                }
                if !working_graph_file(p, true) {
                    continue;
                }
            }
            let stamp = match root.join(&path).symlink_metadata() {
                Ok(m) if m.is_file() => {
                    #[cfg(unix)]
                    use std::os::unix::fs::MetadataExt;
                    Some(Stamp {
                        modified: m.modified()?,
                        len: m.len(),
                        #[cfg(unix)]
                        identity: (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()),
                    })
                }
                Ok(_) => None,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.into()),
            };
            if Path::new(&path).ends_with("Cargo.toml") || Path::new(&path).ends_with("go.mod") {
                manifests.push((path, stamp));
            } else {
                files.push((path, stamp));
            }
        }
        timer.lap("tree.stat", files.len());
        Ok(Some(Self {
            root: root.into(),
            repository,
            files,
            manifests,
            skipped,
        }))
    }

    pub(super) fn manifests(&self) -> Result<Vec<(PathBuf, String)>> {
        let mut found = Vec::new();
        for (path, _) in &self.manifests {
            if let Some(src) = crate::read(&self.root, path)? {
                found.push((PathBuf::from(path), src));
            }
        }
        Ok(found)
    }

    pub(super) fn snapshot_paths(&self) -> impl Iterator<Item = &str> {
        self.files
            .iter()
            .chain(&self.manifests)
            .map(|(path, _)| path.as_str())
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
                stamp.map(|s| (std::cmp::Reverse(s.modified), path.as_str()))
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

pub(super) fn record_package(
    db: &rusqlite::Connection,
    file: i64,
    package: Option<&str>,
) -> Result<()> {
    if let Some(package) = package.filter(|name| !memora_storage::sensitive(name)) {
        db.prepare_cached("INSERT INTO code_package(file,package) VALUES(?,?)")?
            .execute(rusqlite::params![file, package])?;
    }
    Ok(())
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct ParsedFile {
    pub digest: String,
    pub symbols: Vec<parse::Symbol>,
    pub imports: Vec<crate::imports::Import>,
    #[serde(default)]
    pub impls: Vec<parse::TraitImpl>,
    #[serde(default)]
    pub package: Option<String>,
}

pub const MARKDOWN_EXTENSIONS: &[&str] = &["md", "mdx", "markdown", "qmd", "skill"];

/// The index applies its regular size, visibility and text checks to each file.
pub fn text_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            MARKDOWN_EXTENSIONS
                .iter()
                .any(|supported| ext.eq_ignore_ascii_case(supported))
        })
}

pub(super) enum Change {
    Document {
        digest: String,
        src: String,
    },
    Skipped,
    Unchanged,
    Updated(
        crate::blob::Key,
        ParsedFile,
        Vec<u8>,
        Vec<crate::trigram::PreparedSegment>,
    ),
    Cached(i64),
}

impl TrackedTree {
    // Use independent parsers and a bounded read-ahead per core. Only the
    // caller writes SQLite, always in Git order (including after cancellation).
    pub(super) fn parse_files(
        &self,
        cache: &crate::blob::Cache,
        previous: &std::collections::BTreeMap<String, String>,
        checks: Option<&FileChecks>,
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
            if text_file(Path::new(path)) {
                return Ok(Change::Document { digest, src });
            }
            let key = crate::blob::Key::new(path, &src, digest.clone());
            if let Some(id) = cache.lookup(&key) {
                timer.lap("file.blob_hit", 1);
                return Ok(Change::Cached(id));
            }
            let parsed =
                parse::extract_path_with(Path::new(path), &src, parse::ExtractMode::Index)?;
            timer.lap("file.parse", 1);
            let parsed = ParsedFile {
                digest,
                symbols: parsed.symbols,
                imports: parsed.imports,
                impls: parsed.impls,
                package: parsed.package,
            };
            let payload = serde_json::to_vec(&parsed)?;
            let segments = crate::trigram::prepare(&self.repository, &parsed)?;
            Ok(Change::Updated(key, parsed, payload, segments))
        };
        let checks = checks.filter(|c| self.root == c.root && self.repository == c.repository);
        let mut pending = Vec::new();
        for (path, stamp) in &self.files {
            if let Some(stamp) = stamp
                && let Some((old, digest)) = checks.and_then(|c| c.checked.get(path))
                && old == stamp
                && previous.get(path) == Some(digest)
            {
                accept(path, Change::Unchanged)?;
            } else {
                pending.push(path.as_str());
            }
        }
        let lanes = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(8);
        if lanes == 1 || pending.len() < 32 {
            for path in pending {
                accept(path, parse_one(path)?)?;
            }
            return Ok(());
        }
        std::thread::scope(|scope| {
            let mut receivers = Vec::with_capacity(lanes);
            for i in 0..lanes {
                // Bound read-ahead so parsed files cannot accumulate without
                // limit while the single SQLite writer drains Git order.
                let (tx, rx) = std::sync::mpsc::sync_channel(lanes.saturating_mul(4).max(4));
                receivers.push(rx);
                let pending = &pending;
                scope.spawn(move || {
                    for path in pending.iter().skip(i).step_by(lanes) {
                        if tx.send(parse_one(path)).is_err() {
                            break;
                        }
                    }
                });
            }
            for (i, path) in pending.iter().enumerate() {
                accept(path, receivers[i % lanes].recv()??)?;
            }
            Ok(())
        })
    }
}
