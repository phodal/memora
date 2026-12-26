//! Project maintenance runs independently of the workbench. SQLite holds
//! intent and progress. A kernel lock owns execution, never a cached PID.
use crate::{MemoraService, now, output};
use anyhow::{Context, Result, ensure};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{File, OpenOptions},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::Duration,
};

mod startup;
fn scan_default() -> u32 {
    128
}
fn pattern_default() -> u32 {
    32
}
fn review_default() -> u32 {
    256
}
fn model_default() -> u32 {
    12
}

#[derive(Clone, clap::Args, Serialize, Deserialize)]
pub(crate) struct Plan {
    /// Comma-separated source owners. Only selected sources are scanned.
    #[arg(long,required=true,value_delimiter=',',value_parser=["code","project","claude","codex","cursor","qoder","pi","opencode"])]
    sources: Vec<String>,
    #[arg(long,default_value_t=300,value_parser=clap::value_parser!(u64).range(1..=86400))]
    seconds: u64,
    /// Defer scheduled passes after recent MCP calls or local memory decisions.
    #[arg(long,default_value_t=0,value_parser=clap::value_parser!(i64).range(0..=86400))]
    #[serde(default)]
    idle_seconds: i64,
    /// Include archived sessions from selected agents.
    #[arg(long)]
    archives: bool,
    /// Propose recurring patterns from previously imported project data.
    #[arg(long)]
    patterns: bool,
    /// Allow the local model to consolidate ALL imported project evidence at most once per day.
    #[arg(long,value_parser=clap::value_parser!(u16).range(1..))]
    project_chat_port: Option<u16>,
    /// Maximum discovered files to ingest per pass.
    #[arg(long,default_value_t=scan_default(),value_parser=clap::value_parser!(u32).range(1..))]
    #[serde(default = "scan_default")]
    scan_limit: u32,
    /// Maximum detected patterns to materialize per pass.
    #[arg(long,default_value_t=pattern_default(),value_parser=clap::value_parser!(u32).range(1..))]
    #[serde(default = "pattern_default")]
    pattern_limit: u32,
    /// Maximum visible rule IDs to sweep per pass.
    #[arg(long,default_value_t=review_default(),value_parser=clap::value_parser!(u32).range(1..))]
    #[serde(default = "review_default")]
    review_limit: u32,
    /// Maximum uncached completions per consolidation. Zero disables inference.
    #[arg(long,default_value_t=model_default())]
    #[serde(default = "model_default")]
    model_limit: u32,
    /// Start a detached watcher after the first pass.
    #[arg(long)]
    #[serde(skip)]
    daemon: bool,
}

#[derive(clap::Subcommand)]
pub(crate) enum Action {
    Start,
    Stop,
    Once,
    /// Install a per-user login job to resume this plan unless stopped.
    Autostart {
        #[arg(long)]
        remove: bool,
    },
    /// Resume only a plan which was enabled before shutdown.
    Resume,
    #[command(hide = true)]
    Worker,
}

fn schema(s: &MemoraService) -> Result<()> {
    s.connection().execute_batch(
        "CREATE TABLE IF NOT EXISTS maintenance_plan(
        project TEXT PRIMARY KEY, plan TEXT NOT NULL, home TEXT NOT NULL,
        enabled INTEGER NOT NULL DEFAULT 0, last_attempt INTEGER, last_success INTEGER,
        last_error TEXT, result TEXT, model_attempt INTEGER, worker INTEGER
    );",
    )?;
    Ok(())
}

fn lock_file(s: &MemoraService, db: &Path) -> Result<File> {
    let key = blake3::hash(s.project().as_bytes()).to_hex();
    let mut lock = db
        .canonicalize()
        .context("maintenance requires a persistent database")?
        .into_os_string();
    lock.push(format!(".{key}.lock"));
    Ok(OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock)?)
}

fn running(s: &MemoraService, db: &Path) -> Result<bool> {
    let lock = lock_file(s, db)?;
    match lock.try_lock() {
        Ok(()) => Ok(false),
        Err(std::fs::TryLockError::WouldBlock) => Ok(true),
        Err(e) => Err(e.into()),
    }
}

