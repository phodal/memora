//! Local source discovery and atomic per-stream synchronization.
use crate::{SourceStore, observe};
use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::HashSet,
    fs::File,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};
use walkdir::WalkDir;

#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Format {
    Session,
    Rules,
    Notebook,
    CodexIndex,
    OpenCode,
}
#[derive(Debug, Serialize)]
pub struct Source {
    pub agent: String,
    pub path: PathBuf,
    format: Format,
}
#[derive(Debug, Serialize, Default)]
pub struct Inventory {
    pub sources: Vec<Source>,
    pub errors: Vec<String>,
}
#[derive(Debug, Default, Serialize)]
pub struct Scan {
    pub discovered: usize,
    pub unchanged: usize,
    pub snapshots: usize,
    pub appended: usize,
    pub withdrawn: usize,
    pub observations: usize,
    pub skipped: usize,
    pub unfinished: usize,
    pub errors: Vec<String>,
}
pub(crate) struct Record {
    pub text: String,
    pub role: String,
    pub position: String,
    pub time: Option<String>,
    pub kind: Option<&'static str>,
}
struct Checkpoint {
    hash: String,
    offset: usize,
    cwd: Option<String>,
}

mod fast;
use fast::{irrelevant, stamp};

fn reader(path: &Path) -> Result<Box<dyn BufRead>> {
    let f = File::open(path)?;
    if path.extension().is_some_and(|x| x == "zst") {
        Ok(Box::new(BufReader::new(zstd::Decoder::new(f)?)))
    } else {
        Ok(Box::new(BufReader::with_capacity(128 * 1024, f)))
    }
}

/// Re-read one imported source record by agent, path and stored position.
/// JSONL offsets are decompressed when the path ends in `.zst`.
pub fn extract_evidence_text(agent: &str, path: &Path, position: &str) -> Result<Option<String>> {
    if !path.exists() {
        return Ok(None);
    }
    if agent == "opencode" || path.extension().is_some_and(|ext| ext == "db") {
        return extract_opencode(path, position);
    }
    let mut bytes = Vec::new();
    reader(path)?.read_to_end(&mut bytes)?;
    if let Some(offset) = position.strip_prefix("byte:") {
        let offset: usize = offset.parse().unwrap_or(usize::MAX);
        if offset >= bytes.len() {
            return Ok(None);
        }
        let line = bytes[offset..]
            .split_inclusive(|b| *b == b'\n')
            .next()
            .unwrap_or(&bytes[offset..]);
        let row: Value = match serde_json::from_slice(line) {
            Ok(row) => row,
            Err(_) => return Ok(None),
        };
        let mut cwd = None;
        if let Some(record) = message(agent, &row, &mut cwd, "", offset) {
            return Ok(Some(record.text));
        }
        return Ok(extract_json_text(agent, &row));
    }
    if let Some(line_no) = position.strip_prefix("line:") {
        let line_no: usize = line_no.parse().unwrap_or(0);
        let text = std::str::from_utf8(&bytes)?;
        if let Some(line) = text.lines().nth(line_no.saturating_sub(1)) {
            return Ok(Some(line.trim_start_matches("- ").to_owned()));
        }
        return Ok(None);
    }
    Ok(None)
}

fn extract_json_text(agent: &str, row: &Value) -> Option<String> {
    let body = match agent {
        "codex" => &row["payload"],
        "pi" | "claude" | "qoder" | "cursor" => row.get("message").unwrap_or(row),
        _ => row,
    };
    let content = body.get("content").or_else(|| row.get("content"))?;
    let text = match content.as_str() {
        Some(s) => s.to_string(),
        None => content
            .as_array()?
            .iter()
            .filter(|b| {
                matches!(
                    b["type"].as_str(),
                    Some("text" | "input_text" | "output_text")
                )
            })
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    };
    if text.trim().is_empty() {
        None
    } else {
        Some(text)
    }
}

