//! Private line protocol for the Node SDK. A process owns exactly one worktree,
//! one code index and one bounded set of verified read handles.
//! Responses echo the request `id`. Protocol 1 requires a matching SDK and
//! native package; older engines that omit `id` are incompatible.
#[path = "context/index.rs"]
mod index;

use anyhow::{Context, Result, ensure};
use index::{Progress, Store};
use memora_code::{CodeIndex, GitRepo, NavigationSession, token_count};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use std::sync::{
    Mutex,
    atomic::{AtomicU64, Ordering},
    mpsc,
};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Status,
    Prepare,
    Cancel {
        target: u64,
    },
    Query {
        query: String,
        #[serde(default)]
        stage: bool,
        #[serde(default)]
        additions: Vec<(String, String)>,
    },
    Finish {
        handles: std::collections::HashSet<String>,
        deliver: bool,
    },
    Read {
        handle: String,
        offset: usize,
        bytes: usize,
    },
    Count {
        text: String,
    },
}

fn dispatch(
    id: u64,
    request: Request,
    control: &Control,
    root: &str,
    db: &memora_storage::Connection,
    nav: &mut NavigationSession,
    staged: &mut NavigationSession,
) -> Result<Value> {
    let index = CodeIndex::new(db, root);
    let publish = |head: Option<String>, report: memora_code::Report| -> Result<String> {
        let unchanged = control
            .progress
            .lock()
            .unwrap()
            .unchanged(head.as_deref(), &report);
        let generation = match unchanged {
            Some(v) => v,
            None => index::generation(db, root, head.as_deref())?,
        };
        control
            .progress
            .lock()
            .unwrap()
            .publish(head, generation.clone(), &report);
        Ok(generation)
    };
    let progress = |done, total| {
        let mut progress = control.progress.lock().unwrap();
        progress.scanned = done;
        progress.total = total;
        Ok(())
    };
    match request {
        Request::Status | Request::Cancel { .. } => unreachable!(),
        Request::Prepare => {
            let (head, report) = nav.prepare_index(index, |done, total| {
                ensure!(!control.cancelled(id), "index preparation cancelled");
                progress(done, total)
            })?;
            ensure!(!control.cancelled(id), "index preparation cancelled");
            publish(head.clone(), report)?;
            Ok(control.progress.lock().unwrap().status(head.as_deref()))
        }
        Request::Count { text } => Ok(json!(token_count(&text))),
        Request::Read {
            handle,
            offset,
            bytes,
        } => {
            ensure!(offset.checked_add(bytes).is_some(), "invalid offset");
            Ok(serde_json::to_value(
                nav.read(&index, &handle, offset, bytes)?,
            )?)
        }
        Request::Finish { handles, deliver } => {
            let page = std::mem::take(staged);
            page.verify_selected(root, &handles)?;
            if deliver {
                nav.adopt_task(page, &handles);
            }
            Ok(Value::Null)
        }
        Request::Query {
            query,
            additions,
            stage,
        } => {
            let nav = if stage {
                *staged = NavigationSession::default();
                staged
            } else {
                nav
            };
            let q = query.trim();
            let plan = nav.prepare_local_task(CodeIndex::new(db, root), q, progress)?;
            // Bound candidate transfer independently from the final joint budget.
            let mut end = plan.lines().min(1024);
            let page = loop {
                let page = plan.page(0..end)?;
                if page.entries.iter().map(|e| e.ranges.len()).sum::<usize>() <= 224
                    && serde_json::to_vec(&page)?.len() <= 262144
                {
                    break page;
                }
                end /= 2;
            };
            let mut hits = Vec::new();
            if !additions.is_empty() {
                for entry in nav.match_additions(&index, plan.head(), &additions)? {
                    hits.push(json!({"path":entry.path, "kind":entry.category(),"addition":true,
                      "span":{"handle":entry.handle,"start":entry.start,"end":entry.end,"text":entry.excerpt}}));
                }
            }
            for entry in page.entries {
                let kind = entry.category();
                for span in entry.ranges {
                    hits.push(json!({"path":entry.path,"kind":kind,"span":span}));
                }
            }
            let mut result = json!({"head":plan.head(),"hits":hits,"limited":end < plan.lines()});
            let head = plan.head().map(str::to_owned);
            let report = plan
                .issue_with_report(nav, 0..end)?
                .context("missing index refresh")?;
            result["generation"] = Value::String(publish(head, report)?);
            Ok(result)
        }
    }
}