fn read_plan(s: &MemoraService, home: &Path) -> Result<Plan> {
    let (plan, configured): (String, String) = s
        .connection()
        .query_row(
            "SELECT plan,home FROM maintenance_plan WHERE project=?",
            [s.project()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .context("run memora init --sources <owners> first")?;
    ensure!(
        home.canonicalize()? == Path::new(&configured),
        "home changed; reconfigure with memora init"
    );
    let plan: Plan = serde_json::from_str(&plan)?;
    ensure!(
        !plan.sources.is_empty() && (1..=86400).contains(&plan.seconds),
        "invalid maintenance plan"
    );
    Ok(plan)
}

fn enabled(s: &MemoraService) -> Result<bool> {
    Ok(s.connection().query_row(
        "SELECT enabled FROM maintenance_plan WHERE project=?",
        [s.project()],
        |row| row.get(0),
    )?)
}

pub(crate) fn initialize(s: &mut MemoraService, db: &Path, home: &Path, plan: Plan) -> Result<()> {
    schema(s)?;
    let lock = lock_file(s, db)?;
    lock.try_lock()
        .context("stop the running daemon before changing sources")?;
    let directory = home.canonicalize()?;
    ensure!(directory.is_dir(), "home must be a directory");
    s.connection().execute(
        "INSERT INTO maintenance_plan(project,plan,home) VALUES(?,?,?)
        ON CONFLICT(project) DO UPDATE SET plan=excluded.plan,home=excluded.home,enabled=0,
        worker=NULL,last_error=NULL,last_success=NULL,result=NULL",
        params![
            s.project(),
            serde_json::to_string(&plan)?,
            directory.to_str().context("non UTF-8 home")?
        ],
    )?;
    maintain(s, &directory, &plan)?;
    drop(lock);
    if plan.daemon {
        run(s, db, home, Action::Start)
    } else {
        status(s, db, false)
    }
}

fn maintain(s: &mut MemoraService, home: &Path, plan: &Plan) -> Result<()> {
    let time = now();
    s.connection().execute(
        "UPDATE maintenance_plan SET last_attempt=? WHERE project=?",
        params![time, s.project()],
    )?;
    let mut partial = None;
    let result = (|| -> Result<Value> {
        let last: Option<String> = s.connection().query_row(
            "SELECT result FROM maintenance_plan WHERE project=?",
            [s.project()],
            |r| r.get(0),
        )?;
        let last: Value = serde_json::from_str(last.as_deref().unwrap_or("{}"))?;
        let window = |key: &str, limit: u32| {
            let start = last["next"][key].as_u64().unwrap_or(0) as usize;
            start..start.saturating_add(limit as usize)
        };
        let mut report = json!({"next":{},"used":{},"deferred":[]});
        let mut deferred = Vec::new();
        if plan.sources.iter().any(|a| a != "code") {
            let page = window("scan", plan.scan_limit);
            let scan = s.scan_batch(home, plan.archives, time, &plan.sources, page.clone())?;
            report["used"]["scan"] =
                json!(scan.discovered.min(page.end).saturating_sub(page.start));
            if scan.discovered > page.end {
                report["next"]["scan"] = json!(page.end);
                deferred.push("scan_limit");
            }
            if let Some(first) = scan.errors.first() {
                // The page was attempted. Advance even on a bad file, wrap
                // for retry, and preserve the cursors of unattempted stages.
                for key in ["patterns", "review"] {
                    if let Some(cursor) = last["next"].get(key) {
                        report["next"][key] = cursor.clone();
                    }
                }
                deferred.push("source_error");
                report["deferred"] = json!(deferred);
                report["scan"] = json!(scan);
                partial = Some(report.to_string());
                anyhow::bail!("{} source errors; first: {}", scan.errors.len(), first);
            }
            report["scan"] = json!(scan);
        }
        if plan.sources.iter().any(|a| a == "code") {
            let indexed = s.engine().code_index().refresh()?;
            s.sync_graph_after_code_index(time)?;
            report["code"] = json!(indexed);
        }
        if plan.patterns {
            let page = window("patterns", plan.pattern_limit);
            let (patterns, total) = s.distill_batch(time, page.clone())?;
            report["used"]["patterns"] = json!(total.min(page.end).saturating_sub(page.start));
            if total > page.end {
                report["next"]["patterns"] = json!(page.end);
                deferred.push("pattern_limit");
            }
            report["patterns"] = json!({"created":patterns.created,"reused":patterns.reused,"conflicts":patterns.conflicts});
        }
        let (sweep, next, count) = s.review_batch(
            time,
            last["next"]["review"].as_i64().unwrap_or(0),
            plan.review_limit,
        )?;
        report["used"]["review"] = json!(count);
        if next > 0 {
            report["next"]["review"] = json!(next);
            deferred.push("review_limit");
        }
        report["lifecycle"] =
            json!({"scanned":sweep.scanned,"queued":sweep.queued,"cleared":sweep.cleared});
        if let Some(curation) = s.refresh_curation(time)? {
            report["curation"] =
                json!({"selected":curation.selected,"candidates":curation.candidates.len()});
        }
        report["used"]["model_requests"] = json!(0);
        if let Some(port) = plan.project_chat_port.filter(|_| plan.model_limit > 0) {
            let reserved = s.connection().execute(
                "UPDATE maintenance_plan SET model_attempt=?1 WHERE project=?2
                AND (model_attempt IS NULL OR model_attempt<=?1-86400)",
                params![time, s.project()],
            )?;
            report["consolidation"] = if reserved == 1 {
                match s.consolidate_batch(port, plan.model_limit as usize)? {
                    Some(run) => {
                        report["used"]["model_requests"] = json!(run.model_requests);
                        json!(run)
                    }
                    None => {
                        deferred.push("model_limit");
                        report["used"]["model_requests"] = json!(plan.model_limit);
                        json!("resume_from_cache")
                    }
                }
            } else {
                deferred.push("daily_limit");
                json!("daily_limit")
            };
        }
        report["deferred"] = json!(deferred);
        Ok(report)
    })();
    match result {
        Ok(report) => {
            s.connection().execute("UPDATE maintenance_plan SET last_success=?,result=?,last_error=NULL WHERE project=?",
            params![now(),report.to_string(),s.project()])?;
            Ok(())
        }
        Err(err) => {
            s.connection().execute(
                "UPDATE maintenance_plan SET last_error=?, result=coalesce(?,result) WHERE project=?",
                params![err.to_string(), partial, s.project()],
            )?;
            Err(err)
        }
    }
}

fn deferred_until(s: &MemoraService, plan: &Plan) -> Result<Option<i64>> {
    if plan.idle_seconds == 0 {
        return Ok(None);
    }
    let latest: Option<i64> = s.connection().query_row(
        "SELECT max(t) FROM (
          SELECT max(last_call) AS t FROM mcp_activity WHERE project=?1
          UNION ALL SELECT max(a.at) FROM audit a JOIN memory m ON m.id=a.memory_id
          WHERE m.project=?1 AND a.actor IN ('local','chat'))",
        [s.project()],
        |row| row.get(0),
    )?;
    let time = now();
    Ok(latest
        .map(|t| t.saturating_add(plan.idle_seconds))
        .filter(|t| *t > time))
}

pub(crate) fn status(s: &MemoraService, db: &Path, doctor: bool) -> Result<()> {
    schema(s)?;
    let active = running(s, db)?;
    let info = s.connection().query_row("SELECT plan,enabled,last_attempt,last_success,last_error,result,model_attempt,worker
        FROM maintenance_plan WHERE project=?",[s.project()], |row|Ok(json!({
            "plan":row.get::<_,String>(0)?,"enabled":row.get::<_,bool>(1)?,
            "last_attempt":row.get::<_,Option<i64>>(2)?,"last_success":row.get::<_,Option<i64>>(3)?,
            "last_error":row.get::<_,Option<String>>(4)?,"result":row.get::<_,Option<String>>(5)?,
            "model_attempt":row.get::<_,Option<i64>>(6)?,"pid":if active {row.get::<_,Option<i64>>(7)?}else{None},
        }))).optional()?;
    let mut maintenance = info.unwrap_or(Value::Null);
    for key in ["plan", "result"] {
        if let Some(raw) = maintenance[key].as_str() {
            maintenance[key] = serde_json::from_str(raw)?;
        }
    }
    if !maintenance.is_null() {
        let plan: Plan = serde_json::from_value(maintenance["plan"].clone())?;
        maintenance["deferred_until"] = json!(deferred_until(s, &plan)?);
    }
    let counts = s.connection().query_row("SELECT
        (SELECT count(*) FROM source_record WHERE project=?1 AND live),
        (SELECT count(*) FROM memory WHERE project=?1 AND state='pending'),
        (SELECT count(*) FROM memory_comparison WHERE project=?1 AND state='pending')",
        [s.project()], |r|Ok(json!({"live_records":r.get::<_,i64>(0)?,"pending_memories":r.get::<_,i64>(1)?,"comparisons":r.get::<_,i64>(2)?})))?;
    let mut report = json!({"running":active,"maintenance":maintenance,"counts":counts});
    if doctor {
        let mut advice = vec![];
        if maintenance.is_null() {
            advice.push("Choose sources with memora init --sources project")
        }
        if maintenance["enabled"] == true && !active {
            advice.push("Worker exited. Run memora daemon start")
        }
        if !maintenance["last_error"].is_null() {
            advice.push(
                "Check last_error, fix the source and retry with memora daemon once while stopped",
            )
        }
        if maintenance["plan"]["sources"]
            .as_array()
            .is_some_and(|items| items.iter().any(|i| i == "code"))
            && memora_memory::repository::identity(s.project()).is_none()
        {
            advice.push("Verify the Git worktree root or remove code from --sources")
        }
        report["advice"] = json!(advice);
    }
    output(report)
}

