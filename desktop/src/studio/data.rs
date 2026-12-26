//! Workbench actions. They follow the browser scripts in `web/`.
use super::{Dialog, Page, Studio};
use crate::studio::{client, format};
use gpui_kit::{Context, Window};
use serde_json::{Value, json};

pub(crate) struct Groups {
    pub pending: Vec<Value>,
    pub conflict: Vec<Vec<Value>>,
    pub active: Vec<Value>,
    pub archive: Vec<Value>,
}

impl Studio {
    pub(crate) fn groups(&self) -> Groups {
        let mut groups = Groups {
            pending: Vec::new(),
            conflict: Vec::new(),
            active: Vec::new(),
            archive: Vec::new(),
        };
        let notes = self.brief["notes"].as_array().cloned().unwrap_or_default();
        for note in notes {
            let state = note["memory"]["state"].as_str().unwrap_or("");
            let id = note["memory"]["id"].as_i64().unwrap_or(0);
            let peer = note["peer"].as_i64();
            if state == "pending" && peer.is_some() {
                let peer_id = peer.unwrap_or(0);
                let other = self.brief["notes"].as_array().and_then(|notes| {
                    notes
                        .iter()
                        .find(|item| item["memory"]["id"].as_i64() == Some(peer_id))
                        .cloned()
                });
                let other_pending = other
                    .as_ref()
                    .is_some_and(|item| item["memory"]["state"] == "pending");
                if !other_pending || id < peer_id {
                    let mut pair = vec![note];
                    if let Some(other) = other {
                        pair.push(other);
                    }
                    groups.conflict.push(pair);
                }
            } else if state == "pending" {
                groups.pending.push(note);
            } else if state == "active" {
                groups.active.push(note);
            } else {
                groups.archive.push(note);
            }
        }
        groups
    }

