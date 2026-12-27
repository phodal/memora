//! One SQLite writer per workbench. A project switch supersedes queued work;
//! independently committed vector batches survive a switch or process exit.
mod budget;
mod changes;
mod eta;
#[cfg(test)]
mod eta_replay;
mod pool;
mod router;
mod scheduler;
pub(crate) mod translate;
use crate::library::Library;
use crate::models::Models;
use anyhow::{Result, ensure};
use memora_code::schedule::{self, IndexMode, QueueDepths, Readiness};
use memora_context::code::{IndexTimer, Priority, TrackedTree, VectorProgress};
use memora_memory::{MemoryStore, embedding, models};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const POLL: Duration = Duration::from_secs(2);

// Historical item-count curve. Dispatch now uses the latency budget in
// `memora_code::schedule` instead of this count. The curve stays so the
// 100 ms hand-off it encoded can still be checked on its own.
#[cfg_attr(not(test), allow(dead_code))]
fn next_batch(size: usize, elapsed: Duration) -> usize {
    match elapsed.as_millis() {
        0..=65 => (size + 1).min(8),
        66..=125 => size,
        _ => (size / 2).max(1),
    }
}

// Native chat and the HTTP workbench can enter local inference on separate
// threads. They share the same GPU. Dropping a guard also covers cancellation.
static FOREGROUND: AtomicUsize = AtomicUsize::new(0);

#[must_use]
pub(crate) struct Foreground(());

pub(crate) fn foreground() -> Foreground {
    FOREGROUND.fetch_add(1, Ordering::AcqRel);
    Foreground(())
}

