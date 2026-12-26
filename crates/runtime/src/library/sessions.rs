use crate::Workbench;
use anyhow::{Context, Result, ensure};
use memora_memory::{MemoryStore, source::catalog};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{Arc, Mutex},
};

#[derive(Default, Serialize)]
struct Progress {
    running: bool,
    total: usize,
    current: String,
    results: Vec<Value>,
    files: usize,
    processed: usize,
    messages: usize,
}

#[derive(Default, Clone)]
pub(crate) struct SessionBatch(Arc<Mutex<Progress>>);
impl SessionBatch {
    pub fn status(&self) -> Value {
        json!(*self.0.lock().unwrap())
    }
    pub(super) fn idle(&self) -> Result<()> {
        ensure!(!self.0.lock().unwrap().running, "正在导入会话，请稍候");
        Ok(())
    }

    fn discover(db: &rusqlite::Connection, home: &Path) -> Result<catalog::Catalog> {
        let registered = db
            .prepare("SELECT path FROM workspace")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        catalog::discover(db, home, &registered)
    }

    pub(crate) fn catalog(&self, db: &rusqlite::Connection, home: &Path) -> Result<Value> {
        let mut result = json!(Self::discover(db, home)?);
        result["batch"] = self.status();
        result["home"] = json!(home);
        result["scheduled"] = json!(
            db.prepare(
                "SELECT w.path FROM workspace w JOIN project_sync s ON s.workspace_id=w.id"
            )?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
        );
        Ok(result)
    }
}
impl Workbench {
    pub(crate) fn session_catalog(&self) -> Result<Value> {
        self.session_batch
            .catalog(&self.library.db, &self.library.home)
    }

    fn ensure_session_idle(&self, path: &str) -> Result<()> {
        use rusqlite::OptionalExtension;
        let id = self
            .library
            .db
            .query_row("SELECT id FROM workspace WHERE path=?", [path], |r| {
                r.get::<_, i64>(0)
            })
            .optional()?;
        if let Some(progress) = id.and_then(|id| self.jobs.get(&id)) {
            ensure!(!progress.lock().unwrap().running, "此目录有任务正在运行");
        }
        Ok(())
    }

    pub(crate) fn detach_sessions(&mut self, path: &str) -> Result<Value> {
        self.session_batch.idle()?;
        self.ensure_session_idle(path)?;
        let db = &mut self.library.db;
        let scheduled = db.prepare(
            "SELECT 1 FROM project_sync s JOIN workspace w ON w.id=s.workspace_id WHERE w.path=?",
        )?.exists([path])?;
        ensure!(!scheduled, "请先关闭该项目的定时同步，再撤回会话");
        let n = catalog::detach(db, path)?;
        Ok(json!({"withdrawn":n}))
    }

    pub(crate) fn import_sessions(
        &mut self,
        paths: Vec<String>,
        snapshot: Option<BTreeMap<String, String>>,
        now: i64,
    ) -> Result<Value> {
        self.session_batch.idle()?;
        let paths = paths.into_iter().collect::<BTreeSet<_>>();
        ensure!(!paths.is_empty(), "请选择工作目录");
        // The browser never supplies transcript paths, agents or repository aliases.
        let folders = SessionBatch::discover(&self.library.db, &self.library.home)?
            .folders
            .into_iter()
            .filter(|f| paths.contains(&f.path))
            .collect::<Vec<_>>();
        ensure!(folders.len() == paths.len(), "目录已变化，请重新扫描");
        for folder in &folders {
            if let Some(ref preview) = snapshot {
                ensure!(
                    preview.get(&folder.path) == Some(&folder.snapshot),
                    "{} 的会话范围已变化，请重新扫描后确认",
                    folder.path
                );
            }
            self.ensure_session_idle(&folder.path)?;
        }
        let database = self
            .library
            .db
            .path()
            .filter(|p| !p.is_empty())
            .context("需要本地数据库")?
            .to_owned();
        // Reserve the same project slots used by scheduled and manual scans.
        let tx = self.library.db.transaction()?;
        let mut ids = vec![];
        for folder in &folders {
            tx.execute(
                "INSERT OR IGNORE INTO workspace(path) VALUES(?)",
                [&folder.path],
            )?;
            ids.push(tx.query_row(
                "SELECT id FROM workspace WHERE path=?",
                [&folder.path],
                |r| r.get::<_, i64>(0),
            )?);
        }
        tx.commit()?;
        let slots = ids
            .into_iter()
            .map(|id| {
                let slot = self.jobs.entry(id).or_default().clone();
                *slot.lock().unwrap() = crate::workbench::Progress {
                    running: true,
                    scanning: true,
                    ..Default::default()
                };
                slot
            })
            .collect::<Vec<_>>();
        let writes = self.indexing.writes.clone();
        let state = self.session_batch.0.clone();
        *state.lock().unwrap() = Progress {
            running: true,
            total: folders.len(),
            ..Default::default()
        };
        std::thread::spawn(move || {
            for (folder, slot) in folders.into_iter().zip(slots) {
                let before = {
                    let mut batch = state.lock().unwrap();
                    batch.current = folder.path.clone();
                    batch.processed = 0;
                    batch.files = 0;
                    batch.messages
                };
                let mut result = (|| -> Result<Value> {
                    ensure!(
                        MemoryStore::directory(Path::new(&folder.path))? == folder.path,
                        "工作目录已变化"
                    );
                    let mut store = writes.open(&database, folder.path.clone())?;
                    let report =
                        store.sync_sessions_with_progress(&folder, now, |processed, report| {
                            let mut current = state.lock().unwrap();
                            current.files = report.discovered;
                            current.processed = processed;
                            current.messages = before + report.observations;
                        })?;
                    let changed =
                        report.snapshots + report.appended + report.withdrawn + report.observations
                            > 0;
                    store.connection().execute(
                        "UPDATE auto_brief SET dirty=dirty OR ?1, failure=?2
                         WHERE workspace_id=(SELECT id FROM workspace WHERE path=?3)",
                        rusqlite::params![
                            changed,
                            (!report.errors.is_empty()).then_some("导入未完成，暂缓整理"),
                            folder.path
                        ],
                    )?;
                    let bound = store
                        .connection()
                        .prepare("SELECT agent,path FROM source_cursor WHERE project=?")?
                        .query_map([&folder.path], |r| {
                            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                        })?
                        .collect::<rusqlite::Result<Vec<_>>>()?
                        .iter()
                        .any(|(a, p)| catalog::managed(a, Path::new(p)));
                    Ok(json!({
                        "bound":bound,"path": folder.path, "messages": report.observations,
                        "unchanged": report.unchanged, "appended": report.appended,
                        "snapshots": report.snapshots, "withdrawn": report.withdrawn,
                        "skipped": report.skipped, "unfinished": report.unfinished,
                        "errors": report.errors.len()
                    }))
                })()
                .unwrap_or_else(|e| json!({"path":folder.path,"error":e.to_string()}));
                result["snapshot"] = json!(folder.snapshot);
                let mut job = slot.lock().unwrap();
                job.scanned = result["messages"].as_u64().map(|x| x as usize);
                job.error = result["error"].as_str().map(String::from).or_else(|| {
                    (result["errors"].as_u64().unwrap_or(0) > 0).then(|| "部分来源导入失败".into())
                });
                job.running = false;
                let mut batch = state.lock().unwrap();
                if let Some(messages) = result["messages"].as_u64() {
                    batch.messages = before + messages as usize;
                }
                batch.results.push(result);
            }
            state.lock().unwrap().running = false;
        });
        Ok(self.session_batch.status())
    }
}

