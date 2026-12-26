//! Thread-safe in-process workbench handle for L3 hosts.
//!
//! Desktop and the Web HTTP adapter share one [`Workbench`] through this type
//! so review, search, indexing, and model workers stay on a single runtime
//! instance. Hosts call [`MemoraService::open_workbench`] instead of opening
//! SQLite or speaking loopback HTTP themselves.

use crate::{Command, MemoraService, Workbench, models};
use anyhow::{Context, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Cloneable handle around one runtime [`Workbench`].
#[derive(Clone)]
pub struct WorkbenchHandle {
    inner: Arc<Mutex<Workbench>>,
    catalog: Arc<Mutex<()>>,
    models: Arc<Mutex<models::Models>>,
}

impl WorkbenchHandle {
    pub fn from_app(app: Workbench) -> Self {
        let models = app.models.clone();
        Self {
            catalog: Default::default(),
            inner: Arc::new(Mutex::new(app)),
            models,
        }
    }

    pub fn open(db: PathBuf, home: PathBuf, project: Option<PathBuf>) -> Result<Self> {
        Ok(Self::from_app(Workbench::open(db, home, project)?))
    }

    pub fn models(&self) -> Arc<Mutex<models::Models>> {
        self.models.clone()
    }

    /// Open a project-bound service on the existing workbench database. Slow
    /// graph queries can use their own connection without holding the workbench
    /// command lock or discarding its code and revision caches.
    pub fn project_service(&self, id: i64) -> Result<MemoraService> {
        let (database, project, writes) = {
            let app = self
                .inner
                .lock()
                .map_err(|_| anyhow::anyhow!("workbench is unavailable"))?;
            let path = app.library.db.path().unwrap_or_default();
            let project = app.library.path(id)?;
            let database = if path.is_empty() { ":memory:" } else { path };
            (database.to_owned(), project, app.indexing.writes.clone())
        };
        let store = writes.open(&database, project)?;
        Ok(MemoraService::from_store(store))
    }

    pub fn dispatch(&self, cmd: Command, scope: Option<i64>, now: i64) -> Result<Value> {
        // Keep catalog mutations ordered with import preflight and detach,
        // but never hold the general command lock during a directory walk.
        let _catalog = matches!(
            cmd,
            Command::SessionCatalog
                | Command::ImportSessions { .. }
                | Command::DetachSessions { .. }
        )
        .then(|| self.catalog.lock().unwrap());
        let mut app = self.inner.lock().unwrap();
        if matches!(cmd, Command::SessionCatalog)
            && let Some(path) = app
                .library
                .db
                .path()
                .filter(|p| !p.is_empty() && *p != ":memory:")
        {
            let database = path.to_owned();
            let batch = app.session_batch.clone();
            let home = app.library.home.clone();
            drop(app);
            let db = memora_storage::open(database)?;
            return batch.catalog(&db, &home);
        }
        app.dispatch(cmd, scope, now)
    }

    /// Decode a workbench `Command` JSON object and dispatch it in-process.
    pub fn dispatch_json(&self, body: &Value, scope: Option<i64>) -> Result<Value> {
        let cmd: Command = serde_json::from_value(body.clone()).context("Invalid request")?;
        self.dispatch(cmd, scope, unix_now())
    }

    pub fn tick(&self, now: i64) -> Result<()> {
        self.inner.lock().unwrap().tick(now)
    }
}

impl MemoraService {
    /// Open the multi-project workbench used by Desktop and the Web adapter.
    pub fn open_workbench(
        db: impl AsRef<Path>,
        home: impl AsRef<Path>,
        project: Option<PathBuf>,
    ) -> Result<WorkbenchHandle> {
        WorkbenchHandle::open(
            db.as_ref().to_path_buf(),
            home.as_ref().to_path_buf(),
            project,
        )
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn workbench_handle_dispatches_projects_in_process() -> Result<()> {
        let home = tempfile::tempdir()?;
        let handle =
            MemoraService::open_workbench(home.path().join("center.sqlite3"), home.path(), None)?;
        let catalog = handle.dispatch_json(&json!({"op": "projects"}), Some(0))?;
        assert!(catalog["projects"].is_array());
        handle.tick(1)?;
        Ok(())
    }

    #[test]
    fn project_service_shares_the_workbench_database_and_project_scope() -> Result<()> {
        let home = tempfile::tempdir()?;
        let root = home.path().join("project");
        std::fs::create_dir(&root)?;
        let db = home.path().join("center.sqlite3");
        let host = MemoraService::open_workbench(&db, home.path(), Some(root.clone()))?;
        let catalog = host.dispatch_json(&json!({"op": "projects"}), Some(0))?;
        let id = catalog["projects"][0]["id"]
            .as_i64()
            .context("project id")?;
        let service = host.project_service(id)?;
        assert_eq!(service.project(), root.canonicalize()?.to_str().unwrap());
        assert_eq!(
            std::fs::canonicalize(service.connection().path().context("database path")?)?,
            db.canonicalize()?
        );
        assert!(host.project_service(0).is_err());
        Ok(())
    }
}