fn extract_opencode(path: &Path, position: &str) -> Result<Option<String>> {
    let Some((session, part)) = position.split_once(':') else {
        return Ok(None);
    };
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    Ok(db
        .query_row(
            "SELECT json_extract(p.data,'$.text') FROM part p
             WHERE p.session_id=? AND p.id=?",
            params![session, part],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten())
}
impl Inventory {
    pub(crate) fn add(&mut self, agent: &str, path: PathBuf, format: Format) {
        if path.is_file() && !path.is_symlink() {
            self.sources.push(Source {
                agent: agent.into(),
                path,
                format,
            });
        }
    }
    fn tree(
        &mut self,
        agent: &str,
        root: PathBuf,
        format: Format,
        depth: usize,
        archives: bool,
        project: &str,
    ) {
        if !root.exists() || root.is_symlink() {
            return;
        }
        for entry in WalkDir::new(&root).max_depth(depth).sort_by_file_name() {
            let e = match entry {
                Ok(e) => e,
                Err(err) => {
                    self.errors.push(err.to_string());
                    continue;
                }
            };
            if !e.file_type().is_file() {
                continue;
            }
            let name = e.file_name().to_string_lossy();
            if format == Format::Session {
                if !(name.ends_with(".jsonl") || archives && name.ends_with(".jsonl.zst")) {
                    continue;
                }
                if agent == "codex" || agent == "pi" {
                    let mut header = String::new();
                    match reader(e.path()).and_then(|mut r| Ok(r.read_line(&mut header)?)) {
                        Ok(0) => continue,
                        Err(err) => {
                            self.errors.push(format!("{}: {err}", e.path().display()));
                            continue;
                        }
                        _ => {}
                    }
                    if !header.ends_with('\n') {
                        continue;
                    }
                    let Ok(v) = serde_json::from_str::<Value>(&header) else {
                        self.errors
                            .push(format!("invalid header: {}", e.path().display()));
                        continue;
                    };
                    if v.get("payload").unwrap_or(&v)["cwd"].as_str() != Some(project) {
                        continue;
                    }
                }
            } else if !name.ends_with(".md") && !name.ends_with(".mdc") {
                continue;
            }
            self.add(agent, e.into_path(), format);
        }
    }
}
pub(crate) fn opencode_paths(home: &Path) -> Vec<PathBuf> {
    let opencode = home.join(".local/share/opencode/opencode.db");
    let mut paths = vec![opencode.clone()];
    if std::env::home_dir().as_deref() == Some(home) {
        #[cfg(not(windows))]
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
        {
            let path = xdg.join("opencode").join("opencode.db");
            if path != opencode {
                paths.push(path);
            }
        }
        #[cfg(windows)]
        if let Some(local) = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
        {
            paths.push(PathBuf::from(local).join("opencode").join("opencode.db"));
        }
    }
    paths
}

pub fn discover(project: &str, home: &Path, archives: bool) -> Inventory {
    discover_selected(project, home, archives, &[])
}

fn discover_selected(project: &str, home: &Path, archives: bool, agents: &[String]) -> Inventory {
    let enabled = |agent: &str| agents.is_empty() || agents.iter().any(|name| name == agent);
    let slug = memora_storage::project_slug(project);
    let mut out = Inventory::default();
    for (agent, root, depth) in [
        ("codex", ".codex/sessions".to_owned(), 5),
        ("pi", ".pi/agent/sessions".to_owned(), 2),
        (
            "cursor",
            format!(
                ".cursor/projects/{}/agent-transcripts",
                slug.trim_start_matches('-')
            ),
            2,
        ),
        ("claude", format!(".claude/projects/{slug}"), 1),
        ("qoder", format!(".qoder/projects/{slug}"), 1),
        ("qoder", format!(".qoder/projects/{slug}/transcript"), 1),
    ] {
        if !enabled(agent) {
            continue;
        }
        out.tree(
            agent,
            home.join(root),
            Format::Session,
            depth,
            archives,
            project,
        )
    }
    if archives && enabled("codex") {
        out.tree(
            "codex",
            home.join(".codex/archived_sessions"),
            Format::Session,
            2,
            true,
            project,
        )
    }
    if enabled("codex") {
        out.add(
            "codex",
            home.join(".codex/memories/MEMORY.md"),
            Format::CodexIndex,
        );
    }
    if enabled("opencode") {
        for path in opencode_paths(home) {
            out.add("opencode", path, Format::OpenCode);
        }
    }
    for agent in ["claude", "qoder"] {
        if !enabled(agent) {
            continue;
        }
        out.tree(
            agent,
            home.join(format!(".{agent}/projects/{slug}/memory")),
            Format::Notebook,
            3,
            false,
            project,
        );
    }
    let root = Path::new(project);
    for (agent, file) in [
        ("project", "AGENTS.md"),
        ("claude", "CLAUDE.md"),
        ("cursor", ".cursorrules"),
        ("qoder", "QODER.md"),
    ] {
        if enabled(agent) {
            out.add(agent, root.join(file), Format::Rules)
        }
    }
    for (agent, dir) in [
        ("cursor", ".cursor/rules"),
        ("qoder", ".qoder/rules"),
        ("claude", ".claude/rules"),
        ("project", ".agents/skills"),
    ] {
        if !enabled(agent) {
            continue;
        }
        out.tree(agent, root.join(dir), Format::Rules, 3, false, project);
    }
    out
}
enum ScanScope<'a> {
    Project {
        home: &'a Path,
        archives: bool,
        window: std::ops::Range<usize>,
    },
    Sessions(&'a crate::catalog::Folder),
}

impl SourceStore<'_> {
    pub fn scan(&mut self, home: &Path, archives: bool, now: i64) -> Result<Scan> {
        self.scan_selected(home, archives, now, &[])
    }
    pub fn scan_selected(
        &mut self,
        home: &Path,
        archives: bool,
        now: i64,
        agents: &[String],
    ) -> Result<Scan> {
        self.scan_batch(home, archives, now, agents, 0..usize::MAX)
    }
    /// Discover the complete live set for safe withdrawals, but ingest only
    /// the requested window. Skipped sources are not deletions.
    pub fn scan_batch(
        &mut self,
        home: &Path,
        archives: bool,
        now: i64,
        agents: &[String],
        window: std::ops::Range<usize>,
    ) -> Result<Scan> {
        let mut inventory = discover_selected(self.project, home, archives, agents);
        // Claude and Qoder may put a subdirectory's transcript in its parent's
        // slug. Refresh only already bound streams. Each turn still checks cwd.
        let known = inventory
            .sources
            .iter()
            .map(|s| s.path.clone())
            .collect::<HashSet<_>>();
        let mut bound = self.db.prepare(
            "SELECT agent,path FROM source_cursor WHERE project=? AND agent IN ('claude','qoder')",
        )?;
        for row in bound.query_map([self.project], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            let (agent, file) = row?;
            let path = PathBuf::from(file);
            if (agents.is_empty() || agents.contains(&agent))
                && !known.contains(&path)
                && path.starts_with(home.join(format!(".{agent}/projects")))
                && crate::catalog::managed(&agent, &path)
                && !path.ancestors().any(Path::is_symlink)
                && path.canonicalize().is_ok_and(|real| real == path)
            {
                inventory.add(&agent, path, Format::Session);
            }
        }
        drop(bound);
        if window.end != usize::MAX {
            inventory
                .sources
                .sort_by(|a, b| (&a.agent, &a.path).cmp(&(&b.agent, &b.path)));
        }
        self.sync_inventory(
            inventory,
            ScanScope::Project {
                home,
                archives,
                window,
            },
            agents,
            now,
            |_, _| {},
        )
    }

    // A partial inventory must never withdraw project rules, notebooks or archives.
    pub fn sync_sessions(&mut self, folder: &crate::catalog::Folder, now: i64) -> Result<Scan> {
        self.sync_sessions_with_progress(folder, now, |_, _| {})
    }
    pub fn sync_sessions_with_progress(
        &mut self,
        folder: &crate::catalog::Folder,
        now: i64,
        progress: impl FnMut(usize, &Scan),
    ) -> Result<Scan> {
        anyhow::ensure!(self.project == folder.path, "session directory changed");
        self.sync_inventory(
            folder.inventory()?,
            ScanScope::Sessions(folder),
            &[],
            now,
            progress,
        )
    }

    fn sync_inventory(
        &mut self,
        inventory: Inventory,
        scope: ScanScope<'_>,
        agents: &[String],
        now: i64,
        mut progress: impl FnMut(usize, &Scan),
    ) -> Result<Scan> {
        let previous = self
            .db
            .prepare("SELECT path,agent,generation FROM source_binding WHERE project=?")?
            .query_map([self.project], |r| {
                Ok((
                    (r.get::<_, String>(0)?, r.get::<_, String>(1)?),
                    r.get::<_, i64>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<std::collections::HashMap<_, _>>>()?;

        let mut report = Scan {
            discovered: inventory.sources.len(),
            errors: inventory.errors,
            ..Default::default()
        };
        let mut live = HashSet::new();
        progress(0, &report);
        for (index, src) in inventory.sources.into_iter().enumerate() {
            live.insert(src.path.clone());
            if matches!(&scope,ScanScope::Project{window,..} if !window.contains(&index)) {
                continue;
            }
            if let Err(err) = self.ingest(
                &src,
                now,
                &mut report,
                previous
                    .get(&(src.path.to_string_lossy().into_owned(), src.agent.clone()))
                    .copied()
                    .unwrap_or(0),
            ) {
                report
                    .errors
                    .push(format!("{}: {err:#}", src.path.display()));
            }
            progress(index + 1, &report);
        }
        for ((file, agent), generation) in previous {
            if !agents.is_empty() && !agents.contains(&agent) {
                continue;
            }
            let path = Path::new(&file);
            if live.contains(path) {
                continue;
            }
            match scope {
                // Never withdraw on a failed discovery or because archives were excluded.
                ScanScope::Project { home, archives, .. }
                    if path.try_exists()?
                        && (!report.errors.is_empty()
                            || (!archives
                                && (path.extension().is_some_and(|s| s == "zst")
                                    || path
                                        .starts_with(home.join(".codex/archived_sessions"))))) =>
                {
                    continue;
                }
                ScanScope::Sessions(folder)
                    if !crate::catalog::managed(&agent, path)
                        || (!folder.reassigned.contains(path) && path.try_exists()?) =>
                {
                    continue;
                }
                _ => {}
            }
            let tx = self.db.transaction()?;
            if tx.execute("UPDATE source_binding SET generation=generation+1 WHERE project=?1 AND agent=?2 AND path=?3 AND generation=?4
                AND EXISTS(SELECT 1 FROM source_cursor WHERE project=?1 AND agent=?2 AND path=?3)",params![self.project,agent,file,generation])?==0 {continue}
            withdraw(&tx, self.project, &agent, &file)?;
            tx.execute(
                "DELETE FROM source_cursor WHERE project=? AND agent=? AND path=?",
                params![self.project, agent, file],
            )?;
            tx.commit()?;
            report.withdrawn += 1;
        }
        Ok(report)
    }
    fn ingest(&mut self, src: &Source, now: i64, report: &mut Scan, generation: i64) -> Result<()> {
        let file = src.path.to_str().context("invalid source path")?;
        let prior = self.db.query_row(
            "SELECT digest,offset,workspace FROM source_cursor WHERE project=? AND agent=? AND path=?",
            params![self.project,src.agent,file],
            |r| Ok(Checkpoint{
                hash:r.get(0)?,
                offset:r.get::<_,i64>(1)? as usize,
                cwd:r.get(2)?
            })
        ).optional()?;
        let before = stamp(src);
        if let (Some((len, version)), Some(old)) = (&before, &prior)
            && *len == old.offset as u64
            && self.db.prepare_cached(
                "SELECT 1 FROM source_file_stamp WHERE project=? AND agent=? AND path=? AND generation=? AND stamp=?",
            )?.exists(params![self.project, src.agent, file, generation, version])?
        {
            report.unchanged += 1;
            return Ok(());
        }
        let mut records = vec![];
        let mut cwd = None;
        let mut offset = 0;
        let mut appended = false;
        let hash = match src.format {
            Format::Session => {
                // Rollouts can be hundreds of MiB. Verify the old prefix even
                // when length and mtime match, without buffering the transcript.
                let mut input = reader(&src.path)?;
                let mut h = blake3::Hasher::new();
                if let Some(old) = prior.as_ref().filter(|p| p.offset > 0) {
                    h.update_reader((&mut input).take(old.offset as u64))?;
                    if h.count() == old.offset as u64 && h.finalize().to_hex().as_str() == old.hash
                    {
                        appended = true;
                        offset = old.offset;
                        cwd = old.cwd.clone();
                    } else {
                        input = reader(&src.path)?;
                        h.reset();
                    }
                }
                let mut line = Vec::new();
                loop {
                    line.clear();
                    if input.read_until(b'\n', &mut line)? == 0 {
                        break;
                    }
                    if !line.ends_with(b"\n") {
                        report.unfinished += 1;
                        break;
                    }
                    h.update(&line);
                    if !line.iter().all(u8::is_ascii_whitespace) && !irrelevant(&src.agent, &line) {
                        let row: Value = serde_json::from_slice(&line)
                            .with_context(|| format!("bad JSON at byte {offset}"))?;
                        if let Some(r) = message(&src.agent, &row, &mut cwd, self.project, offset) {
                            records.push(r)
                        }
                    }
                    offset += line.len();
                }
                h.finalize()
            }
            Format::OpenCode => {
                records = opencode(&src.path, self.project)?;
                let mut h = blake3::Hasher::new();
                for r in &records {
                    h.update(&serde_json::to_vec(&(
                        &r.position,
                        &r.text,
                        &r.role,
                        &r.time,
                    ))?);
                }
                h.finalize()
            }
            _ => {
                let mut bytes = vec![];
                reader(&src.path)?.read_to_end(&mut bytes)?;
                let hash = blake3::hash(&bytes);
                if !prior
                    .as_ref()
                    .is_some_and(|p| p.hash == hash.to_hex().as_str())
                {
                    records = markdown(std::str::from_utf8(&bytes)?, src.format, self.project);
                }
                hash
            }
        }
        .to_hex()
        .to_string();
        let stable = before.filter(|v| v.0 == offset as u64 && stamp(src).as_ref() == Some(v));
        let cache = |db: &Connection, version: i64| -> Result<()> {
            if let Some((_, stamp)) = &stable {
                db.prepare_cached("INSERT OR REPLACE INTO source_file_stamp
                    SELECT project,agent,path,generation,?5 FROM source_binding WHERE project=?1 AND agent=?2 AND path=?3 AND generation=?4")?
                    .execute(params![self.project,src.agent,file,version,stamp])?;
            }
            Ok(())
        };
        if prior.as_ref().is_some_and(|p| p.hash == hash) {
            cache(self.db, generation)?;
            report.unchanged += 1;
            return Ok(());
        }
        let tx = self.db.transaction()?;
        let changed=tx.execute("INSERT INTO source_binding(project,agent,path,generation) VALUES(?,?,?,1)
            ON CONFLICT(project,agent,path) DO UPDATE SET generation=generation+1 WHERE generation=?",params![self.project,src.agent,file,generation])?;
        anyhow::ensure!(changed == 1, "source changed in another scan, retry");
        if !appended {
            withdraw(&tx, self.project, &src.agent, file)?;
        }
        let total = records.len();
        let mut kept = 0;
        for r in records {
            if observe(&tx, self.project, src, r, now, self.classify, self.tokenize)? {
                kept += 1
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO source_cursor VALUES(?,?,?,?,?,?)",
            params![self.project, src.agent, file, hash, offset as i64, cwd],
        )?;
        cache(&tx, generation + 1)?;
        tx.commit()?;
        if appended {
            report.appended += 1
        } else {
            report.snapshots += 1
        }
        report.observations += kept;
        report.skipped += total - kept;
        Ok(())
    }
}

pub(crate) fn withdraw(db: &Connection, project: &str, agent: &str, path: &str) -> Result<()> {
    db.execute(
        "UPDATE source_record SET live=0 WHERE agent=? AND path=? AND live AND project=?",
        params![agent, path, project],
    )?;
    Ok(())
}
fn message(
    agent: &str,
    row: &Value,
    cwd: &mut Option<String>,
    project: &str,
    offset: usize,
) -> Option<Record> {
    let ty = row["type"].as_str().unwrap_or("");
    let body = match agent {
        "codex" => {
            let p = &row["payload"];
            if matches!(ty, "turn_context" | "session_meta") {
                *cwd = p["cwd"].as_str().map(str::to_owned);
            }
            if ty != "response_item" || p["type"] != "message" || cwd.as_deref() != Some(project) {
                return None;
            }
            p
        }
        "pi" => {
            if ty == "session" {
                *cwd = row["cwd"].as_str().map(str::to_owned);
            }
            if ty != "message" || cwd.as_deref() != Some(project) {
                return None;
            }
            &row["message"]
        }
        "claude" | "qoder" => {
            if !matches!(ty, "user" | "assistant")
                || row["cwd"] != project
                || row["isSidechain"] == true
            {
                return None;
            }
            &row["message"]
        }
        "cursor" => &row["message"],
        _ => return None,
    };
    let role = body["role"].as_str().or_else(|| row["role"].as_str())?;
    if !matches!(role, "user" | "assistant") {
        return None;
    }
    let content = &body["content"];
    let text = match content.as_str() {
        Some(s) => s.to_string(),
        None => content
            .as_array()?
            .iter()
            .filter(|b| {
                matches!(
                    b["type"].as_str(),
                    Some("text" | "input_text" | "output_text")
                )
            })
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    };
    if text.trim().is_empty()
        || text.starts_with("# AGENTS.md instructions")
        || text.starts_with("<environment_context>")
    {
        return None;
    }
    Some(Record {
        text,
        role: role.into(),
        position: format!("byte:{offset}"),
        time: row["timestamp"].as_str().map(str::to_owned),
        kind: None,
    })
}

fn markdown(text: &str, format: Format, project: &str) -> Vec<Record> {
    let mut out = vec![];
    let mut line = 1;
    for group in text.split("\n# Task Group: ") {
        let start = line;
        line += group.matches('\n').count() + 1;
        if format == Format::CodexIndex {
            let mut owners = group
                .lines()
                .filter_map(|s| s.strip_prefix("applies_to: cwd="))
                .map(|s| s.split(';').next().unwrap().trim());
            if owners.next() != Some(project) || owners.next().is_some() {
                continue;
            }
            if group
                .lines()
                .filter_map(|s| {
                    s.split_once("(cwd=")
                        .map(|(_, t)| t.split(',').next().unwrap().trim())
                })
                .any(|p| p != project)
            {
                continue;
            }
        }
        let mut section = None;
        for (idx, s) in group.lines().enumerate() {
            if s.starts_with("## ") {
                section = Some(s);
                continue;
            }
            let kind = match format {
                Format::CodexIndex => match section {
                    Some("## User preferences") => "preference",
                    Some("## Reusable knowledge") => "semantic",
                    Some("## Failures and how to do differently") => "procedural",
                    _ => continue,
                },
                Format::Rules => "constraint",
                _ => "semantic",
            };
            if format == Format::CodexIndex && !s.starts_with("- ") {
                continue;
            }
            if s.trim().is_empty() || s.starts_with('#') || s.starts_with("\x60\x60\x60") {
                continue;
            }
            out.push(Record {
                text: s.trim_start_matches("- ").into(),
                role: "document".into(),
                position: format!("line:{}", start + idx),
                time: None,
                kind: Some(kind),
            });
        }
    }
    out
}

fn opencode(path: &Path, project: &str) -> Result<Vec<Record>> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut stmt=db.prepare("SELECT p.session_id,p.id,p.time_created,json_extract(m.data,'$.role'),json_extract(p.data,'$.text')
        FROM session s JOIN message m ON s.id=m.session_id JOIN part p ON m.id=p.message_id AND s.id=p.session_id
        WHERE s.directory=? AND json_extract(p.data,'$.type')='text' AND json_extract(m.data,'$.role') IN ('assistant','user')
        AND json_type(p.data,'$.text')='text' AND coalesce(json_extract(p.data,'$.synthetic'),0)=0 ORDER BY p.id")?;
    Ok(stmt
        .query_map([project], |r| {
            Ok(Record {
                position: format!("{}:{}", r.get::<_, String>(0)?, r.get::<_, String>(1)?),
                time: Some(r.get::<_, i64>(2)?.to_string()),
                role: r.get(3)?,
                text: r.get(4)?,
                kind: None,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_writer_cannot_restore_a_previous_generation() -> Result<()> {
        let root = tempfile::tempdir()?;
        let project = root.path().to_str().unwrap();
        let mut db = Connection::open_in_memory()?;
        crate::ensure_schema(&db)?;
        let mut store = SourceStore {
            db: &mut db,
            project,
            classify: |_| "semantic".into(),
            tokenize: str::to_owned,
        };
        let path = root.path().join("AGENTS.md");
        std::fs::write(&path, "First version")?;
        let src = discover(project, root.path(), false).sources.remove(0);
        store.scan(root.path(), false, 1)?;
        std::fs::write(&path, "Second version")?;
        store.scan(root.path(), false, 2)?;
        std::fs::write(&path, "First version")?;
        let error = store.ingest(&src, 3, &mut Scan::default(), 1).unwrap_err();
        assert!(error.to_string().contains("another scan"));
        let live: String = store.db.query_row(
            "SELECT content FROM source_record JOIN source_document ON id=document_id WHERE live",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(live, "Second version");
        std::fs::remove_file(&path)?;
        assert_eq!(store.scan(root.path(), false, 4)?.withdrawn, 1);
        assert_eq!(store.scan(root.path(), false, 5)?.withdrawn, 0);
        Ok(())
    }
}
