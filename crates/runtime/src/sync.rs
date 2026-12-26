//! Workbench-owned polling. Manual jobs and scheduled scans share the same
//! project slot. No browser timer is needed to keep collecting changes.
use super::{Command, Workbench};
use anyhow::{Result, ensure};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

impl Workbench {
    pub(crate) fn set_auto(&self, id: i64, enabled: bool, now: i64) -> Result<Value> {
        let db = &self.library.db;
        if enabled {
            let updated = db.execute(
                "UPDATE project_sync SET next_at=? WHERE workspace_id=?",
                params![now, id],
            )?;
            ensure!(updated == 1, "请先开启后台同步");
            db.execute(
                "INSERT OR IGNORE INTO auto_brief(workspace_id) VALUES(?)",
                [id],
            )?;
        } else {
            db.execute("DELETE FROM auto_brief WHERE workspace_id=?", [id])?;
        }
        self.sync_settings(id, None, now)
    }

    pub(crate) fn sync_settings(&self, id: i64, minutes: Option<i64>, now: i64) -> Result<Value> {
        let db = &self.library.db;
        match minutes {
            None => (),
            Some(0) => {
                db.execute("DELETE FROM project_sync WHERE workspace_id=?", [id])?;
            }
            Some(interval) => {
                ensure!(matches!(interval, 1 | 5 | 15 | 60), "不支持这个同步频率");
                db.execute(
                    "INSERT INTO project_sync(workspace_id,minutes,next_at) VALUES(?,?,?)
                     ON CONFLICT(workspace_id) DO UPDATE SET minutes=excluded.minutes,next_at=excluded.next_at",
                    params![id, interval, now],
                )?;
            }
        }
        let mut result = db.query_row(
            "SELECT minutes,next_at,checked_at,observations,withdrawn,failures FROM project_sync WHERE workspace_id=?",
            [id], |r| Ok(json!({
                "minutes": r.get::<_,i64>(0)?, "next": r.get::<_,i64>(1)?,
                "checked": r.get::<_,Option<i64>>(2)?, "observations": r.get::<_,Option<i64>>(3)?,
                "withdrawn": r.get::<_,Option<i64>>(4)?, "failures": r.get::<_,Option<i64>>(5)?
            }))
        ).optional()?.unwrap_or_else(|| json!({"minutes":0}));
        result["auto"]=db.query_row("SELECT dirty,completed,failure FROM auto_brief WHERE workspace_id=?",[id],|r|Ok(json!({
            "dirty":r.get::<_,bool>(0)?,"completed":r.get::<_,Option<i64>>(1)?,"failure":r.get::<_,Option<String>>(2)?
        }))).optional()?.unwrap_or(Value::Null);
        if let Some(job) = self.jobs.get(&id) {
            let job = job.lock().unwrap();
            result["running"] = json!(job.running && job.scanning);
            result["organizing"] = json!(job.running && job.automatic);
            if job.running && job.automatic {
                result["done"] = json!(job.done);
                result["total"] = json!(job.total);
            }
            if job.scanning {
                result["error"] = json!(job.error);
            }
        }
        Ok(result)
    }

