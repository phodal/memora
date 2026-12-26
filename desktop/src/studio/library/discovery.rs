mod patterns;
mod picker;
mod review;
use super::*;
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Default)]
pub(in crate::studio) struct Discovery {
    pub(in crate::studio) open: bool,
    review: Option<review::Review>,
    recent: Vec<Value>,
    serial: u64,
    catalog: Value,
    patterns: Option<Value>,
    context: Option<(i64, Value)>,
    saved: bool,
    selected: BTreeSet<String>,
    expanded: BTreeSet<String>,
    confirm: Option<String>,
    semantic: bool,
    channel: Option<&'static str>,
    target: Option<String>,
    busy: bool,
    note: String,
}
impl Discovery {
    pub(in crate::studio) fn cancel_confirm(&mut self) {
        if self.patterns.is_none() {
            self.confirm = None;
        }
    }
    pub(in crate::studio) fn blocked(&self) -> bool {
        self.open && self.busy
    }
    pub(in crate::studio) fn reviewing(&self) -> bool {
        self.review.is_some()
    }
    fn folders(&self) -> &[Value] {
        self.catalog["folders"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
    fn short(&self, path: &str) -> String {
        path.strip_prefix(self.catalog["home"].as_str().unwrap_or(""))
            .filter(|s| s.starts_with('/') || s.starts_with('\\'))
            .map(|s| format!("~{s}"))
            .unwrap_or_else(|| path.into())
    }
    pub(in crate::studio) fn close(&mut self) {
        *self = Self {
            serial: self.serial + 1,
            recent: std::mem::take(&mut self.recent),
            ..Default::default()
        };
    }
}

impl Studio {
    pub(super) fn discover_sessions(&mut self, cx: &mut Context<Self>) {
        if self.discovery.busy {
            return;
        }
        if !self.discovery.open {
            self.discovery.close();
        }
        self.discovery.serial += 1;
        self.discovery.confirm = None;
        self.discovery.review = None;
        self.discovery.open = true;
        self.discovery.busy = true;
        self.discovery.note = "正在查找本机会话…".into();
        cx.notify();
        let serial = self.discovery.serial;
        self.call(
            json!({"op":"session_catalog"}),
            cx,
            move |this, result, cx| {
                if serial != this.discovery.serial {
                    return;
                }
                this.discovery.busy = false;
                match result {
                    Ok(data) => {
                        let batch = data["batch"].clone();
                        let d = &mut this.discovery;
                        let mut issues = vec![];
                        let before = d.selected.len();
                        let folders = data["folders"]
                            .as_array()
                            .map(Vec::as_slice)
                            .unwrap_or_default();
                        d.selected
                            .retain(|path| folders.iter().any(|f| f["path"] == *path));
                        let lost = before - d.selected.len();
                        if lost > 0 {
                            issues.push(format!("{lost} 个目录已不可用，已取消选择"));
                        }
                        if !batch["results"]
                            .as_array()
                            .is_some_and(|rows| rows.iter().all(|r| d.recent.contains(r)))
                        {
                            d.recent = batch["results"].as_array().cloned().unwrap_or_default();
                        }
                        if data["skipped"] != 0 {
                            issues.push(format!("{} 个来源无可用目录", data["skipped"]));
                        }
                        if data["errors"] != 0 {
                            issues.push(format!("{} 个读取错误", data["errors"]));
                        }
                        this.discovery.note = issues.join(" · ");
                        this.discovery.catalog = data;
                        if batch["running"] == true {
                            this.track_sessions(Ok(batch), cx)
                        }
                    }
                    Err(e) => this.discovery.note = e,
                }
                cx.notify();
            },
        );
    }

    fn start_sessions(&mut self, cx: &mut Context<Self>) {
        if self.discovery.busy || self.discovery.selected.is_empty() {
            return;
        }
        let snapshot = self
            .discovery
            .folders()
            .iter()
            .filter_map(|f| {
                let path = f["path"].as_str()?;
                self.discovery
                    .selected
                    .contains(path)
                    .then(|| (path.to_owned(), f["snapshot"].clone()))
            })
            .collect::<serde_json::Map<_, _>>();
        if self.discovery.review.is_some()
            && self.discovery.recent.iter().filter(|r| failed(r)).any(|r| {
                snapshot.get(r["path"].as_str().unwrap_or_default()) != Some(&r["snapshot"])
            })
        {
            self.discovery.note = "会话范围已变化，请点击「继续导入」重新确认目录。".into();
            cx.notify();
            return;
        }
        self.discovery.busy = true;
        self.discovery.confirm = None;
        self.discovery.note = "正在核对所选目录…".into();
        let serial = self.discovery.serial;
        self.call(
            json!({"op":"import_sessions","paths":self.discovery.selected,"snapshot":snapshot}),
            cx,
            move |this, result, cx| {
                if serial == this.discovery.serial {
                    this.track_sessions(result, cx)
                }
            },
        );
        cx.notify();
    }
    fn track_sessions(&mut self, result: Result<Value, String>, cx: &mut Context<Self>) {
        let d = &mut self.discovery;
        d.busy = false;
        match result {
            Err(e) => d.note = e,
            Ok(v) => {
                let rows = v["results"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                if v["running"] == true {
                    d.busy = true;
                    d.note = format!(
                        "正在导入 {} · 已完成 {}/{} 个目录 · 当前来源 {}/{} · 累计新增 {} 条消息",
                        format::preview(&d.short(v["current"].as_str().unwrap_or_default()), 32),
                        rows.len(),
                        v["total"],
                        v["processed"],
                        v["files"],
                        v["messages"]
                    );
                    let serial = d.serial;
                    self.later(
                        if v["processed"] == 0 { 100 } else { 250 },
                        cx,
                        move |this, cx| {
                            if serial != this.discovery.serial {
                                return;
                            }
                            this.call(
                                json!({"op":"session_progress"}),
                                cx,
                                move |this, result, cx| {
                                    if serial == this.discovery.serial {
                                        this.track_sessions(result, cx)
                                    }
                                },
                            );
                        },
                    );
                } else {
                    d.note.clear();
                    if d.review.is_none() {
                        d.recent.clear();
                    }
                    for row in rows {
                        if let Some(existing) =
                            d.recent.iter_mut().find(|r| r["path"] == row["path"])
                        {
                            *existing = row.clone();
                        } else {
                            d.recent.push(row.clone());
                        }
                    }
                    d.selected.clear();
                    self.show_results(cx);
                    self.load_projects(false, cx);
                }
            }
        }
        cx.notify();
    }

    fn detach_directory(&mut self, path: String, cx: &mut Context<Self>) {
        let d = &mut self.discovery;
        if d.busy {
            return;
        }
        if d.confirm.as_ref() != Some(&path) {
            d.confirm = Some(path);
            d.note.clear();
            cx.notify();
            return;
        }
        d.busy = true;
        let serial = d.serial;
        self.call(
            json!({"op":"detach_sessions","path":path}),
            cx,
            move |this, result, cx| {
                if serial != this.discovery.serial {
                    return;
                }
                this.discovery.busy = false;
                this.discovery.confirm = None;
                match result {
                    Ok(out) => {
                        this.discovery.selected.remove(&path);
                        this.toast(format!("已撤回 {} 个会话来源", out["withdrawn"]), cx);
                        this.load_projects(false, cx);
                        this.discover_sessions(cx);
                    }
                    Err(e) => this.discovery.note = e,
                }
                cx.notify();
            },
        );
    }
}
fn failed(row: &Value) -> bool {
    row["error"].is_string() || row["errors"].as_u64().unwrap_or(0) > 0
}
fn status(text: String, p: Palette) -> gpui_kit::Stateful<gpui_kit::Div> {
    theme::muted(text.clone(), p)
        .id("session-status")
        .role(gpui_kit::Role::Status)
        .aria_label(text)
}
