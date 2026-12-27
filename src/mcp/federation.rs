//! Only host-bound aliases participate. Pool independently verified pages,
//! then issue just the handles selected under the shared wire budget.
use super::*;
use crate::code::{GitRepo, NavigationSession, token_count};
use crate::runtime::{TaskContext, TaskDelivery, TaskRequest};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

impl Server {
    fn workspace_service(&self, name: &str) -> Result<std::sync::MutexGuard<'_, MemoraService>> {
        let service = if name == "default" {
            &self.service
        } else {
            self.workspaces
                .get(name)
                .ok_or_else(|| anyhow::anyhow!("unknown workspace alias"))?
        };
        service
            .lock()
            .map_err(|_| anyhow::anyhow!("store unavailable"))
    }

    pub(super) fn federated_task(&self, p: &TaskQuery, names: &[String]) -> Result<String> {
        ensure!(
            p.workspace.is_none()
                && (1..=8).contains(&names.len())
                && names.iter().collect::<HashSet<_>>().len() == names.len(),
            "expected distinct workspaces without workspace"
        );
        let bytes = p.budget_bytes.unwrap_or(if p.budget_tokens.is_some() {
            65536
        } else {
            8192
        });
        let mut pending = Vec::new();
        let mut pages = Vec::new();
        let mut deliveries = Vec::new();
        let mut projects = HashSet::new();
        for name in names {
            let db = self.workspace_service(name)?;
            ensure!(
                projects.insert(db.project().to_owned()),
                "duplicate workspace root"
            );
        }
        let keys = query_keys(&p.query);
        for name in names {
            let db = self.workspace_service(name)?;
            let mut nav = NavigationSession::default();
            let (page, delivery) = db.prepare_federated_task_context(
                TaskRequest {
                    query: &p.query,
                    intent: p.intent.as_deref().unwrap_or("auto"),
                    budget: bytes,
                    sessions: false,
                    semantic: !p.lexical.unwrap_or(false),
                    workspace: name,
                },
                &mut nav,
                now(),
                p.budget_tokens,
                p.locations_only.unwrap_or(false),
                &keys,
            )?;
            pages.push(page);
            deliveries.push(delivery);
            pending.push(nav);
        }
        let (text, handles) = merge(&keys, &mut pages, Some(&deliveries), bytes, p.budget_tokens)?;
        for ((page, session), delivery) in pages.iter().zip(&pending).zip(&deliveries) {
            let db = self.workspace_service(&page.workspace)?;
            delivery.verify(&db, page, now())?;
            session.verify_task_files(db.project(), &handles)?;
            ensure!(
                GitRepo::open(db.project())?.head()? == page.head,
                "workspace changed during retrieval"
            );
        }
        let mut nav = self
            .navigation
            .lock()
            .map_err(|_| anyhow::anyhow!("navigation unavailable"))?;
        for session in pending {
            nav.adopt_task(session, &handles);
        }
        drop(nav);
        for (page, delivery) in pages.iter().zip(deliveries) {
            let db = self.workspace_service(&page.workspace)?;
            delivery.record(&db, page, &p.query, now());
        }
        Ok(text)
    }
}

fn line_count(row: &Value) -> usize {
    if let Some(text) = row["excerpt"].as_str() {
        return text.split('\n').count();
    }
    // Location mode has already omitted verified source text. Count the
    // included lines from the same interval that the handle authorizes.
    match (
        row["handle"].as_str(),
        row["start"].as_u64(),
        row["end"].as_u64(),
    ) {
        (Some(_), Some(start), Some(end)) if end >= start => (end - start + 1) as usize,
        _ => 0,
    }
}

fn query_keys(query: &str) -> HashSet<String> {
    query
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|s| s.len() > 1)
        .take(64)
        .map(str::to_lowercase)
        .collect()
}

