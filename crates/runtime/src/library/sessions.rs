use crate::Workbench;
use anyhow::{Context, Result, ensure};
use memora_memory::{MemoryStore, source::catalog};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::Path,
    sync::{Arc, Mutex},
};

#[derive(Default, Serialize)]
struct Progress {
    running: bool,
    total: usize,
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

    pub(crate) fn import_sessions(&mut self, paths: Vec<String>, now: i64) -> Result<Value> {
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
                let result = (|| -> Result<Value> {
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
                            current.messages = report.observations;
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
                    Ok(json!({
                        "path": folder.path, "messages": report.observations,
                        "unchanged": report.unchanged, "appended": report.appended,
                        "snapshots": report.snapshots, "withdrawn": report.withdrawn,
                        "skipped": report.skipped, "unfinished": report.unfinished,
                        "errors": report.errors.len()
                    }))
                })()
                .unwrap_or_else(|e| json!({"path":folder.path,"error":e.to_string()}));
                let mut job = slot.lock().unwrap();
                job.scanned = result["messages"].as_u64().map(|x| x as usize);
                job.error = result["error"].as_str().map(String::from).or_else(|| {
                    (result["errors"].as_u64().unwrap_or(0) > 0).then(|| "部分来源导入失败".into())
                });
                job.running = false;
                state.lock().unwrap().results.push(result);
            }
            state.lock().unwrap().running = false;
        });
        Ok(self.session_batch.status())
    }
}