pub(crate) fn run(s: &mut MemoraService, db: &Path, home: &Path, action: Action) -> Result<()> {
    schema(s)?;
    if matches!(action, Action::Stop) {
        s.connection().execute(
            "UPDATE maintenance_plan SET enabled=0 WHERE project=?",
            [s.project()],
        )?;
        for _ in 0..60 {
            if !running(s, db)? {
                return status(s, db, false);
            }
            thread::sleep(Duration::from_millis(50));
        }
        anyhow::bail!("stop requested; current maintenance pass still running")
    }
    let home = home.canonicalize()?;
    match action {
        Action::Autostart { remove } => {
            if !remove {
                read_plan(s, &home)?;
            }
            startup::configure(&home, &db.canonicalize()?, s.project(), remove)
        }
        Action::Once | Action::Worker | Action::Resume => {
            if matches!(action, Action::Resume) && (!enabled(s)? || running(s, db)?) {
                return status(s, db, false);
            }
            let lock = lock_file(s, db)?;
            lock.try_lock().context("maintenance already running")?;
            let plan = read_plan(s, &home)?;
            if matches!(action, Action::Once) {
                maintain(s, &home, &plan)?;
                drop(lock);
                return status(s, db, false);
            }
            s.connection().execute(
                "UPDATE maintenance_plan SET worker=? WHERE project=?",
                params![std::process::id(), s.project()],
            )?;
            while enabled(s)? {
                // A temporarily unavailable project or home is not evidence
                // that previously imported streams have been deleted.
                if Path::new(s.project()).canonicalize().ok().as_deref()
                    != Some(Path::new(s.project()))
                    || home.canonicalize().ok().as_deref() != Some(home.as_path())
                {
                    s.connection().execute("UPDATE maintenance_plan SET last_error='project or home unavailable' WHERE project=?", [s.project()])?;
                } else if deferred_until(s, &plan)?.is_none() {
                    let _ = maintain(s, &home, &plan);
                }
                for _ in 0..plan.seconds {
                    if !enabled(s)? {
                        break;
                    }
                    thread::sleep(Duration::from_secs(1));
                }
            }
            s.connection().execute(
                "UPDATE maintenance_plan SET worker=NULL WHERE project=?",
                [s.project()],
            )?;
            Ok(())
        }
        Action::Start => {
            read_plan(s, &home)?;
            if running(s, db)? {
                return status(s, db, false);
            }
            s.connection().execute(
                "UPDATE maintenance_plan SET enabled=1, worker=NULL WHERE project=?",
                [s.project()],
            )?;
            let mut cmd = Command::new(std::env::current_exe()?);
            cmd.arg("--db")
                .arg(db.canonicalize()?)
                .arg("--project")
                .arg(s.project())
                .arg("--home")
                .arg(home)
                .args(["daemon", "worker"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                cmd.process_group(0);
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x08000000);
            }
            let mut child = cmd.spawn()?;
            for _ in 0..100 {
                // Poll the registration first. Probing with an exclusive
                // lock here can otherwise race the child's first acquisition.
                let registered: bool = s.connection().query_row(
                    "SELECT worker IS NOT NULL FROM maintenance_plan WHERE project=?",
                    [s.project()],
                    |r| r.get(0),
                )?;
                if registered && running(s, db)? {
                    return status(s, db, false);
                }
                ensure!(
                    child.try_wait()?.is_none(),
                    "maintenance worker exited before startup"
                );
                thread::sleep(Duration::from_millis(50));
            }
            anyhow::bail!("worker startup not confirmed; check memora doctor")
        }
        Action::Stop => unreachable!(),
    }
}