#[derive(Default)]
struct Control {
    progress: Mutex<Progress>,
    // The SDK coalesces overlapping preparations and assigns increasing IDs.
    cancelled_through: AtomicU64,
}

impl Control {
    fn cancelled(&self, id: u64) -> bool {
        id != 0 && self.cancelled_through.load(Ordering::Acquire) >= id
    }

    fn status(&self, root: &str) -> Result<Value> {
        let head = GitRepo::open(root)?.head()?;
        let search = self.progress.lock().unwrap().status(head.as_deref());
        Ok(json!({"protocol":1, "head":head, "search":search}))
    }
}

fn respond(id: u64, result: Result<Value>) -> Result<()> {
    let response = match result {
        Ok(value) => json!({"id": id, "value":value}),
        Err(e) => json!({"id": id, "error":e.to_string()}),
    };
    writeln!(io::stdout().lock(), "{response}")?;
    Ok(())
}

fn main() -> Result<()> {
    let path = std::env::current_dir()?.canonicalize()?;
    let root = path.to_str().context("expected UTF-8 worktree path")?;
    let store = match Store::open(root) {
        Ok(store) => store,
        Err(error) => {
            // Correlate startup errors with the initial status handshake.
            if let Some(line) = io::stdin().lock().lines().next() {
                let request: Value = serde_json::from_str(&line?)?;
                respond(request["id"].as_u64().unwrap_or_default(), Err(error))?;
            }
            return Ok(());
        }
    };
    let control = Control::default();
    let (tx, rx) = mpsc::sync_channel::<(u64, Request)>(64);
    let control = &control;
    // Only the worker accesses SQLite and the navigation session. Status and
    // cancellation must be served while that worker is parsing or committing.
    std::thread::scope(|scope| -> Result<()> {
        let worker = scope.spawn(move || -> Result<()> {
            let mut nav = NavigationSession::default();
            let mut staged = NavigationSession::default();
            for (id, request) in rx {
                if let Request::Query { query, .. } = &request {
                    let q = query.trim();
                    if q.is_empty() || q.len() > 4096 || memora_storage::sensitive(q) {
                        respond(id, Err(anyhow::anyhow!("invalid or sensitive query")))?;
                        continue;
                    }
                }
                let refresh = matches!(request, Request::Prepare | Request::Query { .. });
                if refresh {
                    control.progress.lock().unwrap().begin();
                }
                let cancellable = matches!(request, Request::Prepare);
                let result = dispatch(id, request, control, root, &store.db, &mut nav, &mut staged);
                if refresh && result.is_err() {
                    let mut progress = control.progress.lock().unwrap();
                    progress.refreshing = false;
                    progress.failure = Some(if cancellable && control.cancelled(id) {
                        "cancelled"
                    } else {
                        "refresh_failed"
                    });
                }
                respond(id, result)?;
            }
            Ok(())
        });
        for line in io::stdin().lock().lines() {
            let line = line?;
            let mut id = 0;
            let request = serde_json::from_str::<Value>(&line).and_then(|mut value| {
                if let Some(obj) = value.as_object_mut() {
                    id = obj.remove("id").and_then(|id| id.as_u64()).unwrap_or(0);
                }
                serde_json::from_value::<Request>(value)
            });
            match request {
                Ok(Request::Status) => respond(id, control.status(root))?,
                Ok(Request::Cancel { target }) => {
                    control
                        .cancelled_through
                        .fetch_max(target, Ordering::AcqRel);
                    respond(id, Ok(Value::Null))?;
                }
                Ok(request) => {
                    if tx.try_send((id, request)).is_err() {
                        respond(id, Err(anyhow::anyhow!("index worker unavailable")))?;
                    }
                }
                Err(e) => respond(id, Err(e.into()))?,
            }
        }
        drop(tx);
        worker
            .join()
            .map_err(|_| anyhow::anyhow!("index worker stopped"))?
    })
}
