//! Explicit device-wide discovery. Keep bodies out of the catalog, including
//! unrecognized lines. The caller chooses exact working directories to ingest.
use crate::collect::{Format, Inventory, opencode_paths, withdraw};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
use walkdir::WalkDir;

#[derive(Default, Serialize)]
pub struct Catalog {
    pub folders: Vec<Folder>,
    pub agents: BTreeMap<String, usize>,
    pub skipped: usize,
    pub cached: usize,
    pub errors: usize,
}

#[derive(Serialize, Clone)]
pub struct Folder {
    pub path: String,
    pub name: String,
    pub repository: String,
    pub agents: BTreeMap<String, usize>,
    pub sessions: usize,
    pub modified: u64,
    pub imported: bool,
    /// Identity of the displayed set of provider sessions and bindings.
    /// New messages within a selected session are intentionally allowed.
    pub snapshot: String,
    #[serde(skip)]
    files: BTreeSet<(String, PathBuf)>,
    #[serde(skip)]
    pub(crate) reassigned: BTreeSet<PathBuf>,
}

impl Folder {
    fn new(path: &str) -> Self {
        let dir = Path::new(path);
        Self {
            path: path.into(),
            name: dir
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            repository: repository(dir).to_string_lossy().into_owned(),
            agents: BTreeMap::new(),
            sessions: 0,
            modified: 0,
            imported: false,
            snapshot: String::new(),
            files: BTreeSet::new(),
            reassigned: BTreeSet::new(),
        }
    }
    pub(crate) fn inventory(&self) -> Result<Inventory> {
        let mut inv = Inventory::default();
        for (agent, file) in &self.files {
            ensure!(
                file.is_file() && !file.ancestors().any(Path::is_symlink),
                "来源已变更，请重新扫描"
            );
            inv.add(
                agent,
                file.clone(),
                if agent == "opencode" {
                    Format::OpenCode
                } else {
                    Format::Session
                },
            );
        }
        Ok(inv)
    }
}

// Group only for presentation. Never use the Git common directory to grant
// access to another working tree or to route a message to a different cwd.
pub fn repository(dir: &Path) -> PathBuf {
    for root in dir.ancestors() {
        let git = root.join(".git");
        if git.is_dir() {
            return root.into();
        }
        if !git.is_file() {
            continue;
        }
        if let Some(common) = linked_root(&git) {
            return common;
        }
        return root.into();
    }
    dir.into()
}
fn linked_root(git: &Path) -> Option<PathBuf> {
    fn read(path: &Path) -> Option<String> {
        if path.is_symlink() || !path.is_file() || path.metadata().ok()?.len() > 4096 {
            return None;
        }
        Some(fs::read_to_string(path).ok()?.trim().to_string())
    }
    let admin = git
        .parent()?
        .join(read(git)?.strip_prefix("gitdir: ")?)
        .canonicalize()
        .ok()?;
    let common = admin
        .join(read(&admin.join("commondir"))?)
        .canonicalize()
        .ok()?;
    if common.file_name()? != ".git"
        || admin.parent()? != common.join("worktrees")
        || admin
            .join(read(&admin.join("gitdir"))?)
            .canonicalize()
            .ok()?
            != git
    {
        return None;
    }
    Some(common.parent()?.into())
}

#[derive(Deserialize, Default)]
struct Header {
    cwd: Option<String>,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    id: Option<String>,
    payload: Option<Meta>,
}
#[derive(Deserialize)]
struct Meta {
    cwd: Option<String>,
    id: Option<String>,
}

fn header(file: &Path, agent: &str) -> Result<Option<(String, String)>> {
    let mut input = BufReader::new(fs::File::open(file)?.take(256 * 1024));
    let mut line = Vec::new();
    for _ in 0..32 {
        line.clear();
        input.read_until(b'\n', &mut line)?;
        if !line.ends_with(b"\n") {
            break;
        }
        let Ok(row) = serde_json::from_slice::<Header>(&line) else {
            continue;
        };
        let (cwd, id) = match (agent, row.payload) {
            ("codex", Some(m)) => (m.cwd, m.id),
            ("pi", _) => (row.cwd, row.id),
            (_, payload) => (
                row.cwd.or_else(|| payload.and_then(|p| p.cwd)),
                row.session_id,
            ),
        };
        if let Some(cwd) = cwd {
            return Ok(Some((
                cwd,
                id.filter(|s| !s.is_empty() && s.len() <= 160)
                    .unwrap_or_else(|| file.to_string_lossy().into_owned()),
            )));
        }
    }
    Ok(None)
}