impl Drop for Foreground {
    fn drop(&mut self) {
        FOREGROUND.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Phase {
    #[default]
    Scanning,
    Preparing,
    WaitingModel,
    LoadingModel,
    ModelPaused,
    CustomPort,
    Yielding,
    Embedding,
    Ready,
    Unavailable,
    Failed,
    Retry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gate {
    External,
    Paused,
    Retry,
    Loading,
    Missing,
    Ready,
}

/// `phase` stays the host activity. `search_ready` is the interactive gate and
/// stays set while a foreground query temporarily reports [`Phase::Yielding`].
fn decide_phase(pending: bool, foreground: bool, search_ready: bool, gate: Gate) -> Phase {
    if !pending {
        Phase::Ready
    } else if foreground {
        Phase::Yielding
    } else {
        match gate {
            Gate::External => Phase::CustomPort,
            Gate::Paused => Phase::ModelPaused,
            Gate::Retry => Phase::Retry,
            Gate::Loading => Phase::LoadingModel,
            Gate::Missing => Phase::WaitingModel,
            Gate::Ready if search_ready => Phase::Ready,
            Gate::Ready => Phase::Embedding,
        }
    }
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn whole_seconds(value: Option<f64>) -> Option<u64> {
    value.map(|secs| secs.max(0.0).round() as u64)
}

#[derive(Clone, Debug, Default, Serialize)]
struct ScheduleReport {
    mode: IndexMode,
    target: Readiness,
    items_per_sec: f64,
    tokens_per_sec: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    eta_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tail_eta_seconds: Option<u64>,
    dispatch_paused: bool,
    cpu_reserved: bool,
    overhead_ms: u64,
    batch_budget_ms: u64,
    batch_tokens: usize,
    queue: QueueDepths,
    work: schedule::IndexWork,
    wall_eta: bool,
    foreground_active: bool,
    foreground_waits: u64,
    foreground_wait_ms: u64,
    queries: u64,
    query_wait_ms: u64,
    reserve_denials: u64,
}

#[derive(Default)]
struct QueryHints {
    paths: Mutex<VecDeque<String>>,
}

impl QueryHints {
    fn note<'a>(&self, paths: impl Iterator<Item = &'a str>) {
        let mut queued = self.paths.lock().unwrap();
        for path in paths {
            if path.is_empty() || queued.iter().any(|seen| seen == path) {
                continue;
            }
            if queued.len() >= 32 {
                queued.pop_front();
            }
            queued.push_back(path.to_owned());
        }
    }

    fn snapshot(&self) -> Vec<String> {
        self.paths.lock().unwrap().iter().cloned().collect()
    }
}

#[derive(Clone, Default, Serialize)]
struct Status {
    phase: Phase,
    // A refresh can replace every definition without changing the file or symbol count.
    code_generation: u64,
    scanned: usize,
    total: usize,
    files: usize,
    updated: usize,
    reused: usize,
    parsed: usize,
    blob_hits: usize,
    removed: usize,
    skipped_files: usize,
    symbols: usize,
    reused_vectors: usize,
    cache_hits: usize,
    primary_vectors: usize,
    cpu_vectors: usize,
    cpu_threads: usize,
    parallel: bool,
    #[serde(flatten)]
    vectors: VectorProgress,
    priority: Option<Priority>,
    readiness: Readiness,
    search_ready: bool,
    background: bool,
    schedule: ScheduleReport,
}

impl Status {
    fn label(&self) -> String {
        let v = self.vectors;
        let done = v.covered_symbols + v.module_vectors;
        let total = self.symbols + v.modules;
        let files = self.files;
        match self.phase {
            Phase::Scanning if self.total == 0 => "正在检查代码…".into(),
            Phase::Scanning if self.total == self.scanned => "正在关联代码符号…".into(),
            Phase::Scanning => format!("代码索引 · {}/{} 文件", self.scanned, self.total),
            Phase::Preparing => format!("代码可查 · {files} 文件\n正在匹配可复用向量…"),
            Phase::WaitingModel if done > 0 => {
                format!("代码可查 · {files} 文件\n语义覆盖 {done}/{total} · 等待模型")
            }
            Phase::WaitingModel => format!("代码可查 · {files} 文件\n词项检索可用，无需模型"),
            Phase::ModelPaused => "代码可查 · 向量服务已暂停，请重启向量模型".into(),
            Phase::LoadingModel => format!("代码可查 · {files} 文件\n向量模型加载中…"),
            Phase::CustomPort => format!("代码可查 · {files} 文件\n自定义向量端口仅供手动使用"),
            Phase::Yielding => format!("代码可查 · {files} 文件\n向量等待前台任务"),
            Phase::Embedding if v.pending_chunks > 0 => format!(
                "代码可查 · {files} 文件\n按需补齐正文 · 待处理 {}",
                v.pending_chunks
            ),
            Phase::Embedding => {
                let devices = if cfg!(target_os = "macos") && self.cpu_vectors > 0 {
                    " · CPU + GPU"
                } else {
                    ""
                };
                format!("代码可查 · {files} 文件\n语义覆盖 {done}/{total}{devices}")
            }
            Phase::Ready if self.background => {
                format!("搜索就绪 · {files} 文件\n后台补齐语义 {done}/{total}")
            }
            Phase::Ready if files == 0 => "没有支持的已跟踪源码".into(),
            Phase::Ready if self.symbols == 0 => format!("已检查 {files} 文件 · 未找到代码定义"),
            Phase::Ready if v.skipped > 0 => format!(
                "代码可查 · {files} 文件\n语义覆盖 {done}/{total} · 跳过 {}",
                v.skipped
            ),
            Phase::Ready => {
                let reuse = if self.cache_hits > 0 {
                    format!(" · 复用 {}", self.cache_hits)
                } else {
                    String::new()
                };
                format!(
                    "索引就绪 · {files} 文件{reuse}\n正文按需 · 已补 {} 片段",
                    v.chunk_vectors
                )
            }
            Phase::Unavailable => String::new(),
            Phase::Failed => "代码索引失败，稍后重试".into(),
            Phase::Retry => format!("代码可查 · {files} 文件\n向量服务异常，稍后重试"),
        }
    }

    fn stop(&mut self, phase: Phase) {
        self.phase = phase;
        self.background = false;
        self.search_ready = false;
        self.schedule.dispatch_paused = false;
        self.schedule.foreground_active = false;
    }
}

struct Request {
    matrix: Arc<memora_context::code::VectorCache>,
    router: Arc<router::Router>,
    hints: Arc<QueryHints>,
    project: String,
    status: Weak<Mutex<Status>>,
}

impl Request {
    fn active(&self) -> bool {
        !self.router.cancelled() && self.status.strong_count() > 0
    }
    fn update(&self, f: impl FnOnce(&mut Status)) {
        if let Some(s) = self.status.upgrade() {
            f(&mut s.lock().unwrap());
        }
    }
}

/// SQLite has one writer, even in WAL mode. Signal only actual contention:
/// browsing a project must never starve its initial full-text build.
#[derive(Default, Clone)]
pub(crate) struct Writes(Arc<AtomicBool>);

impl Writes {
    fn prioritize(&self, db: &mut rusqlite::Connection) -> Result<()> {
        let waiting = self.0.clone();
        // Acquire the lock before reading in a read-modify-write transaction.
        // Upgrading an outdated WAL snapshot would bypass the busy handler.
        db.set_transaction_behavior(rusqlite::TransactionBehavior::Immediate);
        db.busy_handler(Some(move |attempt: i32| {
            if attempt >= 500 {
                return false;
            }
            waiting.store(true, Ordering::Release);
            thread::sleep(Duration::from_millis(10));
            true
        }))?;
        Ok(())
    }

    pub fn open(&self, path: &str, project: String) -> Result<MemoryStore> {
        let mut db = MemoryStore::database(path)?;
        self.prioritize(&mut db)?;
        Ok(MemoryStore::registered(db, project))
    }
}

pub(crate) struct Indexing {
    pub writes: Writes,
    matrix: Arc<memora_context::code::VectorCache>,
    router: Arc<router::Router>,
    pub adaptive: bool,
    tx: mpsc::Sender<Request>,
    thread: thread::Thread,
    current: Option<(i64, Arc<Mutex<Status>>)>,
    hints: Arc<QueryHints>,
}

impl Indexing {
    pub fn new(library: &mut Library, models: &Arc<Mutex<Models>>) -> Result<Self> {
        let db = library.db.path().unwrap_or_default().to_owned();
        let writes = Writes::default();
        writes.prioritize(&mut library.db)?;
        let waiting = writes.0.clone();
        let models = Arc::downgrade(models);
        let (tx, rx) = mpsc::channel::<Request>();
        let worker = thread::Builder::new()
            .name("memora-code".into())
            .spawn(move || {
                for request in rx {
                    while request.active() {
                        let Err(e) = watch(&db, &request, &models, &waiting) else {
                            break;
                        };
                        if !request.active() {
                            break;
                        }
                        if !std::path::Path::new(&request.project).is_dir() {
                            request.update(|s| s.stop(Phase::Unavailable));
                            break;
                        }
                        eprintln!("Memora code index: {e}");
                        request.update(|s| s.stop(Phase::Failed));
                        thread::park_timeout(Duration::from_secs(10));
                    }
                }
            })?;
        let mut indexing = Self {
            writes,
            matrix: Default::default(),
            router: Default::default(),
            adaptive: std::env::var("MEMORA_INDEX_ROUTE").as_deref() != Ok("fixed"),
            tx,
            thread: worker.thread().clone(),
            current: None,
            hints: Arc::default(),
        };
        if let Some(id) = library.initial {
            indexing.activate(id, library.path(id)?)?;
        }
        Ok(indexing)
    }

    pub fn activate(&mut self, id: i64, project: String) -> Result<()> {
        if let Some((active, status)) = &self.current
            && *active == id
            && !matches!(
                status.lock().unwrap().phase,
                Phase::Unavailable | Phase::Failed
            )
        {
            return Ok(());
        }
        self.matrix = Arc::default();
        let status = Arc::new(Mutex::new(Status::default()));
        self.router = Arc::new(self.router.next_project());
        self.hints = Arc::default();
        self.tx.send(Request {
            matrix: self.matrix.clone(),
            router: self.router.clone(),
            hints: self.hints.clone(),
            project,
            status: Arc::downgrade(&status),
        })?;
        self.current = Some((id, status));
        self.thread.unpark();
        Ok(())
    }

    pub fn encode(&self, models: &Mutex<Models>, port: u16, text: &str) -> Result<embedding::Unit> {
        self.router.encode(models, port, text)
    }

    pub fn matrix(&self, id: i64) -> Result<&memora_context::code::VectorCache> {
        ensure!(
            self.current
                .as_ref()
                .is_some_and(|(active, _)| *active == id),
            "inactive project"
        );
        Ok(&self.matrix)
    }

    pub fn note_paths<'a>(&self, paths: impl Iterator<Item = &'a str>) {
        self.hints.note(paths);
    }

    pub fn status(&self, id: i64) -> Result<Value> {
        let Some((_, status)) = self.current.as_ref().filter(|(active, _)| *active == id) else {
            return Ok(json!({"phase":"inactive","label":""}));
        };
        // Copy under the lock, then serialize. Status polls should not wait
        // on the indexer thread's next write.
        let status = status.lock().unwrap().clone();
        let mut value = serde_json::to_value(&status)?;
        value["label"] = json!(status.label());
        Ok(value)
    }
}

impl Drop for Indexing {
    fn drop(&mut self) {
        self.router.cancel();
        self.current = None;
        self.thread.unpark();
    }
}

fn bind_current_space(
    index: &memora_code::CodeIndex<'_>,
    tree: &memora_code::TrackedTree,
    managed_weights: Option<[u8; 32]>,
    port: u16,
    check: impl FnMut() -> anyhow::Result<()>,
) -> Result<(usize, String)> {
    if let Some(weights) = managed_weights {
        let hits = index.bind_worktree(tree, &weights, check)?;
        let identity = space_identity(Some(weights), port)
            .ok_or_else(|| anyhow::anyhow!("managed embedding identity unavailable"))?;
        return Ok((hits, identity));
    }
    let space = memora_model::resolve_embedding_space(&memora_model::client(2), port)?;
    let hits = index.bind_worktree_backend(
        tree,
        &space.weights,
        space.namespace_backend(),
        space.legacy_llama,
        check,
    )?;
    Ok((
        hits,
        format!(
            "{}:{}:{}",
            space.namespace_backend(),
            hex_digest(&space.weights),
            space.legacy_llama
        ),
    ))
}

fn space_identity(managed_weights: Option<[u8; 32]>, port: u16) -> Option<String> {
    if let Some(weights) = managed_weights {
        return Some(format!(
            "{}:{}:true",
            memora_model::LEGACY_LLAMA_BACKEND,
            hex_digest(&weights)
        ));
    }
    let space = memora_model::resolve_embedding_space(&memora_model::client(2), port).ok()?;
    Some(format!(
        "{}:{}:{}",
        space.namespace_backend(),
        hex_digest(&space.weights),
        space.legacy_llama
    ))
}

fn hex_digest(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn watch(
    db: &str,
    job: &Request,
    models: &Weak<Mutex<Models>>,
    waiting: &AtomicBool,
) -> Result<()> {
    let mut changes = changes::Changes::new(&job.project);
    let Some(mut tree) = TrackedTree::discover(&job.project)? else {
        job.update(|s| s.stop(Phase::Unavailable));
        return Ok(());
    };
    ensure!(!db.is_empty(), "code indexing needs a persistent database");
    let center = MemoryStore::open(db, &job.project)?;
    ensure!(center.project() == job.project, "project directory changed");
    let engine = memora_context::ContextEngine::for_store(&center);
    let index = engine.code_index();
    let version = || {
        center
            .connection()
            .query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))
    };
    let service = || {
        models
            .upgrade()
            .and_then(|m| m.lock().unwrap().managed_embedding())
    };
    let custom = || -> Result<bool> {
        let settings = models::Settings::read(center.connection())?;
        let listen = models
            .upgrade()
            .and_then(|host| host.lock().unwrap().managed_embed_port());
        Ok(listen.is_none() && settings.embedding != memora_model::DEFAULT_EMBEDDING_PORT)
    };
    // An initial GGUF digest reads hundreds of MiB. Overlap it with
    // parsing, even on a warm database. The model loop still checks the
    // live process and the weight stamps before using a cached digest.
    let mut prefetch = if !custom()?
        && let Some((_, model)) = service()
    {
        thread::Builder::new()
            .name("memora-code-weights".into())
            .spawn(move || {
                let mut timer = IndexTimer::start();
                let _ = model.fingerprint();
                timer.lap("model.prefetch", 1);
            })
            .ok()
    } else {
        None
    };
    let policy = schedule::IndexPolicy::from_env();
    let wall_eta = std::env::var("MEMORA_INDEX_ETA").as_deref() == Ok("wall");
    let mut checks = memora_context::code::FileChecks::default();
    let mut foreground_waits = 0u64;
    let mut foreground_wait_ms = 0u64;
    let mut yield_since: Option<Instant> = None;
    'scan: while job.active() {
        waiting.store(false, Ordering::Release);
        let check = || {
            ensure!(job.active(), "project changed");
            ensure!(!waiting.load(Ordering::Acquire), "foreground write pending");
            Ok(())
        };
        let refresh = index.refresh_watched(&tree, Some(&mut checks), |done, total| {
            check()?;
            job.update(|s| {
                s.phase = Phase::Scanning;
                s.scanned = done;
                s.total = total;
            });
            Ok(())
        });
        if refresh.is_err() && waiting.load(Ordering::Acquire) && job.active() {
            thread::park_timeout(Duration::from_millis(100));
            tree = TrackedTree::read(&job.project)?;
            continue;
        }
        let report = refresh?;
        job.update(|s| {
            // A second connection may have indexed this tree change first.
            // Publish every completed scan, even if all rows were reusable.
            s.code_generation += 1;
            s.phase = Phase::Preparing;
            s.files = report.updated + report.reused;
            s.updated = report.updated;
            s.reused = report.reused;
            s.parsed = report.parsed;
            s.blob_hits = report.blob_hits;
            s.removed = report.removed;
            s.skipped_files = report.skipped;
            s.symbols = report.symbols;
            s.reused_vectors = report.reused_vectors;
            s.cache_hits = report.cache_hits;
            s.vectors = VectorProgress {
                chunks: report.chunks,
                modules: report.modules,
                ..Default::default()
            };
            s.priority = None;
        });
        if let Some(worker) = prefetch.take() {
            let _ = worker.join();
        }
        let mut next_scan = Instant::now() + POLL;
        // Reattach on model start or stop without rebuilding the source index.
        'model: while job.active() {
            let mut timer = IndexTimer::start();
            let external = custom()?;
            let managed = if external { None } else { service() };
            let pid = managed.as_ref().map(|(id, _)| *id);
            let embed_port = pid.and_then(|_| {
                models
                    .upgrade()
                    .and_then(|host| host.lock().unwrap().managed_embed_port())
            });
            let mut parallel = false;
            let mut threads = 0;
            let settings_port = models::Settings::read(center.connection())?.embedding;
            let managed_weights = if let Some((_, model)) = &managed {
                let weights = model.fingerprint()?;
                timer.lap("model.fingerprint", 1);
                parallel = model.parallel;
                threads = model.cpu_threads;
                Some(weights)
            } else {
                None
            };
            waiting.store(false, Ordering::Release);
            let bind = bind_current_space(
                &index,
                &tree,
                managed_weights,
                embed_port.unwrap_or(settings_port),
                check,
            );
            if bind.is_err() && waiting.load(Ordering::Acquire) && job.active() {
                thread::park_timeout(Duration::from_millis(100));
                continue;
            }
            // An unreachable external port leaves the previous namespace in
            // place; search still refuses to mix backends.
            let mut bound_backend = match bind {
                Ok((hits, backend)) => {
                    timer.lap("model.bind", hits);
                    job.update(|s| s.cache_hits += hits);
                    Some(backend)
                }
                Err(error) if managed_weights.is_some() => return Err(error),
                Err(_) => None,
            };
            let mut next_identity = Instant::now() + POLL;
            let recent = tree.recent(8);
            let mut seen = version()?;
            let mut queue = index.automatic_queue(&report.changed_paths, &recent)?;
            timer.lap("model.queue", queue.backlog());
            let mut initial = Some(timer);
            let endpoint = managed
                .as_ref()
                .zip(embed_port)
                .map(|((pid, model), port)| scheduler::Endpoint {
                    pid: *pid,
                    port,
                    launch: model.launch,
                });
            let mut pool = pool::Pool::new(
                models,
                endpoint,
                parallel,
                threads != 0,
                job.router.clone(),
                policy.batch_budget,
            )?;
            let mut verified = false;
            // `warm` syncs whatever is already committed. Search-ready loads
            // the partial matrix; summary completion loads the tail. Queries
            // also sync, but the second warm keeps that cost off the first
            // request after the queue drains.
            let mut warmed_search = false;
            let mut warmed_complete = false;
            let mut released = false;
            let mut next_demand = Instant::now();
            while job.active() {
                if Instant::now() >= changes.next(next_scan) {
                    changes.scanned();
                    let next = TrackedTree::read(&job.project)?;
                    if tree != next {
                        tree = next;
                        continue 'scan;
                    }
                    let current = version()?;
                    if current != seen && pid.is_none() && queue.priority().is_some() {
                        seen = current;
                        queue = index.automatic_queue(&report.changed_paths, &recent)?;
                        released = false;
                    }
                    next_scan = Instant::now() + POLL;
                }
                if custom()? != external
                    || (!external
                        && service().map(|(id, model)| (id, model.launch))
                            != managed.as_ref().map(|(id, model)| (*id, model.launch)))
                {
                    continue 'model;
                }
                let current_port = models::Settings::read(center.connection())?.embedding;
                if current_port != settings_port {
                    continue 'model;
                }
                if Instant::now() >= next_identity {
                    if bound_backend.is_none() {
                        continue 'model;
                    }
                    let current = space_identity(managed_weights, current_port);
                    if current != bound_backend {
                        continue 'model;
                    }
                    bound_backend = current;
                    next_identity = Instant::now() + POLL;
                }
                if Instant::now() >= next_demand {
                    queue.poll_requests()?;
                    next_demand = Instant::now() + Duration::from_millis(100);
                }
                let foreground_busy = FOREGROUND.load(Ordering::Acquire) > 0;
                if foreground_busy {
                    if yield_since.is_none() {
                        yield_since = Some(Instant::now());
                        foreground_waits = foreground_waits.saturating_add(1);
                    }
                } else if let Some(started) = yield_since.take() {
                    foreground_wait_ms =
                        foreground_wait_ms.saturating_add(started.elapsed().as_millis() as u64);
                }
                let depths = queue.depths();
                if !foreground_busy && depths.file_open() == 0 && depths.brief > 0 {
                    let hinted = job.hints.snapshot();
                    queue.order_background_tail(&hinted)?;
                }
                let stage = queue.stage();
                pool.set_paused(foreground_busy && depths.summary_open() + depths.demand > 0);
                let throughput = pool.throughput();
                let route = job.router.metrics();
                let (eta, tail) = if wall_eta {
                    pool.wall_eta(&queue, policy.target)
                } else {
                    (
                        throughput.eta_seconds(&depths),
                        throughput.tail_seconds(&depths, policy.target),
                    )
                };
                let search_ready = schedule::hold_search(released, &policy, stage, tail);
                if search_ready {
                    released = true;
                }
                let pending = queue.priority().or_else(|| pool.active());
                let background = search_ready && stage < Readiness::SummaryIndexComplete;
                if pending.is_none() {
                    pool.idle();
                    if let Some(mut timer) = initial.take() {
                        timer.lap("model.ready", queue.progress().covered_symbols);
                    }
                    if job.active() && !foreground_busy && !warmed_complete {
                        warmed_complete = true;
                        // Optional acceleration. A failed warmup must not fail indexing.
                        let _ = job.matrix.warm(&index);
                    }
                } else if search_ready && !warmed_search && !foreground_busy {
                    warmed_search = true;
                    let mut timer = IndexTimer::start();
                    timer.lap("model.search_ready", queue.progress().covered_symbols);
                    let _ = job.matrix.warm(&index);
                }
                let gate = if pending.is_some() && !foreground_busy {
                    if external {
                        Gate::External
                    } else if let (Some(_pid), Some(port)) = (pid, embed_port) {
                        if pool.paused() {
                            Gate::Paused
                        } else if pool.retrying() {
                            verified = false;
                            Gate::Retry
                        } else if verified || models::catalog(port, None, embedding::MODEL).is_ok()
                        {
                            verified = true;
                            Gate::Ready
                        } else {
                            Gate::Loading
                        }
                    } else {
                        Gate::Missing
                    }
                } else {
                    Gate::Ready
                };
                if matches!(gate, Gate::Ready)
                    && pending.is_some()
                    && !foreground_busy
                    && endpoint.is_some()
                {
                    pool.dispatch(&mut queue, job)?;
                }
                let phase = decide_phase(pending.is_some(), foreground_busy, search_ready, gate);
                let delay = match phase {
                    Phase::Yielding => Duration::from_millis(50),
                    Phase::Ready if background => Duration::from_millis(20),
                    Phase::Ready if pid.is_some() => Duration::from_millis(100),
                    Phase::WaitingModel | Phase::Ready | Phase::CustomPort => POLL,
                    _ => Duration::from_millis(400),
                };
                let report = ScheduleReport {
                    mode: if search_ready && stage < Readiness::SummaryIndexComplete {
                        schedule::IndexMode::Progressive
                    } else {
                        schedule::IndexMode::FastFull
                    },
                    target: policy.target,
                    items_per_sec: round1(throughput.items_per_sec),
                    tokens_per_sec: round1(throughput.tokens_per_sec),
                    eta_seconds: whole_seconds(eta),
                    tail_eta_seconds: whole_seconds(tail),
                    dispatch_paused: foreground_busy && pending.is_some(),
                    cpu_reserved: route.cpu_reserved,
                    overhead_ms: throughput.overhead.as_millis() as u64,
                    batch_budget_ms: policy.batch_budget.as_millis() as u64,
                    batch_tokens: throughput.batch_tokens,
                    queue: queue.depths(),
                    work: queue.work(),
                    wall_eta,
                    foreground_active: foreground_busy,
                    foreground_waits,
                    foreground_wait_ms,
                    queries: route.queries,
                    query_wait_ms: route.query_wait_ms,
                    reserve_denials: route.reserve_denials,
                };
                job.update(|s| {
                    s.phase = phase;
                    s.vectors = queue.progress();
                    s.priority = pending;
                    s.parallel = parallel;
                    s.cpu_threads = threads;
                    s.readiness = stage;
                    s.search_ready = search_ready;
                    s.background = background;
                    s.schedule = report;
                });
                if pool.active().is_some() {
                    pool.collect(&mut queue, job)?;
                } else {
                    thread::park_timeout(
                        delay.min(
                            changes
                                .next(next_scan)
                                .saturating_duration_since(Instant::now()),
                        ),
                    );
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Command, Workbench};
    use std::{fs, path::Path};

    #[test]
    fn batch_feedback_is_bounded_and_stable_around_the_target() {
        let tick = |size, ms| next_batch(size, Duration::from_millis(ms));
        assert_eq!(tick(4, 45), 5);
        assert_eq!(tick(8, 5), 8);
        assert_eq!(tick(4, 100), 4);
        assert_eq!(tick(4, 180), 2);
        assert_eq!(tick(1, 500), 1);
    }

    #[test]
    fn search_ready_opens_while_a_background_tail_is_still_embedding() {
        use super::{Gate, Phase, decide_phase};
        assert_eq!(decide_phase(true, false, true, Gate::Ready), Phase::Ready);
        assert_eq!(
            decide_phase(true, false, false, Gate::Ready),
            Phase::Embedding
        );
        assert_eq!(decide_phase(true, true, true, Gate::Ready), Phase::Yielding);
        assert_eq!(decide_phase(false, true, true, Gate::Missing), Phase::Ready);
        assert_eq!(
            decide_phase(true, false, true, Gate::Missing),
            Phase::WaitingModel
        );
        assert_eq!(
            decide_phase(true, false, false, Gate::Loading),
            Phase::LoadingModel
        );
        assert_eq!(
            decide_phase(true, false, true, Gate::External),
            Phase::CustomPort
        );
        assert_eq!(decide_phase(true, false, true, Gate::Retry), Phase::Retry);
    }

    fn fixture(root: &Path, count: usize) -> Result<()> {
        fs::create_dir_all(root)?;
        for i in 0..count {
            fs::write(
                root.join(format!("source{i}.rs")),
                format!("fn item{i}() {{}}\n"),
            )?;
        }
        fs::write(root.join("AGENTS.md"), "Run all tests before release.\n")?;
        for cmd in [vec!["init", "-q"], vec!["add", "."]] {
            assert!(
                std::process::Command::new("git")
                    .args(cmd)
                    .current_dir(root)
                    .status()?
                    .success()
            );
        }
        fs::write(root.join("unregistered.rs"), "fn private_copy(){}")?;
        Ok(())
    }

    fn wait(app: &mut Workbench, id: i64, phase: &str) -> Result<Value> {
        let expected_phase = phase.to_owned();
        wait_until(app, id, phase, move |status| {
            status["phase"] == expected_phase
                || (expected_phase == "waiting_model"
                    && status["phase"] == "yielding"
                    && status["schedule"]["foreground_active"] == true
                    && status["schedule"]["dispatch_paused"] == true
                    && status["readiness"] == "lexical_ready"
                    && status["schedule"]["queue"]["modules"].as_u64().unwrap_or(0) > 0)
        })
    }

    fn wait_until(
        app: &mut Workbench,
        id: i64,
        phase: &str,
        check: impl Fn(&Value) -> bool,
    ) -> Result<Value> {
        let start = Instant::now();
        loop {
            let s = app.dispatch(Command::CodeStatus { activate: false }, Some(id), 0)?;
            let phase_matches =
                s["phase"] == phase || (phase == "waiting_model" && s["phase"] == "yielding");
            if phase_matches && check(&s) {
                return Ok(s);
            }
            ensure!(
                start.elapsed() < Duration::from_secs(60),
                "waiting for {phase}, got {s}"
            );
            thread::sleep(Duration::from_millis(15));
        }
    }

    #[test]
    fn opening_tracks_only_selected_git_sources_and_does_not_import_sessions() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().canonicalize()?;
        let db = home.join("db");
        let first = home.join("first");
        fixture(&first, 3)?;
        fixture(&home.join("second"), 1)?;
        let mut app = Workbench::open(db.clone(), home.clone(), Some(first.clone()))?;
        let a = app.library.initial.unwrap();
        let s = wait(&mut app, a, "waiting_model")?;
        assert_eq!(
            (s["files"].as_u64(), s["chunk_vectors"].as_u64()),
            (Some(4), Some(0))
        );
        assert_eq!(s["readiness"], "lexical_ready");
        assert_eq!(s["search_ready"], false);
        assert_eq!(s["background"], false);
        assert_eq!(s["schedule"]["mode"], "fast_full");
        assert_eq!(s["schedule"]["target"], "file_coverage_ready");
        let queued = &s["schedule"]["queue"];
        let file_open = queued["changed"].as_u64().unwrap_or(0)
            + queued["recent"].as_u64().unwrap_or(0)
            + queued["overview"].as_u64().unwrap_or(0);
        assert!(
            file_open > 0,
            "file coverage should still be queued: {queued}"
        );
        assert_eq!(s["schedule"]["dispatch_paused"], s["phase"] == "yielding");
        assert_eq!(app.library.projects(1)?["projects"][0]["records"], 0);
        let examples = app.dispatch(Command::CodeExamples, Some(a), 0)?;
        assert_eq!(examples.as_array().unwrap().len(), 3);
        for hit in examples.as_array().unwrap() {
            assert!(hit["name"].as_str().unwrap().starts_with("item"));
        }
        let a_center = MemoryStore::open(&db, &first)?;
        let search = |query| {
            memora_context::ContextEngine::for_store(&a_center)
                .code_index()
                .search(query, 4, false, &[])
        };
        assert_eq!(search("item1")?.hits[0].location.path, "source1.rs");
        assert!(search("private_copy")?.hits.is_empty());
        assert_eq!(search("Run all tests")?.hits[0].location.path, "AGENTS.md");
        let foreground = foreground();
        // Priority describes the latest scan. A deletion-only scan has no
        // remaining symbol to queue as changed, so observe the edit first.
        let replacement = home.join("replacement.rs");
        fs::write(&replacement, "fn different_name() {}\n")?;
        fs::rename(replacement, first.join("source1.rs"))?;
        let changed = wait_until(&mut app, a, "yielding", |s| s["updated"] == 1)?;
        assert_ne!(changed["code_generation"], s["code_generation"]);
        assert_eq!(changed["files"], 4);
        assert_eq!(changed["priority"], "changed");
        assert_eq!(changed["schedule"]["dispatch_paused"], true);
        assert_eq!(changed["schedule"]["foreground_active"], true);
        assert_eq!(
            search("different_name")?.hits[0].location.path,
            "source1.rs"
        );
        fs::remove_file(first.join("source0.rs"))?;
        let removed = wait_until(&mut app, a, "yielding", |s| s["removed"] == 1)?;
        assert_eq!(removed["files"], 3);
        assert!(search("item0")?.hits.is_empty());
        drop(foreground);
        wait(&mut app, a, "waiting_model")?;
        let b = app.dispatch(
            Command::OpenFolder {
                path: "~/second".into(),
            },
            None,
            0,
        )?["id"]
            .as_i64()
            .unwrap();
        assert_eq!(wait(&mut app, b, "waiting_model")?["files"], 2);
        let search = || Command::CodeSearch {
            query: "item0".into(),
            limit: Some(1),
            lexical: true,
            bilingual: false,
        };
        assert!(app.dispatch(search(), Some(a), 0).is_err());
        assert!(app.dispatch(Command::CodeExamples, Some(a), 0).is_err());
        let examples = app.dispatch(Command::CodeExamples, Some(b), 0)?;
        assert_eq!(examples.as_array().unwrap().len(), 1);
        assert_eq!(examples[0]["name"], "item0");
        let result = app.dispatch(search(), Some(b), 0)?;
        assert_eq!(result["hits"][0]["path"], "source0.rs");
        assert!(result.get("history").is_none());
        assert_eq!(
            app.dispatch(Command::CodeStatus { activate: false }, Some(a), 0)?["phase"],
            "inactive"
        );
        assert!(
            app.dispatch(Command::CodeStatus { activate: true }, Some(-1), 0)
                .is_err()
        );
        app.dispatch(Command::CodeStatus { activate: true }, Some(a), 0)?;
        assert_eq!(wait(&mut app, a, "waiting_model")?["files"], 3);
        assert_eq!(
            app.library
                .db
                .query_row("SELECT count(*) FROM memory", [], |r| r.get::<_, i64>(0))?,
            0
        );
        Ok(())
    }

    #[test]
    fn reopening_a_new_git_project_and_manual_vector_completion_are_detected() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().canonicalize()?;
        let folder = home.join("folder");
        fs::create_dir(&folder)?;
        let db = home.join("db");
        let mut app = Workbench::open(db.clone(), home.clone(), Some(folder.clone()))?;
        let id = app.library.initial.unwrap();
        wait(&mut app, id, "unavailable")?;
        fixture(&folder, 2)?;
        app.dispatch(Command::CodeStatus { activate: true }, Some(id), 0)?;
        assert_eq!(wait(&mut app, id, "waiting_model")?["files"], 3);
        let external = rusqlite::Connection::open(&db)?;
        for table in ["code_chunk", "code_module"] {
            external.execute(
                &format!("UPDATE {table} SET vector=zeroblob(4096),model=?"),
                [embedding::MODEL],
            )?;
        }
        let s = wait(&mut app, id, "ready")?;
        assert_eq!(s["chunk_vectors"], 2);
        assert_eq!(s["module_vectors"], 2);
        assert_eq!(s["readiness"], "summary_index_complete");
        assert_eq!(s["search_ready"], true);
        assert_eq!(s["background"], false);
        assert_eq!(s["schedule"]["queue"]["brief"], 0);
        assert_eq!(s["schedule"]["queue"]["modules"], 0);
        Ok(())
    }

