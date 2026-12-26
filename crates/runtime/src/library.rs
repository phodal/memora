//! Human-only navigation and explicit session discovery.
pub(crate) mod patterns;
pub(crate) mod sessions;
use anyhow::{Context, Result, ensure};
use memora_memory::{query, store::LIBRARY_GLOBAL};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub(crate) use sessions::SessionBatch;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Filter {
    Personal,
    Highlights,
    Pending,
    Active,
    Records,
}

#[derive(Serialize)]
struct Project {
    id: i64,
    name: String,
    path: String,
    records: i64,
    active: i64,
    sync_minutes: Option<i64>,
    available: bool,
}

pub(crate) struct Library {
    pub db: Connection,
    pub home: PathBuf,
    pub initial: Option<i64>,
}

impl Library {
    pub fn new(db: Connection, home: PathBuf, initial: Option<&str>) -> Result<Self> {
        let mut lib = Self {
            db,
            home,
            initial: None,
        };
        if let Some(path) = initial {
            lib.initial = Some(lib.remember(path)?)
        }
        Ok(lib)
    }
    fn remember(&self, path: &str) -> Result<i64> {
        Ok(self.db.query_row("INSERT INTO workspace(path,opened) VALUES(?1,(SELECT coalesce(max(opened),0)+1 FROM workspace))
            ON CONFLICT(path) DO UPDATE SET opened=excluded.opened RETURNING id",[path],|r|r.get(0))?)
    }
    pub fn open(&self, path: &str) -> Result<i64> {
        let path = memora_storage::expand_user_path(path, &self.home);
        ensure!(
            path.is_absolute(),
            "请输入文件夹的绝对路径或以 ~/ 开头的路径"
        );
        self.remember(
            &memora_memory::MemoryStore::directory(&path)
                .context("无法打开这个文件夹，请检查路径和访问权限")?,
        )
    }
    pub fn path(&self, id: i64) -> Result<String> {
        self.db
            .query_row("SELECT path FROM workspace WHERE id=?", [id], |r| r.get(0))
            .context("项目不存在，请从全部项目重新打开")
    }
    pub fn projects(&self, now: i64) -> Result<Value> {
        // Existing CLI databases predate folder navigation. Include later CLI imports as well.
        // INSERT OR IGNORE still takes the writer lock, even on an empty result.
        if self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM library_memory m WHERE NOT EXISTS
             (SELECT 1 FROM workspace w WHERE w.path=m.project))",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            self.db.execute(
                "INSERT OR IGNORE INTO workspace(path) SELECT DISTINCT project FROM library_memory",
                [],
            )?;
        }
        let mut stmt=self.db.prepare("SELECT id,path,
            (SELECT count(*) FROM library_memory m WHERE m.project=w.path AND EXISTS(
                SELECT 1 FROM library_evidence e WHERE e.memory_id=m.id AND e.live AND e.path!='proposal')),
            s.minutes,
            (SELECT count(*) FROM supported_memory_v2 m WHERE m.project=w.path AND m.state='active'
             AND m.sources>0 AND NOT m.missing_support AND (m.valid_until IS NULL OR m.valid_until>?1))
            FROM workspace w LEFT JOIN project_sync s ON s.workspace_id=w.id
            WHERE w.opened>0 OR s.workspace_id IS NOT NULL
            OR EXISTS(SELECT 1 FROM library_memory m WHERE m.project=w.path)
            OR EXISTS(SELECT 1 FROM source_cursor c WHERE c.project=w.path)
            ORDER BY opened DESC,path")?;
        let projects = stmt
            .query_map([now], |r| {
                let path: String = r.get(1)?;
                let dir = Path::new(&path);
                let name = dir
                    .file_name()
                    .unwrap_or(dir.as_os_str())
                    .to_string_lossy()
                    .into_owned();
                Ok(Project {
                    id: r.get(0)?,
                    name,
                    available: dir.is_dir(),
                    path,
                    records: r.get(2)?,
                    sync_minutes: r.get(3)?,
                    active: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!({"projects":projects}))
    }

    pub fn browse(&self, filter: Filter, search: &str, offset: u32, now: i64) -> Result<Value> {
        let term = (!search.trim().is_empty())
            .then(|| query(search))
            .transpose()?;
        let current = "(s.status='active' OR (b.rank IS NOT NULL AND s.status='pending'))";
        let condition = match filter {
            Filter::Personal => "s.status='active' AND s.id IN(SELECT memory_id FROM personal_pin)",
            Filter::Highlights => current,
            Filter::Pending => {
                "s.status='pending' AND (b.rank IS NOT NULL OR s.id IN (SELECT id FROM source_document) OR (b.id IS NULL AND s.id IN (SELECT summary FROM memory_support)))"
            }
            Filter::Active => "s.status='active'",
            Filter::Records => "s.state!='source' OR s.sources>0",
        };
        let group_pairs = term.is_none() && matches!(filter, Filter::Highlights | Filter::Pending);
        let mut stmt=self.db.prepare(&format!("{LIBRARY_GLOBAL}
            SELECT w.id,s.id,b.title,CASE WHEN ?5 AND s.status='pending' AND b.peer IS NOT NULL THEN b.reason ELSE substr(s.content,1,280) END,s.status,b.peer,s.sources
            FROM scoped s JOIN workspace w ON w.path=s.project LEFT JOIN brief_item b ON b.id=s.id
            WHERE ({condition}) AND (NOT ?5 OR b.peer IS NULL OR s.id<b.peer OR NOT EXISTS(SELECT 1 FROM memory other WHERE other.id=b.peer AND other.state='pending')) AND (?1 IS NULL OR s.id IN (SELECT rowid FROM terms WHERE terms MATCH ?1 UNION SELECT rowid FROM source_terms WHERE source_terms MATCH ?1)
            OR instr(lower(b.title),lower(?3))>0)
            ORDER BY s.observed_at DESC, w.id,b.rank IS NULL,b.rank,s.id DESC LIMIT 31 OFFSET ?4"))?;
        let mut items=stmt.query_map(params![term,now,search.trim(),offset,group_pairs],|r|Ok(json!({
            "project":r.get::<_,i64>(0)?,"id":r.get::<_,i64>(1)?,"title":r.get::<_,Option<String>>(2)?,
            "content":r.get::<_,String>(3)?,"state":r.get::<_,String>(4)?,"peer":r.get::<_,Option<i64>>(5)?,
            "sources":r.get::<_,i64>(6)?
        })))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let more = items.len() > 30;
        items.truncate(30);
        Ok(json!({"items":items,"more":more}))
    }
}

/// Read only the first session line, on explicit request. Nothing is registered
/// until a person chooses a directory with OpenFolder.
pub(crate) fn recent_projects(home: &Path) -> Vec<Value> {
    use std::io::{BufRead, BufReader, Read};
    let mut sessions = Vec::new();
    for (agent, root, depth) in [
        ("codex", ".codex/sessions", 5),
        ("pi", ".pi/agent/sessions", 2),
        ("claude", ".claude/projects", 2),
        ("qoder", ".qoder/projects", 3),
    ] {
        let root = home.join(root);
        if root.is_symlink() {
            continue;
        }
        for entry in walkdir::WalkDir::new(root)
            .max_depth(depth)
            .into_iter()
            .flatten()
        {
            if entry.file_type().is_file()
                && entry.path().extension().is_some_and(|x| x == "jsonl")
                && let Some(at) = entry.metadata().ok().and_then(|m| m.modified().ok())
            {
                sessions.push((at, entry.into_path(), agent));
            }
        }
    }
    sessions.sort_unstable_by(|a, b| b.cmp(a));
    let mut found = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (_, file, agent) in sessions.into_iter().take(128) {
        let Ok(file) = std::fs::File::open(file) else {
            continue;
        };
        let mut header = String::new();
        if BufReader::new(file.take(256 * 1024))
            .read_line(&mut header)
            .is_err()
            || !header.ends_with('\n')
        {
            continue;
        }
        let Ok(row) = serde_json::from_str::<Value>(&header) else {
            continue;
        };
        let Some(cwd) = row.get("payload").unwrap_or(&row)["cwd"].as_str() else {
            continue;
        };
        let dir = Path::new(cwd);
        if !dir.is_absolute()
            || dir.parent().is_none()
            || dir == home
            || !seen.insert(cwd.to_owned())
        {
            continue;
        }
        if let Ok(path) = memora_memory::MemoryStore::directory(dir) {
            found.push(json!({"path":path,"agent":agent,"name":dir.file_name().unwrap_or_default().to_string_lossy()}));
            if found.len() == 5 {
                break;
            }
        }
    }
    found
}

#[test]
fn recent_folders_ignore_message_bodies_duplicates_and_missing_paths() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().canonicalize()?;
    let sessions = home.join(".codex/sessions");
    let project = home.join("Atlas");
    std::fs::create_dir_all(&sessions)?;
    std::fs::create_dir(&project)?;
    let header = json!({"payload":{"cwd":project}});
    let other = json!({"cwd":sessions});
    for name in ["one.jsonl", "two.jsonl"] {
        std::fs::write(sessions.join(name), format!("{header}\n{other}\n"))?;
    }
    std::fs::write(
        sessions.join("missing.jsonl"),
        format!("{}\n", json!({"cwd":home.join("deleted")})),
    )?;
    assert_eq!(
        recent_projects(&home),
        vec![json!({"path":project,"agent":"codex","name":"Atlas"})]
    );
    Ok(())
}