pub fn managed(agent: &str, file: &Path) -> bool {
    (agent == "opencode" && file.extension().is_some_and(|x| x == "db"))
        || (file.extension().is_some_and(|x| x == "jsonl")
            && !file
                .components()
                .any(|c| c.as_os_str() == "archived_sessions"))
}

fn bindings(db: &Connection) -> Result<Vec<(String, String, String)>> {
    Ok(db
        .prepare("SELECT project,agent,path FROM source_cursor")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

/// Withdraw imported session evidence. Reviewed records retain their audit
/// trail and immediately lose any support supplied only by these streams.
pub fn detach(db: &mut Connection, project: &str) -> Result<usize> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut removed = 0;
    for (dir, agent, file) in bindings(&tx)? {
        if dir != project || !managed(&agent, Path::new(&file)) {
            continue;
        }
        withdraw(&tx, project, &agent, &file)?;
        tx.execute("UPDATE source_binding SET generation=generation+1 WHERE project=? AND agent=? AND path=?",params![project,agent,file])?;
        removed += tx.execute(
            "DELETE FROM source_cursor WHERE project=? AND agent=? AND path=?",
            params![project, agent, file],
        )?;
    }
    tx.commit()?;
    Ok(removed)
}

#[derive(Clone, Copy, Default)]
struct Activity {
    score: f64,
    latest: u64,
    count: usize,
}
impl Activity {
    fn compare(self, other: Self) -> std::cmp::Ordering {
        other
            .score
            .total_cmp(&self.score)
            .then_with(|| other.latest.cmp(&self.latest))
            .then_with(|| other.count.cmp(&self.count))
    }
}

#[derive(Default)]
struct Builder {
    folders: BTreeMap<String, Folder>,
    sessions: BTreeMap<(String, String, String), u64>,
    report: Catalog,
    valid: BTreeMap<String, bool>,
}
impl Builder {
    fn add(&mut self, home: &Path, cwd: &str, agent: &str, file: &Path, id: String, modified: u64) {
        if !*self.valid.entry(cwd.to_owned()).or_insert_with(|| {
            let p = Path::new(cwd);
            p.is_absolute()
                && p.parent().is_some()
                && p != home
                && p.is_dir()
                && p.canonicalize().is_ok_and(|real| real == p)
        }) {
            self.report.skipped += 1;
            return;
        }
        let f = self
            .folders
            .entry(cwd.into())
            .or_insert_with(|| Folder::new(cwd));
        f.files.insert((agent.into(), file.into()));
        f.modified = f.modified.max(modified);
        use std::collections::btree_map::Entry;
        let entry = self.sessions.entry((cwd.into(), agent.into(), id));
        if let Entry::Vacant(first) = entry {
            first.insert(modified);
            f.sessions += 1;
            *f.agents.entry(agent.into()).or_default() += 1;
            *self.report.agents.entry(agent.into()).or_default() += 1;
        } else {
            entry.and_modify(|at| *at = (*at).max(modified));
        }
    }

    fn finish(mut self, now: u64) -> Catalog {
        // Count each provider session once. A new turn should refresh only its
        // session, not every old conversation in the same working directory.
        const WEEK: f64 = 7. * 24. * 3600.;
        let mut directories = BTreeMap::<String, Activity>::new();
        let mut scopes = BTreeMap::<String, blake3::Hasher>::new();
        for ((path, agent, id), at) in self.sessions {
            let scope = scopes.entry(path.clone()).or_default();
            scope
                .update(agent.as_bytes())
                .update(&[0])
                .update(id.as_bytes())
                .update(&[0]);
            let age = now.saturating_sub(at);
            let weight = if at == 0 {
                0.
            } else {
                (-(age as f64) / WEEK).exp2()
            };
            directories.entry(path).or_default().score += weight;
        }
        let mut repositories = BTreeMap::<String, Activity>::new();
        self.report.folders = self.folders.into_values().collect();
        for f in &mut self.report.folders {
            let mut scope = scopes.remove(&f.path).unwrap_or_default();
            for (agent, file) in &f.files {
                scope
                    .update(agent.as_bytes())
                    .update(&[0])
                    .update(file.as_os_str().as_encoded_bytes())
                    .update(&[0]);
            }
            f.snapshot = scope.finalize().to_hex().to_string();
            let dir = directories.entry(f.path.clone()).or_default();
            dir.latest = f.modified.min(now);
            dir.count = f.sessions;
            let repo = repositories.entry(f.repository.clone()).or_default();
            repo.score += dir.score;
            repo.latest = repo.latest.max(dir.latest);
            repo.count += dir.count;
        }
        // Both clients group by first appearance. Keep whole repositories
        // contiguous, then use the same ordering within each repository.
        self.report.folders.sort_by(|a, b| {
            repositories[&a.repository]
                .compare(repositories[&b.repository])
                .then_with(|| a.repository.cmp(&b.repository))
                .then_with(|| directories[&a.path].compare(directories[&b.path]))
                .then_with(|| a.path.cmp(&b.path))
        });
        self.report
    }
    fn opencode(&mut self, home: &Path, path: &Path) -> Result<()> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let mut stmt = if db
            .prepare("SELECT time_updated FROM session LIMIT 0")
            .is_ok()
        {
            db.prepare("SELECT directory,id,time_updated FROM session")?
        } else {
            db.prepare("SELECT directory,id,NULL FROM session")?
        };
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let Some(cwd) = row.get::<_, Option<String>>(0)? else {
                continue;
            };
            self.add(
                home,
                &cwd,
                "opencode",
                path,
                row.get(1)?,
                row.get::<_, Option<i64>>(2)?.unwrap_or(0).max(0) as u64 / 1000,
            );
        }
        Ok(())
    }
}