    pub(crate) fn read_brief(&mut self, cx: &mut Context<Self>) {
        let host = self.host.clone();
        let project = self.project;
        cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            let result = executor
                .spawn(async move {
                    let brief = client::post(&host, project, &json!({"op": "brief"}))?;
                    let timeline = client::post(&host, project, &json!({"op": "timeline"}))?;
                    let projects = client::post(&host, project, &json!({"op": "projects"}))?;
                    Ok::<_, String>((brief, timeline, projects))
                })
                .await;
            this.update(cx, |this, cx| {
                if this.project != project {
                    return;
                }
                match result {
                    Ok((brief, timeline, projects)) => {
                        this.apply_brief(brief, timeline, projects, cx)
                    }
                    Err(error) => this.fail(error, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn apply_brief(
        &mut self,
        brief: Value,
        timeline: Value,
        projects: Value,
        cx: &mut Context<Self>,
    ) {
        self.projects = projects["projects"].as_array().cloned().unwrap_or_default();
        self.events = timeline["events"].as_array().cloned().unwrap_or_default();
        self.brief = brief;
        let groups = self.groups();
        if self.shelf == "pending" && groups.pending.is_empty() {
            self.shelf = if !groups.conflict.is_empty() {
                "conflict"
            } else if !groups.active.is_empty() {
                "active"
            } else {
                "pending"
            };
        }
        if self.shelf == "conflict" && groups.conflict.is_empty() {
            self.shelf = if !groups.pending.is_empty() {
                "pending"
            } else {
                "active"
            };
        }
        let pending: Vec<i64> = groups
            .pending
            .iter()
            .filter_map(|note| note["memory"]["id"].as_i64())
            .collect();
        self.marked.retain(|id| pending.contains(id));
        self.emit_scope(cx);
        if let Some(id) = self.located.take() {
            let present = self.brief["notes"].as_array().is_some_and(|notes| {
                notes
                    .iter()
                    .any(|note| note["memory"]["id"].as_i64() == Some(id))
            });
            if present {
                self.located = Some(id);
            } else {
                self.inspect(id, cx);
                return;
            }
        }
        cx.notify();
    }

    pub(crate) fn start_job(&mut self, op: &'static str, cx: &mut Context<Self>) {
        self.call(
            json!({"op": op}),
            cx,
            move |this, result, cx| match result {
                Ok(progress) => this.finish_progress(op, false, progress, cx),
                Err(error) => this.fail(error, cx),
            },
        );
    }

    pub(crate) fn watch_code(&mut self, activate: bool, cx: &mut Context<Self>) {
        if activate {
            self.code_seq += 1;
            self.code_status.clear();
        }
        let seq = self.code_seq;
        self.call(
            json!({"op": "code_status", "activate": activate}),
            cx,
            move |this, result, cx| {
                if this.code_seq != seq {
                    return;
                }
                let state = result.unwrap_or_default();
                let label = state["label"].as_str().unwrap_or_default();
                if this.code_status != label {
                    this.code_status = label.to_owned();
                    if matches!(state["phase"].as_str(), Some("embedding" | "ready"))
                        && (state["covered_symbols"].as_u64().unwrap_or(0) > 0
                            || state["module_vectors"].as_u64().unwrap_or(0) > 0)
                        && this.model_status["embedding"]["error"].is_string()
                        && this.dialog.is_none()
                    {
                        this.check_models(None, cx);
                    }
                    cx.notify();
                }
                let delay = match state["phase"].as_str() {
                    Some("inactive" | "unavailable") => return,
                    _ if state["background"] == true => 1000,
                    Some("scanning" | "preparing" | "loading_model") => 400,
                    Some("embedding") => 1000,
                    _ => 3000,
                };
                this.later(delay, cx, move |this, cx| {
                    if this.code_seq == seq {
                        this.watch_code(false, cx);
                    }
                });
            },
        );
    }

    pub(crate) fn poll_progress(&mut self, follow: bool, cx: &mut Context<Self>) {
        self.progress_seq += 1;
        let seq = self.progress_seq;
        let project = self.project;
        self.call(json!({"op": "progress"}), cx, move |this, result, cx| {
            if this.progress_seq != seq || this.project != project {
                return;
            }
            if let Ok(progress) = result {
                this.finish_progress("progress", follow, progress, cx);
            }
        });
    }

    fn finish_progress(&mut self, op: &str, follow: bool, progress: Value, cx: &mut Context<Self>) {
        let running = progress["running"].as_bool().unwrap_or(false);
        let project = self.project;
        let seq = self.progress_seq;
        if !running && progress.get("scanned").is_some() && !follow && op == "progress" {
            let records = self
                .current()
                .and_then(|item| item["records"].as_i64())
                .unwrap_or(0);
            if records == 0
                && self.brief["run"].is_null()
                && progress["error"].is_null()
                && self.last_scan != Some(0)
            {
                self.last_scan = Some(0);
            }
        }
        self.progress = if let Some(error) = progress["error"].as_str() {
            error.to_string()
        } else if running {
            if progress["translating"].as_bool().unwrap_or(false) {
                format!(
                    "英文摘要索引 · {} / {}",
                    progress["done"].as_u64().unwrap_or(0),
                    progress["total"].as_u64().unwrap_or(0)
                )
            } else if progress["embedding"].as_bool().unwrap_or(false) {
                format!(
                    "正在索引 · {} / {}",
                    progress["done"].as_u64().unwrap_or(0),
                    progress["total"].as_u64().unwrap_or(0)
                )
            } else if progress["scanning"].as_bool().unwrap_or(false) {
                "正在导入本机记录…".into()
            } else {
                format::organize_progress(&progress)
            }
        } else {
            String::new()
        };
        self.busy = running;
        if running {
            self.later(750, cx, move |this, cx| {
                if this.progress_seq == seq && this.project == project {
                    this.poll_progress(true, cx);
                }
            });
            cx.notify();
            return;
        }
        if follow || op != "progress" {
            if progress["embedding"].as_bool().unwrap_or(false) && progress["error"].is_null() {
                let text = if progress["translating"].as_bool().unwrap_or(false) {
                    "双语索引已更新"
                } else if progress["total"].as_u64().unwrap_or(0) > 0 {
                    "向量索引已更新"
                } else {
                    "已是最新索引或暂无可索引记忆"
                };
                self.toast(text, cx);
            }
            if progress["unchanged"].as_bool().unwrap_or(false) {
                self.toast("原始资料没有变化，已沿用上次的整理与审核结果", cx);
            }
            if progress["scanning"].as_bool().unwrap_or(false) || progress.get("scanned").is_some()
            {
                self.call(json!({"op": "projects"}), cx, |this, result, cx| {
                    if let Ok(data) = result {
                        this.projects = data["projects"].as_array().cloned().unwrap_or_default();
                        if let Some(records) =
                            this.current().and_then(|item| item["records"].as_i64())
                        {
                            this.last_scan = Some(records);
                        }
                    }
                    this.read_brief(cx);
                });
                return;
            }
            self.read_brief(cx);
        }
        cx.notify();
    }

    pub(crate) fn check_models(&mut self, settings: Option<Value>, cx: &mut Context<Self>) {
        if self.checking {
            return;
        }
        self.checking = true;
        let saving = settings.is_some();
        self.call(
            json!({"op": "model_status", "settings": settings}),
            cx,
            move |this, result, cx| {
                this.checking = false;
                match result {
                    Ok(status) => {
                        this.model_status = status;
                        if saving {
                            this.progress.clear();
                        }
                        this.fill_ports(cx);
                    }
                    Err(error) => this.fail(error, cx),
                }
                cx.notify();
            },
        );
    }

    pub(crate) fn fill_ports(&mut self, cx: &mut Context<Self>) {
        let Some(settings) = self.model_status.get("settings").cloned() else {
            return;
        };
        let chat = settings["chat"]
            .as_u64()
            .unwrap_or(memora::model::DEFAULT_CHAT_PORT as u64)
            .to_string();
        let embedding = settings["embedding"]
            .as_u64()
            .unwrap_or(memora::model::DEFAULT_EMBEDDING_PORT as u64)
            .to_string();
        let rerank = settings["rerank"]
            .as_u64()
            .unwrap_or(memora::model::DEFAULT_RERANK_PORT as u64)
            .to_string();
        let laya = settings["laya"]
            .as_u64()
            .unwrap_or(memora::model::DEFAULT_LAYA_PORT as u64)
            .to_string();
        let model = settings["model"].as_str().unwrap_or("").to_string();
        let chat_input = self.chat_port.clone();
        let embed_input = self.embed_port.clone();
        let rerank_input = self.rerank_port.clone();
        let laya_input = self.laya_port.clone();
        let model_input = self.model_id.clone();
        let id = cx.entity_id();
        cx.with_window(id, |window, app| {
            chat_input.update(app, |state, cx| state.set_value(chat, window, cx));
            embed_input.update(app, |state, cx| state.set_value(embedding, window, cx));
            rerank_input.update(app, |state, cx| state.set_value(rerank, window, cx));
            laya_input.update(app, |state, cx| state.set_value(laya, window, cx));
            model_input.update(app, |state, cx| state.set_value(model, window, cx));
        });
    }

    pub(crate) fn refresh_weights(
        &mut self,
        action: &'static str,
        extra: Value,
        cx: &mut Context<Self>,
    ) {
        self.model_seq += 1;
        let seq = self.model_seq;
        let mut request = extra;
        request["action"] = json!(action);
        if request.get("role").is_none() && action != "status" {
            request["role"] = json!(self.model_role);
        }
        if action == "status" {
            request = json!({"action": "status"});
        }
        self.call(
            json!({"op": "models", "request": request}),
            cx,
            move |this, result, cx| {
                if this.model_seq != seq {
                    return;
                }
                match result {
                    Ok(data) => {
                        this.weights = data;
                        let loading = this.weight().is_some_and(|item| {
                            item["owned"].as_bool().unwrap_or(false)
                                && item["online"].as_str().is_none()
                        });
                        if loading {
                            this.later(2000, cx, move |this, cx| {
                                if this.model_seq == seq {
                                    this.refresh_weights("status", json!({}), cx);
                                }
                            });
                        }
                    }
                    Err(error) => {
                        if let Some(Dialog::Settings { error: slot, .. }) = &mut this.dialog {
                            *slot = error;
                        } else {
                            this.fail(error, cx);
                        }
                    }
                }
                cx.notify();
            },
        );
    }

    pub(crate) fn weight(&self) -> Option<&Value> {
        self.weights["items"].as_array().and_then(|items| {
            items
                .iter()
                .find(|item| item["role"].as_str() == Some(self.model_role))
        })
    }

    pub(crate) fn watch_sync(&mut self, minutes: Option<i64>, cx: &mut Context<Self>) {
        self.sync_seq += 1;
        let seq = self.sync_seq;
        let project = self.project;
        let body = match minutes {
            Some(minutes) => json!({"op": "sync_settings", "minutes": minutes}),
            None => json!({"op": "sync_settings", "minutes": null}),
        };
        self.call(body, cx, move |this, result, cx| {
            if this.sync_seq != seq || this.project != project {
                return;
            }
            let sync = match result {
                Ok(sync) => sync,
                Err(error) => {
                    this.fail(error, cx);
                    return;
                }
            };
            let checked = sync["checked"].as_i64();
            let organized = sync["auto"]["completed"].as_i64();
            let activity = sync["observations"].as_i64().unwrap_or(0) != 0
                || sync["withdrawn"].as_i64().unwrap_or(0) != 0;
            let changed = activity
                && this.seen_check.is_some()
                && checked.is_some()
                && this.seen_check != checked;
            let finished = this.seen_organized.is_some()
                && organized.is_some()
                && this.seen_organized != organized;
            this.seen_check = checked;
            this.seen_organized = organized;
            this.sync = sync;
            if this.sync["minutes"].as_i64().unwrap_or(0) > 0
                || this.sync["running"].as_bool().unwrap_or(false)
            {
                let delay = if this.sync["running"].as_bool().unwrap_or(false)
                    || this.sync["organizing"].as_bool().unwrap_or(false)
                    || checked.is_none()
                {
                    2000
                } else {
                    10000
                };
                this.later(delay, cx, move |this, cx| {
                    if this.sync_seq == seq && this.project == project {
                        this.watch_sync(None, cx);
                    }
                });
            }
            if changed || finished {
                self_reload_after_sync(this, finished, cx);
            } else {
                cx.notify();
            }
        });
    }

    pub(crate) fn queue_inbox(&mut self, cx: &mut Context<Self>) {
        self.inbox_seq += 1;
        let seq = self.inbox_seq;
        self.later(230, cx, move |this, cx| {
            if this.inbox_seq != seq {
                return;
            }
            this.offset = 0;
            this.load_inbox(None, cx);
        });
    }

    pub(crate) fn load_inbox(&mut self, preferred: Option<i64>, cx: &mut Context<Self>) {
        self.load_inbox_page(preferred, false, cx)
    }

    pub(super) fn load_inbox_page(
        &mut self,
        preferred: Option<i64>,
        exact: bool,
        cx: &mut Context<Self>,
    ) {
        self.inbox_seq += 1;
        let seq = self.inbox_seq;
        self.detail_seq += 1;
        let sessions = self.inbox_state == "sessions";
        let mut body = json!({
            "op": if sessions { "sessions" } else { "inbox" },
            "kind": optional_text(&self.kind_filter),
            "agent": optional_text(&self.source_filter),
            "search": self.search.read(cx).value().to_string(),
            "offset": self.offset,
        });
        if !sessions {
            body["state"] = json!(optional_text(&self.inbox_state));
        }
        self.call(body, cx, move |this, result, cx| {
            if this.inbox_seq != seq {
                return;
            }
            let data = match result {
                Ok(data) => data,
                Err(error) => {
                    this.fail(error, cx);
                    return;
                }
            };
            let items = data["items"].as_array().cloned().unwrap_or_default();
            if items.is_empty() && this.offset > 0 {
                this.offset = this.offset.saturating_sub(40);
                this.load_inbox(preferred, cx);
                return;
            }
            this.total = data["total"].as_i64().unwrap_or(0);
            this.metric = data["metric"].as_str().unwrap_or("").to_string();
            this.sources = data["agents"].as_array().cloned().unwrap_or_default();
            this.items = items;
            if exact && !this.items.iter().any(|row| row["id"].as_i64() == preferred) {
                cx.notify();
                return;
            }
            let chosen = this
                .items
                .iter()
                .find_map(|item| {
                    let id = item["id"].as_i64()?;
                    (Some(id) == preferred).then_some(id)
                })
                .or_else(|| this.items.first().and_then(|item| item["id"].as_i64()));
            if let Some(id) = chosen {
                let turn = this
                    .items
                    .iter()
                    .find(|item| item["id"] == id)
                    .and_then(|item| item["occurrence"].as_i64());
                this.open_occurrence(id, turn, false, cx);
            } else {
                this.selected = None;
                this.detail = Value::Null;
                this.reading = false;
                cx.notify();
            }
        });
    }

    pub(crate) fn open_detail(&mut self, id: i64, focus: bool, cx: &mut Context<Self>) {
        self.open_occurrence(id, None, focus, cx);
    }

    pub(crate) fn open_occurrence(
        &mut self,
        id: i64,
        occurrence: Option<i64>,
        focus: bool,
        cx: &mut Context<Self>,
    ) {
        self.detail_seq += 1;
        let seq = self.detail_seq;
        self.selected = Some(id);
        self.call(
            json!({"op": "detail", "id": id, "occurrence": occurrence}),
            cx,
            move |this, result, cx| {
                if this.detail_seq != seq {
                    return;
                }
                match result {
                    Ok(detail) => {
                        this.detail = detail;
                        if focus {
                            this.reading = true;
                            this.page = Page::Inbox;
                            this.emit_page(cx);
                        }
                        cx.notify();
                    }
                    Err(error) => this.fail(error, cx),
                }
            },
        );
    }

    pub(crate) fn move_selection(&mut self, next: bool, cx: &mut Context<Self>) {
        let Some(current) = self.selected else {
            return;
        };
        let turn = self.detail["session"]["matched"]
            .as_u64()
            .and_then(|i| self.detail["session"]["messages"][i as usize]["occurrence"].as_i64());
        let index = self.items.iter().position(|item| {
            item["id"].as_i64() == Some(current) && item["occurrence"].as_i64() == turn
        });
        let Some(index) = index else {
            return;
        };
        let target = if next {
            index + 1
        } else {
            index.wrapping_sub(1)
        };
        if let Some(item) = self.items.get(target)
            && let Some(id) = item["id"].as_i64()
        {
            self.open_occurrence(id, item["occurrence"].as_i64(), false, cx);
        }
    }

    pub(crate) fn queue_lab(&mut self, open: bool, cx: &mut Context<Self>) {
        self.lab_seq += 1;
        let seq = self.lab_seq;
        self.later(135, cx, move |this, cx| {
            if this.lab_seq != seq {
                return;
            }
            if !this.task.read(cx).value().trim().is_empty() {
                this.run_lab(open, cx);
            }
        });
    }

    pub(crate) fn run_lab(&mut self, open: bool, cx: &mut Context<Self>) {
        let task = self.task.read(cx).value().trim().to_string();
        if task.is_empty() {
            self.lab = Value::Null;
            cx.notify();
            return;
        }
        self.lab_seq += 1;
        let seq = self.lab_seq;
        self.lab = Value::Null;
        let body = if self.task_preview {
            if self.task_sources.is_empty() || self.budget(cx) < 1024 {
                self.fail("请至少选择一种输入，任务预算至少为 1024 B".into(), cx);
                return;
            }
            json!({"op":"task_preview","task":task,"sources":self.task_sources,
                "intent":self.task_intent,"budget":self.budget(cx)})
        } else {
            json!({
                "op": "lab",
                "task": task,
                "budget": self.budget(cx),
                "trial": self.trial,
            })
        };
        self.call(body, cx, move |this, result, cx| {
            if this.lab_seq != seq {
                return;
            }
            match result {
                Ok(lab) => {
                    let kept = this.trial.clone();
                    this.trial = lab["results"]
                        .as_array()
                        .map(|rows| {
                            rows.iter()
                                .filter_map(|row| {
                                    let id = row["id"].as_i64()?;
                                    (row["state"] == "pending" && kept.contains(&id)).then_some(id)
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    this.lab = lab;
                    if open {
                        this.lab_reading = true;
                    }
                    cx.notify();
                }
                Err(error) => this.fail(error, cx),
            }
        });
    }

    pub(crate) fn confirm(
        &mut self,
        action: &'static str,
        items: Vec<Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kind = items
            .first()
            .and_then(|item| item["kind"].as_str())
            .unwrap_or("decision")
            .to_string();
        if action == "distill" {
            self.draft
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
        self.dialog = Some(Dialog::Confirm {
            action,
            items,
            kind,
            error: String::new(),
        });
        cx.notify();
    }

    pub(crate) fn submit_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.dialog.clone() else {
            return;
        };
        match dialog {
            Dialog::Confirm {
                action,
                items,
                kind,
                ..
            } => {
                let ids: Vec<i64> = items
                    .iter()
                    .filter_map(|item| item["id"].as_i64())
                    .collect();
                let content = self.draft.read(cx).value().to_string();
                let body = if action == "distill" {
                    json!({"op": "distill", "ids": ids, "kind": kind, "content": content})
                } else {
                    json!({"op": "review", "id": ids.first().copied().unwrap_or(0), "action": action})
                };
                self.call(body, cx, move |this, result, cx| match result {
                    Ok(value) => {
                        this.dialog = None;
                        if action == "distill" {
                            this.multiple = false;
                            this.picked.clear();
                            this.inbox_state = "pending".into();
                            this.offset = 0;
                            this.kind_filter.clear();
                            this.source_filter.clear();
                        }
                        if action == "approve"
                            && let Some(id) = ids.first().copied()
                        {
                            this.toast(format!("#{id} · 已采纳，可在上下文中模拟召回"), cx);
                            this.inspect(id, cx);
                            return;
                        }
                        let next = value["id"].as_i64();
                        this.toast(
                            if action == "distill" {
                                "已生成待审摘要"
                            } else {
                                "已更新审核状态"
                            },
                            cx,
                        );
                        this.load_inbox(next, cx);
                        if action == "distill" {
                            this.reading = true;
                        }
                    }
                    Err(error) => {
                        if let Some(Dialog::Confirm { error: slot, .. }) = &mut this.dialog {
                            *slot = error;
                            cx.notify();
                        }
                    }
                });
            }
            Dialog::Revise { id, .. } => {
                let content = self.draft.read(cx).value().trim().to_string();
                if content.is_empty() {
                    self.draft.update(cx, |state, cx| state.focus(window, cx));
                    return;
                }
                self.call(
                    json!({"op": "revise", "id": id, "content": content}),
                    cx,
                    |this, result, cx| match result {
                        Ok(_) => {
                            this.dialog = None;
                            this.toast("已采纳修改，原始出处已保留", cx);
                            this.read_brief(cx);
                        }
                        Err(error) => {
                            if let Some(Dialog::Revise { error: slot, .. }) = &mut this.dialog {
                                *slot = error;
                                cx.notify();
                            }
                        }
                    },
                );
            }
            Dialog::Suggest {
                picked, replace, ..
            } => {
                let content = self.draft.read(cx).value().trim().to_string();
                if picked.is_empty() || content.is_empty() {
                    if let Some(Dialog::Suggest { error, .. }) = &mut self.dialog {
                        *error = "请填写建议并勾选出处".into();
                        cx.notify();
                    }
                    return;
                }
                self.call(json!({"op": "suggest", "ids": picked, "content": content, "replaces": replace}), cx, move |this, result, cx| match result {
                    Ok(value) => {
                        this.dialog = None;
                        this.toast("已提交审核，尚未生效", cx);
                        if this.brief["run"].is_object() {
                            this.shelf = if replace.is_some() { "conflict" } else { "pending" };
                            this.page = Page::Brief;
                            this.located = value["id"].as_i64();
                            this.read_brief(cx);
                        } else if let Some(id) = value["id"].as_i64() {
                            this.inspect(id, cx);
                        }
                    }
                    Err(error) => {
                        if let Some(Dialog::Suggest { error: slot, .. }) = &mut this.dialog {
                            *slot = error;
                            cx.notify();
                        }
                    }
                });
            }
            Dialog::Settings { .. } => {
                let chat = self.chat_port.read(cx).value().parse::<u16>().unwrap_or(0);
                let embedding = self.embed_port.read(cx).value().parse::<u16>().unwrap_or(0);
                let rerank = self
                    .rerank_port
                    .read(cx)
                    .value()
                    .parse::<u16>()
                    .unwrap_or(0);
                let laya = self.laya_port.read(cx).value().parse::<u16>().unwrap_or(0);
                let model = self.model_id.read(cx).value().trim().to_string();
                self.check_models(
                    Some(json!({"chat": chat, "embedding": embedding, "rerank": rerank, "laya": laya, "model": model})),
                    cx,
                );
            }
            Dialog::Connect { .. } => self.dialog = None,
        }
        cx.notify();
    }

    pub(crate) fn open_settings(&mut self, cx: &mut Context<Self>) {
        if matches!(self.dialog, Some(Dialog::Connect { .. })) {
            self.dialog = None;
        }
        self.update_confirm = false;
        self.dialog = Some(Dialog::Settings {
            error: String::new(),
            endpoints: false,
        });
        self.fill_ports(cx);
        self.refresh_weights("status", json!({}), cx);
        cx.emit(super::StudioEvent::Updates("state"));
        cx.notify();
    }

    pub(crate) fn open_connect(&mut self, cx: &mut Context<Self>) {
        if self.dialog.is_some() {
            return;
        }
        self.dialog = Some(Dialog::Connect {
            client: "codex".into(),
            info: None,
            error: String::new(),
            config_open: false,
        });
        self.watch_sync(None, cx);
        self.load_client("codex", false, cx);
        cx.notify();
    }

    pub(crate) fn load_client(&mut self, client_name: &str, install: bool, cx: &mut Context<Self>) {
        let client_name = client_name.to_string();
        if let Some(Dialog::Connect { client, error, .. }) = &mut self.dialog {
            *client = client_name.clone();
            error.clear();
        }
        self.call(
            json!({"op": "connection", "client": client_name, "install": install}),
            cx,
            |this, result, cx| {
                match result {
                    Ok(info) => {
                        if let Some(Dialog::Connect { info: slot, .. }) = &mut this.dialog {
                            *slot = Some(info);
                        }
                    }
                    Err(error) => {
                        if let Some(Dialog::Connect { error: slot, .. }) = &mut this.dialog {
                            *slot = error;
                        }
                    }
                }
                cx.notify();
            },
        );
    }

    pub(crate) fn edit_note(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(note) = self.brief["notes"].as_array().and_then(|notes| {
            notes
                .iter()
                .find(|note| note["memory"]["id"].as_i64() == Some(id))
                .cloned()
        }) else {
            return;
        };
        let content = note["memory"]["content"].as_str().unwrap_or("").to_string();
        self.draft
            .update(cx, |state, cx| state.set_value(content, window, cx));
        self.dialog = Some(Dialog::Revise {
            id,
            title: note["title"].as_str().unwrap_or("修改建议").to_string(),
            error: String::new(),
        });
        cx.notify();
    }

    pub(crate) fn toggle_quotes(&mut self, id: i64, cx: &mut Context<Self>) {
        if !self.open_quotes.insert(id) {
            self.open_quotes.remove(&id);
            cx.notify();
            return;
        }
        if self.quotes.contains_key(&id) {
            cx.notify();
            return;
        }
        let sources = self.brief["notes"]
            .as_array()
            .and_then(|notes| {
                notes
                    .iter()
                    .find(|note| note["memory"]["id"].as_i64() == Some(id))
            })
            .and_then(|note| note["sources"].as_array())
            .cloned()
            .unwrap_or_default();
        let ids: Vec<i64> = sources.iter().filter_map(|item| item.as_i64()).collect();
        let host = self.host.clone();
        let project = self.project;
        cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            let result = executor
                .spawn(async move {
                    let mut rows = Vec::new();
                    for id in ids {
                        rows.push(client::post(
                            &host,
                            project,
                            &json!({"op": "detail", "id": id}),
                        )?);
                    }
                    Ok::<_, String>(rows)
                })
                .await;
            this.update(cx, |this, cx| {
                if let Ok(rows) = result {
                    this.quotes.insert(id, rows);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn review_one(&mut self, id: i64, action: &'static str, cx: &mut Context<Self>) {
        self.call(
            json!({"op": "review", "id": id, "action": action}),
            cx,
            move |this, result, cx| match result {
                Ok(_) => {
                    let message = match action {
                        "revoke" => "已撤回，后续检索不再使用",
                        "reject" => "已移到归档",
                        "reopen" => "已移回待确认的建议",
                        _ => "已采纳，另一条已归档",
                    };
                    this.toast(message, cx);
                    this.read_brief(cx);
                }
                Err(error) => this.fail(error, cx),
            },
        );
    }

    pub(crate) fn adopt(&mut self, ids: Vec<i64>, cx: &mut Context<Self>) {
        let count = ids.len();
        self.call(
            json!({"op": "adopt", "ids": ids}),
            cx,
            move |this, result, cx| match result {
                Ok(_) => {
                    this.marked.clear();
                    this.toast(
                        if count == 1 {
                            "已采纳，可在上下文中模拟召回".into()
                        } else {
                            format!("已采纳 {count} 条项目记忆")
                        },
                        cx,
                    );
                    this.read_brief(cx);
                }
                Err(error) => this.fail(error, cx),
            },
        );
    }

    pub(crate) fn set_pin(&mut self, id: i64, pinned: bool, cx: &mut Context<Self>) {
        self.call(
            json!({"op": "pin", "id": id, "pinned": pinned}),
            cx,
            |this, result, cx| match result {
                Ok(_) => this.read_brief(cx),
                Err(error) => this.fail(error, cx),
            },
        );
    }

    pub(crate) fn set_feedback(&mut self, id: i64, value: i32, cx: &mut Context<Self>) {
        self.call(
            json!({"op": "feedback", "id": id, "value": value}),
            cx,
            |this, result, cx| match result {
                Ok(_) => this.read_brief(cx),
                Err(error) => this.fail(error, cx),
            },
        );
    }

    pub(crate) fn load_recent(&mut self, cx: &mut Context<Self>) {
        self.recent_note = "正在查找最近使用的项目…".into();
        cx.notify();
        self.call(
            json!({"op": "recent_projects"}),
            cx,
            |this, result, cx| match result {
                Ok(data) => {
                    this.recent = data["folders"].as_array().cloned().unwrap_or_default();
                    this.recent_note = if this.recent.is_empty() {
                        "没有找到可打开的最近项目。可以直接选择项目文件夹。".into()
                    } else {
                        String::new()
                    };
                    cx.notify();
                }
                Err(error) => {
                    this.recent_note = error;
                    cx.notify();
                }
            },
        );
    }

    pub(crate) fn propose(&mut self, value: Value, window: &mut Window, cx: &mut Context<Self>) {
        let citations = value["citations"].as_array().cloned().unwrap_or_default();
        let answer = value["answer"].as_str().unwrap_or("").to_string();
        let ids: Vec<i64> = citations.iter().filter_map(|item| item.as_i64()).collect();
        if ids.is_empty() {
            self.toast("没有可用的原始出处，请重新引用记忆", cx);
            return;
        }
        let host = self.host.clone();
        let project = self.project;
        self.draft
            .update(cx, |state, cx| state.set_value(answer, window, cx));
        cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            let result = executor
                .spawn(async move {
                    let mut details = Vec::new();
                    for id in &ids {
                        details.push(client::post(
                            &host,
                            project,
                            &json!({"op": "detail", "id": id}),
                        )?);
                    }
                    Ok::<_, String>(details)
                })
                .await;
            this.update(cx, |this, cx| {
                let details = match result {
                    Ok(details) => details,
                    Err(error) => {
                        this.fail(error, cx);
                        return;
                    }
                };
                let mut targets = Vec::new();
                let mut source_ids = Vec::new();
                for detail in details {
                    let state = detail["memory"]["state"].as_str().unwrap_or("");
                    if state != "active" && state != "pending" && state != "source" {
                        continue;
                    }
                    let observations = detail["observations"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                    if !observations.is_empty() {
                        for id in observations.iter().filter_map(|item| item.as_i64()) {
                            if !source_ids.contains(&id) {
                                source_ids.push(id);
                            }
                        }
                        if state == "active" {
                            targets.push(detail["memory"].clone());
                        }
                    } else if detail["evidence"].as_array().is_some_and(|rows| {
                        rows.iter().any(|row| {
                            row["live"].as_bool().unwrap_or(false) && row["path"] != "proposal"
                        })
                    }) && let Some(id) = detail["memory"]["id"].as_i64()
                        && !source_ids.contains(&id)
                    {
                        source_ids.push(id);
                    }
                }
                if source_ids.is_empty() {
                    this.toast("没有可用的原始出处，请重新引用记忆", cx);
                    return;
                }
                // The dialog lists the original records. Their text arrives with the next details.
                this.dialog = Some(Dialog::Suggest {
                    sources: Vec::new(),
                    picked: Vec::new(),
                    targets,
                    replace: None,
                    error: String::new(),
                });
                let host = this.host.clone();
                let project = this.project;
                cx.spawn(async move |this, cx| {
                    let executor = cx.background_executor().clone();
                    let loaded = executor
                        .spawn(async move {
                            let mut rows = Vec::new();
                            for id in source_ids {
                                rows.push(client::post(
                                    &host,
                                    project,
                                    &json!({"op": "detail", "id": id}),
                                )?);
                            }
                            Ok::<_, String>(rows)
                        })
                        .await;
                    this.update(cx, |this, cx| {
                        if let Ok(rows) = loaded
                            && let Some(Dialog::Suggest { sources, .. }) = &mut this.dialog
                        {
                            *sources = rows.into_iter().map(|row| row["memory"].clone()).collect();
                        }
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn choose_runtime(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择 llama-server".into()),
        });
        let models = self.models.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = task.await
                && let Some(path) = paths.into_iter().next()
            {
                let saved = models.lock().unwrap().select_server(&path);
                this.update(cx, |this, cx| {
                    if saved.is_ok() {
                        this.refresh_weights("status", json!({}), cx);
                    } else {
                        this.toast("请选择 llama-server 可执行文件", cx);
                    }
                })
                .ok();
            }
        })
        .detach();
        let _ = window;
    }

    pub(crate) fn choose_weight(&mut self, cx: &mut Context<Self>) {
        let task = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择 GGUF 模型".into()),
        });
        let role = self.model_role;
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = task.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| {
                    this.refresh_weights(
                        "save",
                        json!({"role": role, "path": path.display().to_string()}),
                        cx,
                    );
                })
                .ok();
            }
        })
        .detach();
    }

    pub(crate) fn set_auto(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.call(
            json!({"op": "auto_settings", "enabled": enabled}),
            cx,
            |this, result, cx| {
                if let Err(error) = result {
                    if let Some(Dialog::Connect { error: slot, .. }) = &mut this.dialog {
                        *slot = error;
                        cx.notify();
                        return;
                    }
                    this.fail(error, cx);
                    return;
                }
                this.watch_sync(None, cx);
            },
        );
    }
}

fn optional_text(value: &str) -> Value {
    if value.is_empty() {
        Value::Null
    } else {
        json!(value)
    }
}

fn self_reload_after_sync(studio: &mut Studio, organized: bool, cx: &mut Context<Studio>) {
    studio.call(json!({"op": "projects"}), cx, move |this, result, cx| {
        if let Ok(data) = result {
            this.projects = data["projects"].as_array().cloned().unwrap_or_default();
        }
        if this.page == Page::Brief && this.marked.is_empty() && this.open_quotes.is_empty() {
            this.read_brief(cx);
        }
        if this.dialog.is_none() {
            this.toast(
                if organized {
                    "后台整理完成，请查看项目记忆"
                } else {
                    "项目记录已变化，打开资料库查看"
                },
                cx,
            );
        }
        cx.notify();
    });
}