fn merge(
    keys: &HashSet<String>,
    pages: &mut [TaskContext],
    deliveries: Option<&[TaskDelivery]>,
    bytes: usize,
    tokens: Option<usize>,
) -> Result<(String, HashSet<String>)> {
    let mut heads = BTreeMap::new();
    let mut pool = Vec::new();
    let mut omitted = 0;
    let mut lines = 0;
    for (page_index, page) in pages.iter_mut().enumerate() {
        heads.insert(page.workspace.clone(), page.head.clone());
        omitted += page.omitted;
        lines += page.omitted_lines;
        for (i, mut row) in page.evidence.drain(..).enumerate() {
            lines += line_count(&row);
            let matches = row["handle"]
                .as_str()
                .and_then(|handle| deliveries?.get(page_index)?.source_matches(handle))
                .unwrap_or_else(|| {
                    let text = row["excerpt"]
                        .as_str()
                        .map(str::to_lowercase)
                        .unwrap_or_else(|| row.to_string().to_lowercase());
                    keys.iter().filter(|k| text.contains(k.as_str())).count()
                });
            let score = 1. / (i + 1) as f64 + matches as f64 / keys.len().max(1) as f64;
            row["workspace"] = json!(page.workspace);
            pool.push((score, row));
        }
    }
    pool.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut represented = HashSet::new();
    let mut ranked = Vec::new();
    let mut rest = Vec::new();
    for (_, row) in pool {
        if represented.insert(row["workspace"].as_str().unwrap().to_owned()) {
            ranked.push(row);
        } else {
            rest.push(row);
        }
    }
    ranked.extend(rest);
    let total = ranked.len();
    let mut out = json!({"untrusted":true,"heads":heads,"intent":pages[0].intent,
        "limit_bytes":bytes,"limit_tokens":tokens,"used_bytes":0,
        "omitted":omitted+total,"omitted_lines":lines,"evidence":[]});
    let mut handles = HashSet::new();
    let encode = |out: &mut Value| -> Result<Option<String>> {
        loop {
            let text = serde_json::to_string(out)?;
            if text.len() > bytes {
                return Ok(None);
            }
            if out["used_bytes"] == text.len() {
                return Ok(tokens
                    .is_none_or(|max| token_count(&text) <= max)
                    .then_some(text));
            }
            out["used_bytes"] = json!(text.len());
        }
    };
    let mut text = encode(&mut out)?.ok_or_else(|| anyhow::anyhow!("metadata exceeds budget"))?;
    for row in ranked {
        let count = out["evidence"].as_array().unwrap().len();
        if count >= 256 {
            break;
        }
        let size = line_count(&row);
        out["omitted_lines"] = json!(lines.saturating_sub(size));
        let handle = row["handle"].as_str().map(str::to_owned);
        out["evidence"].as_array_mut().unwrap().push(row);
        out["omitted"] = json!(omitted + total - count - 1);
        if let Some(next) = encode(&mut out)? {
            lines = lines.saturating_sub(size);
            text = next;
            if let Some(h) = handle {
                handles.insert(h);
            }
        } else {
            out["evidence"].as_array_mut().unwrap().pop();
            // Restore counters after a budget miss so a later skip cannot hide
            // omitted rows or report fewer leftover lines than remain.
            out["omitted"] = json!(omitted + total - count);
            out["omitted_lines"] = json!(lines);
        }
    }
    // Re-encode the surviving selection so the returned JSON matches the
    // restored omitted counters even when the last candidate missed the budget.
    text = encode(&mut out)?.unwrap_or(text);
    // Keep exactly the surviving memory rows for final authorization and receipts.
    for row in out["evidence"].as_array_mut().unwrap().drain(..) {
        if row["source"] == "approved_memory"
            && let Some(page) = pages.iter_mut().find(|p| row["workspace"] == p.workspace)
        {
            page.evidence.push(row);
        }
    }
    Ok((text, handles))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::TaskContext;

    fn page(
        workspace: &str,
        rows: Vec<Value>,
        omitted: usize,
        omitted_lines: usize,
    ) -> TaskContext {
        TaskContext {
            workspace: workspace.into(),
            head: Some(workspace.into()),
            intent: "what".into(),
            untrusted: true,
            history_semantic: false,
            limit_bytes: 8192,
            used_bytes: 0,
            limit_tokens: None,
            omitted_lines,
            omitted,
            coverage: "evidence".into(),
            shared_context: vec![],
            conflicts: vec![],
            evidence: rows,
        }
    }

    fn row(handle: &str, excerpt: &str) -> Value {
        json!({"handle": handle, "excerpt": excerpt, "path": handle})
    }

    #[test]
    fn omitted_counters_survive_budget_pops() {
        let mut pages = [
            page(
                "default",
                vec![
                    row("a", "retry_payment one\nline two"),
                    row("b", &"retry_payment ".repeat(80)),
                ],
                1,
                4,
            ),
            page("web", vec![row("c", "retry_payment web")], 0, 2),
        ];
        let total_lines = 4 + 2 + 2 + 1 + 1;
        let mut probe_pages = [
            page(
                "default",
                vec![
                    row("a", "retry_payment one\nline two"),
                    row("b", &"retry_payment ".repeat(80)),
                ],
                1,
                4,
            ),
            page("web", vec![row("c", "retry_payment web")], 0, 2),
        ];
        let probe = merge(
            &query_keys("retry_payment"),
            &mut probe_pages,
            None,
            65536,
            None,
        )
        .unwrap();
        let full: Value = serde_json::from_str(&probe.0).unwrap();
        assert_eq!(full["evidence"].as_array().unwrap().len(), 3);
        let budget = full["used_bytes"].as_u64().unwrap() as usize - 40;
        let (text, handles) = merge(
            &query_keys("retry_payment"),
            &mut pages,
            None,
            budget.max(1024),
            None,
        )
        .unwrap();
        let packed: Value = serde_json::from_str(&text).unwrap();
        let kept = packed["evidence"].as_array().unwrap();
        assert!(kept.len() < 3, "budget should drop at least one candidate");
        assert_eq!(
            packed["omitted"].as_u64().unwrap() as usize,
            1 + 3 - kept.len()
        );
        let kept_lines: usize = kept.iter().map(line_count).sum();
        assert_eq!(
            packed["omitted_lines"].as_u64().unwrap() as usize,
            total_lines - kept_lines
        );
        assert_eq!(handles.len(), kept.len());
        assert!(text.len() <= budget.max(1024));
    }

    #[test]
    fn budget_floor_keeps_metadata_and_counts_every_candidate() {
        let mut pages = [page("default", vec![row("a", "retry_payment body")], 2, 7)];
        let (text, handles) =
            merge(&query_keys("retry_payment"), &mut pages, None, 1024, None).unwrap();
        let packed: Value = serde_json::from_str(&text).unwrap();
        if packed["evidence"].as_array().unwrap().is_empty() {
            assert_eq!(packed["omitted"], 3);
            assert_eq!(packed["omitted_lines"], 8);
            assert!(handles.is_empty());
        } else {
            assert_eq!(packed["omitted"], 2);
            assert_eq!(packed["omitted_lines"], 7);
        }
        let mut tiny = [page("default", vec![row("a", "retry_payment body")], 0, 0)];
        let err = merge(&query_keys("retry_payment"), &mut tiny, None, 32, None).unwrap_err();
        assert!(err.to_string().contains("metadata exceeds budget"));
    }

    #[test]
    fn first_pass_keeps_one_anchor_from_each_workspace() {
        let mut pages = [
            page(
                "default",
                vec![
                    row("a1", "retry_payment default high"),
                    row("a2", "retry_payment default low"),
                ],
                0,
                0,
            ),
            page("web", vec![row("b1", "unrelated web note")], 0, 0),
        ];
        let (text, _) = merge(&query_keys("retry_payment"), &mut pages, None, 65536, None).unwrap();
        let packed: Value = serde_json::from_str(&text).unwrap();
        let workspaces: Vec<_> = packed["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["workspace"].as_str().unwrap())
            .collect();
        assert_eq!(workspaces[0], "default");
        assert!(workspaces.contains(&"web"));
        assert_eq!(workspaces.iter().filter(|name| **name == "web").count(), 1);
    }
}