pub fn ensure_schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS session_catalog(
        agent TEXT NOT NULL,path TEXT NOT NULL,stamp TEXT NOT NULL,cwd TEXT NOT NULL,
        native_id TEXT NOT NULL,PRIMARY KEY(agent,path));",
    )?;
    Ok(())
}

pub fn discover(db: &Connection, home: &Path, registered: &[String]) -> Result<Catalog> {
    ensure_schema(db)?;
    let canonical_home = home.canonicalize().unwrap_or_else(|_| home.into());
    let home = canonical_home.as_path();
    let mut b = Builder::default();
    let mut seen = BTreeSet::new();
    let mut changes = vec![];
    let mut lookup = db.prepare(
        "SELECT cwd,native_id FROM session_catalog WHERE agent=? AND path=? AND stamp=?",
    )?;
    for (agent, root, depth) in [
        ("codex", ".codex/sessions", 5),
        ("pi", ".pi/agent/sessions", 2),
        ("claude", ".claude/projects", 2),
        ("qoder", ".qoder/projects", 3),
    ] {
        let base = home.join(root);
        if !base.exists() || base.ancestors().any(Path::is_symlink) {
            continue;
        }
        for item in WalkDir::new(&base).max_depth(depth) {
            let Ok(entry) = item else {
                b.report.errors += 1;
                continue;
            };
            let file = entry.path();
            if !entry.file_type().is_file() || file.extension().is_none_or(|x| x != "jsonl") {
                continue;
            }
            if agent == "qoder"
                && entry.depth() == 3
                && file
                    .parent()
                    .and_then(Path::file_name)
                    .is_none_or(|n| n != "transcript")
            {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                b.report.errors += 1;
                continue;
            };
            let Some(path) = file.to_str() else { continue };
            let Ok(at) = meta
                .modified()
                .and_then(|m| m.duration_since(UNIX_EPOCH).map_err(std::io::Error::other))
            else {
                continue;
            };
            let stamp = format!("{}:{}", meta.len(), at.as_nanos());
            #[cfg(unix)]
            let stamp = {
                use std::os::unix::fs::MetadataExt;
                format!(
                    "{stamp}:{}:{}:{}:{}",
                    meta.dev(),
                    meta.ino(),
                    meta.ctime(),
                    meta.ctime_nsec()
                )
            };
            let cached = lookup
                .query_row(params![agent, path, stamp], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .optional()?;
            let (cwd, id) = if let Some(pair) = cached {
                b.report.cached += 1;
                pair
            } else {
                let pair = match header(file, agent) {
                    Ok(Some(pair)) => pair,
                    Ok(None) => {
                        b.report.skipped += 1;
                        continue;
                    }
                    Err(_) => {
                        b.report.errors += 1;
                        continue;
                    }
                };
                changes.push((agent, path.to_owned(), stamp, pair.clone()));
                pair
            };
            seen.insert(path.to_owned());
            b.add(home, &cwd, agent, file, id, at.as_secs());
        }
    }
    let tx = db.unchecked_transaction()?;
    for (agent, path, stamp, (cwd, id)) in changes {
        tx.execute(
            "INSERT OR REPLACE INTO session_catalog VALUES(?,?,?,?,?)",
            params![agent, path, stamp, cwd, id],
        )?;
    }
    let stale = tx
        .prepare("SELECT path FROM session_catalog")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for path in stale {
        if !seen.contains(&path) {
            tx.execute("DELETE FROM session_catalog WHERE path=?", [path])?;
        }
    }
    tx.commit()?;
    let mut databases = BTreeSet::new();
    for path in opencode_paths(home) {
        if !path.is_file() || path.ancestors().any(Path::is_symlink) {
            continue;
        }
        if b.opencode(home, &path).is_err() {
            b.report.errors += 1
        } else {
            databases.insert(path);
        }
    }
    for (cwd, agent, file) in bindings(db)? {
        if managed(&agent, Path::new(&file)) {
            let f = b
                .folders
                .entry(cwd.clone())
                .or_insert_with(|| Folder::new(&cwd));
            f.imported = true;
            // A shared SQLite file can lose its last session for this cwd.
            // Re-query the scoped snapshot even when the new catalog is empty.
            if databases.contains(Path::new(&file)) && agent == "opencode" {
                f.files.insert((agent, file.into()));
            } else if seen.contains(&file) && !f.files.contains(&(agent, PathBuf::from(&file))) {
                f.reassigned.insert(file.into());
            }
        }
    }
    // Cursor transcripts lack cwd. Never guess an absolute path by reversing
    // a lossy slug. Match only one known, unambiguous working directory.
    let mut slugs = BTreeMap::<String, BTreeSet<String>>::new();
    for cwd in b.folders.keys().chain(registered.iter()) {
        slugs
            .entry(
                memora_storage::project_slug(cwd)
                    .trim_start_matches('-')
                    .into(),
            )
            .or_default()
            .insert(cwd.clone());
    }
    for (slug, dirs) in slugs {
        if dirs.len() != 1 {
            continue;
        }
        let root = home
            .join(".cursor/projects")
            .join(slug)
            .join("agent-transcripts");
        if !root.is_dir() || root.ancestors().any(Path::is_symlink) {
            continue;
        }
        for e in WalkDir::new(root).max_depth(2).into_iter().flatten() {
            if !e.file_type().is_file() || e.path().extension().is_none_or(|x| x != "jsonl") {
                continue;
            }
            let at = e
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |x| x.as_secs());
            b.add(
                home,
                dirs.first().unwrap(),
                "cursor",
                e.path(),
                e.file_name().to_string_lossy().into_owned(),
                at,
            );
        }
    }
    let now = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_secs();
    Ok(b.finish(now))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn session_age_volume_and_repository_activity_are_combined() {
        let home = tempfile::tempdir().unwrap();
        let mut b = Builder::default();
        let now = 1_800_000_000;
        let week = 7 * 86400;
        let mut add = |name: &str, repo: &str, n: u64, age: u64| {
            let dir = home.path().join(name);
            fs::create_dir_all(&dir).unwrap();
            let path = dir.canonicalize().unwrap();
            let cwd = path.to_str().unwrap();
            for i in 0..n {
                b.add(
                    home.path(),
                    cwd,
                    "codex",
                    &dir.join("file"),
                    i.to_string(),
                    now - age,
                );
            }
            b.folders.get_mut(cwd).unwrap().repository = repo.into();
        };
        add("fresh", "fresh", 2, 0);
        add("full", "full", 5, week);
        add("old", "old", 100, week * 10);
        add("old", "old", 1, 0); // A duplicate refreshes just one session.
        add("other", "other", 4, week);
        add("main", "repo", 2, 0);
        add("linked", "repo", 3, week);
        let report = b.finish(now);
        let names: Vec<_> = report.folders.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["main", "linked", "full", "fresh", "other", "old"]);
        assert_eq!(report.folders.last().unwrap().sessions, 100);
    }
}