// Keep display and approval under the same live, directory-bound predicate.
// A session can be withdrawn or rewritten while the reviewer edits the draft.
const REVIEWABLE: &str = "
 FROM source_record r JOIN source_document d ON d.id=r.document_id AND d.project=r.project
 JOIN workspace w ON w.path=r.project
 JOIN source_cursor c ON c.project=r.project AND c.path=r.path AND c.agent=r.agent
 LEFT JOIN memory m ON m.id=d.id
 WHERE r.live AND r.role='user' AND (m.state IS NULL OR m.state IN ('pending','active'))
 AND (m.valid_until IS NULL OR m.valid_until>?1)
 AND ((r.agent='opencode' AND r.path GLOB '*.db') OR
 (r.path GLOB '*.jsonl' AND instr(replace(r.path,char(92),'/'),'/archived_sessions/')=0))";

impl Workbench {
    pub(crate) fn session_records(
        &self,
        paths: Vec<String>,
        search: String,
        offset: u32,
        now: i64,
    ) -> Result<Value> {
        let mut stmt=self.library.db.prepare(&format!(
            "SELECT w.id,r.project,r.document_id,r.occurrence,r.agent,substr(d.content,1,4096),length(d.content)>4096
             {REVIEWABLE} AND r.project IN(SELECT value FROM json_each(?2))
             AND (?3='' OR instr(lower(d.content),lower(?3))>0 OR instr(lower(r.project),lower(?3))>0)
             ORDER BY r.occurrence DESC LIMIT 21 OFFSET ?4"))?;
        let mut items=stmt.query_map(rusqlite::params![now,json!(paths).to_string(),search.trim(),offset],|r|{
            Ok(json!({"workspace":r.get::<_,i64>(0)?,"path":r.get::<_,String>(1)?,
                "document":r.get::<_,i64>(2)?,"occurrence":r.get::<_,i64>(3)?,"agent":r.get::<_,String>(4)?,
                "quote":r.get::<_,String>(5)?,"truncated":r.get::<_,bool>(6)?}))
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        let more = items.len() > 20;
        items.truncate(20);
        Ok(json!({"items":items,"more":more}))
    }
}

pub(crate) fn confirm_record(
    store: &MemoryStore,
    document: i64,
    occurrence: i64,
    content: String,
    kind: memora_memory::Kind,
    now: i64,
) -> Result<i64> {
    let tx = store.connection().unchecked_transaction()?;
    ensure!(
        tx.prepare(&format!(
            "SELECT 1 {REVIEWABLE} AND r.project=?2 AND r.document_id=?3 AND r.occurrence=?4"
        ))?
        .exists(rusqlite::params![
            now,
            store.project(),
            document,
            occurrence
        ])?,
        "原话已失效，请重新选择"
    );
    let id = memora_memory::store::confirm_project_summary(
        &tx,
        store.project(),
        document,
        occurrence,
        content,
        kind,
        now,
    )?;
    tx.commit()?;
    Ok(id)
}