    pub fn tick(&mut self, now: i64) -> Result<()> {
        let due = self.library.db.prepare(
            "SELECT workspace_id FROM project_sync WHERE next_at<=? ORDER BY next_at,workspace_id"
        )?.query_map([now], |row| row.get::<_,i64>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        for id in due {
            if self
                .jobs
                .get(&id)
                .is_some_and(|slot| slot.lock().unwrap().running)
            {
                continue;
            }
            let claimed = self.library.db.execute(
                "UPDATE project_sync SET next_at=?1+60*minutes WHERE workspace_id=?2 AND next_at<=?1",
                params![now,id],
            )?;
            if claimed != 0 {
                self.dispatch(Command::Scan, Some(id), now)?;
                break;
            }
        }
        // One local inference job at a time. A stopped service leaves work queued.
        if self.jobs.values().any(|job| {
            let j = job.lock().unwrap();
            j.running && !j.scanning
        }) {
            return Ok(());
        }
        let pending=self.library.db.prepare("SELECT a.workspace_id FROM auto_brief a JOIN project_sync s USING(workspace_id)
            WHERE a.dirty AND a.failure IS NULL AND s.checked_at IS NOT NULL AND s.next_at>? AND s.failures=0 ORDER BY a.completed,a.workspace_id")?
            .query_map([now],|r|r.get::<_,i64>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        for id in pending {
            if self.jobs.get(&id).is_some_and(|slot| {
                let j = slot.lock().unwrap();
                j.running || (j.scanning && j.error.is_some())
            }) {
                continue;
            }
            if self
                .models
                .lock()
                .unwrap()
                .managed_chat_port(&self.library.db)
                .is_none()
            {
                break;
            }
            self.dispatch(Command::AutoOrganize, Some(id), now)?;
            break;
        }
        self.idle_lifecycle_sweep(now)?;
        Ok(())
    }

    /// Sweep confirmed memories when the workbench is idle. `now` is caller-supplied
    /// so tests can advance lifecycle clocks without sleeping.
    fn idle_lifecycle_sweep(&mut self, now: i64) -> Result<()> {
        if self.jobs.values().any(|job| job.lock().unwrap().running) {
            return Ok(());
        }
        if self
            .last_lifecycle_sweep
            .is_some_and(|previous| now.saturating_sub(previous) < 60)
        {
            return Ok(());
        }
        let project = if let Some(store) = &self.current {
            store.project().to_owned()
        } else if let Some(id) = self.library.initial {
            self.library.path(id)?
        } else {
            return Ok(());
        };
        if self
            .current
            .as_ref()
            .is_none_or(|store| store.project() != project)
        {
            let path = self
                .library
                .db
                .path()
                .filter(|p| !p.is_empty())
                .ok_or_else(|| anyhow::anyhow!("需要本地数据库"))?
                .to_owned();
            self.current = Some(self.indexing.writes.open(&path, project)?);
        }
        if let Some(store) = &self.current {
            let _ = crate::lifecycle::sweep(store, "local", now);
        }
        self.last_lifecycle_sweep = Some(now);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    fn finish(app: &Workbench, id: i64) {
        let start = std::time::Instant::now();
        while app.jobs[&id].lock().unwrap().running {
            assert!(start.elapsed().as_secs() < 5);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn opt_in_survives_restart_and_only_collects_pending_changes() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().canonicalize()?;
        let project = home.join("Atlas");
        fs::create_dir(&project)?;
        let rules = project.join("AGENTS.md");
        fs::write(&rules, "Test before release")?;
        let open = || Workbench::open(home.join("db"), home.clone(), None);
        let mut app = open()?;
        let id = app.library.open("~/Atlas")?;
        app.tick(1)?;
        assert!(app.jobs.is_empty());
        assert!(app.sync_settings(id, Some(2), 1).is_err());
        app.sync_settings(id, Some(1), 1)?;
        drop(app);
        let mut app = open()?;
        assert_eq!(app.library.projects(1)?["projects"][0]["sync_minutes"], 1);
        app.tick(1)?;
        finish(&app, id);
        assert_eq!(app.sync_settings(id, None, 2)?["observations"], 1);
        fs::write(&rules, "Test before release\nKeep migration scripts")?;
        app.tick(60)?;
        assert_eq!(app.sync_settings(id, None, 60)?["checked"], 1);
        app.tick(61)?;
        finish(&app, id);
        let db = memora_memory::MemoryStore::open(home.join("db"), &project)?;
        assert!(db.inbox(10, 62)?.is_empty());
        assert_eq!(
            db.search(None, Some(memora_memory::State::Source), 10, 62)?
                .len(),
            2
        );
        assert!(
            memora_context::ContextEngine::for_store(&db)
                .recall(&memora_context::ContextRequest::new("release", 4096), 62)?
                .selected
                .is_empty()
        );
        app.tick(121)?;
        finish(&app, id);
        assert_eq!(app.sync_settings(id, None, 122)?["observations"], 0);
        app.sync_settings(id, Some(0), 122)?;
        assert!(app.library.projects(1)?["projects"][0]["sync_minutes"].is_null());
        fs::write(&rules, "New rule after disable")?;
        app.tick(500)?;
        assert!(db.inbox(10, 501)?.is_empty());
        assert_eq!(
            db.search(None, Some(memora_memory::State::Source), 10, 501)?
                .len(),
            2
        );
        Ok(())
    }

    #[test]
    fn automatic_review_needs_sync_and_waits_for_a_managed_service() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().canonicalize()?;
        fs::create_dir(home.join("Atlas"))?;
        fs::write(
            home.join("Atlas/AGENTS.md"),
            "Run all tests before release.",
        )?;
        let mut app = Workbench::open(home.join("db"), home, None)?;
        let id = app.library.open("~/Atlas")?;
        assert!(app.set_auto(id, true, 1).is_err());
        assert!(app.sync_settings(id, Some(1), 1)?["auto"].is_null());
        app.set_auto(id, true, 1)?;
        app.tick(1)?;
        finish(&app, id);
        app.tick(3)?;
        let queued = app.sync_settings(id, None, 3)?;
        assert_eq!(queued["auto"]["dirty"], true);
        assert_eq!(queued["organizing"], false);
        assert!(app.dispatch(Command::Brief, Some(id), 3)?["run"].is_null());
        app.sync_settings(id, Some(0), 4)?;
        assert!(app.sync_settings(id, None, 4)?["auto"].is_null());
        Ok(())
    }

    #[test]
    fn idle_tick_sweeps_stale_confirmed_memories_without_wall_clock() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().canonicalize()?;
        let project = home.join("Atlas");
        fs::create_dir(&project)?;
        let db = home.join("db");
        let mut store = memora_memory::MemoryStore::open(&db, &project)?;
        let id = store.propose(
            "local",
            memora_memory::Proposal {
                kind: memora_memory::Kind::Decision,
                content: "Keep idle lifecycle sweep deterministic".into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            10,
        )?;
        store.review(id, memora_memory::Review::Approve, "local", 11)?;
        drop(store);

        let mut app = Workbench::open(db.clone(), home, Some(project.clone()))?;
        let later = 12 + memora_memory::lifecycle::STALE_AFTER;
        app.tick(later)?;
        let queued: i64 = memora_memory::MemoryStore::open(&db, &project)?
            .connection()
            .query_row(
                "SELECT count(*) FROM memory_lifecycle_review WHERE memory_id=? AND state='pending'",
                [id],
                |row| row.get(0),
            )?;
        assert_eq!(queued, 1);
        app.tick(later + 1)?;
        let reused: i64 = memora_memory::MemoryStore::open(&db, &project)?
            .connection()
            .query_row(
                "SELECT count(*) FROM memory_lifecycle_review WHERE memory_id=? AND state='pending'",
                [id],
                |row| row.get(0),
            )?;
        assert_eq!(reused, 1);
        Ok(())
    }
}