    #[test]
    fn foreground_writes_can_interrupt_a_cold_build_and_the_index_recovers() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().canonicalize()?;
        let db = home.join("db");
        fixture(&home.join("large"), 256)?;
        fixture(&home.join("small"), 1)?;
        let mut app = Workbench::open(db.clone(), home.clone(), None)?;
        let open = |app: &mut Workbench, path: &str| -> Result<i64> {
            Ok(
                app.dispatch(Command::OpenFolder { path: path.into() }, None, 0)?["id"]
                    .as_i64()
                    .unwrap(),
            )
        };
        let a = open(&mut app, "~/large")?;
        let start = Instant::now();
        while app.indexing.status(a)?["scanned"].as_u64().unwrap_or(0) == 0 {
            ensure!(
                start.elapsed() < Duration::from_secs(10),
                "scan did not start"
            );
            thread::sleep(Duration::from_millis(1));
        }
        app.dispatch(Command::Scan, Some(a), 1)?;
        loop {
            let progress = app.dispatch(Command::Progress, Some(a), 1)?;
            if progress["running"] == false {
                assert_eq!(progress["error"], Value::Null);
                assert_eq!(progress["scanned"], 1);
                break;
            }
            ensure!(
                start.elapsed() < Duration::from_secs(10),
                "foreground write timed out"
            );
            thread::sleep(Duration::from_millis(10));
        }
        let b = open(&mut app, "~/small")?;
        assert_eq!(wait(&mut app, b, "waiting_model")?["files"], 2);
        assert_eq!(open(&mut app, "~/large")?, a);
        assert_eq!(wait(&mut app, a, "waiting_model")?["files"], 257);
        assert_eq!(
            memora_context::ContextEngine::for_store(&MemoryStore::open(&db, home.join("large"))?)
                .code_index()
                .refresh()?
                .reused,
            257
        );
        Ok(())
    }
}
