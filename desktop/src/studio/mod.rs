//! Native workbench. Layout, copy and color follow the browser UI in `web/`.
mod client;
mod data;
mod dialog;
mod format;
mod graph;
mod inbox;
mod library;
mod memory;
mod theme;

use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::component::slider::{SliderEvent, SliderState, SliderValue};
use gpui_kit::{
    App, AppContext, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, Image,
    ImageFormat, InteractiveElement, IntoElement, ParentElement, Render, Styled, Window, div, px,
    rgba,
};
use memora_runtime::WorkbenchHandle;
use memora_runtime::models::Models;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use theme::Palette;
pub use theme::{Palette as Glass, Radius, glass_fill, lights, stroke_icon, toolbar_button};

pub enum StudioEvent {
    Scope { id: i64, label: String },
    Page(usize),
    Theme(bool),
    Ask(i64),
    ToggleDock,
    Updates(&'static str),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Library,
    Brief,
    Inbox,
    Graph,
}

#[derive(Clone)]
pub(crate) enum Dialog {
    Confirm {
        action: &'static str,
        items: Vec<Value>,
        kind: String,
        error: String,
    },
    Revise {
        id: i64,
        title: String,
        error: String,
    },
    Settings {
        error: String,
        endpoints: bool,
    },
    Connect {
        client: String,
        info: Option<Value>,
        error: String,
        config_open: bool,
    },
    Suggest {
        sources: Vec<Value>,
        picked: Vec<i64>,
        targets: Vec<Value>,
        replace: Option<i64>,
        error: String,
    },
}

pub struct Studio {
    pub dock_width: f32,
    host: WorkbenchHandle,
    models: Arc<Mutex<Models>>,
    project: i64,
    projects: Vec<Value>,
    page: Page,
    graph: graph::State,
    graph_panels: graph::panels::Panels,
    network: Entity<gpui_graph::NetworkGraph>,
    graph_search: Entity<InputState>,
    dark: bool,
    toast_text: Option<String>,
    toast_seq: u64,
    feed_seq: u64,
    inbox_seq: u64,
    lab_seq: u64,
    detail_seq: u64,
    code_seq: u64,
    code_status: String,
    progress_seq: u64,
    sync_seq: u64,
    model_seq: u64,
    view: &'static str,
    page_offset: u32,
    feed: Vec<Value>,
    feed_more: bool,
    discovery: library::Discovery,
    shelf: &'static str,
    brief: Value,
    events: Vec<Value>,
    marked: Vec<i64>,
    quotes: HashMap<i64, Vec<Value>>,
    open_quotes: HashSet<i64>,
    located: Option<i64>,
    progress: String,
    busy: bool,
    model_status: Value,
    checking: bool,
    last_scan: Option<i64>,
    sync: Value,
    seen_check: Option<i64>,
    seen_organized: Option<i64>,
    inbox_state: String,
    offset: u32,
    items: Vec<Value>,
    total: i64,
    metric: String,
    sources: Vec<Value>,
    selected: Option<i64>,
    detail: Value,
    multiple: bool,
    picked: Vec<i64>,
    filters: bool,
    menu: Option<&'static str>,
    pending_budget: Option<usize>,
    pending_slider: Option<f32>,
    kind_filter: String,
    source_filter: String,
    reading: bool,
    recall_open: bool,
    trial: Vec<i64>,
    lab: Value,
    lab_running: bool,
    dialog: Option<Dialog>,
    update_state: Value,
    update_confirm: bool,
    model_role: &'static str,
    weights: Value,
    find_all: Entity<InputState>,
    session_filter: Entity<InputState>,
    quote_filter: Entity<InputState>,
    folder_filter: Entity<InputState>,
    grant_trigger: Entity<InputState>,
    grant_topic: Entity<InputState>,
    grant_summary: Entity<InputState>,
    search: Entity<InputState>,
    task: Entity<TextareaState>,
    budget_input: Entity<InputState>,
    budget_slider: Entity<SliderState>,
    draft: Entity<TextareaState>,
    chat_port: Entity<InputState>,
    model_id: Entity<InputState>,
    embed_port: Entity<InputState>,
    rerank_port: Entity<InputState>,
    laya_port: Entity<InputState>,
    focus: FocusHandle,
    logo: Arc<Image>,
}

impl EventEmitter<StudioEvent> for Studio {}

impl Studio {
    pub fn new(
        host: WorkbenchHandle,
        models: Arc<Mutex<Models>>,
        dark: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let graph_search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索名称或路径"));
        cx.subscribe(&graph_search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.graph.limit = 40;
                cx.notify();
            }
        })
        .detach();
        let find_all = cx.new(|cx| InputState::new(window, cx).placeholder("跨项目搜索记忆…"));
        let grant_topic = cx.new(|cx| InputState::new(window, cx).placeholder("决策主题（可选）"));
        let grant_trigger =
            cx.new(|cx| InputState::new(window, cx).placeholder("任务关键词，例如交付验收"));
        let grant_summary = cx.new(|cx| InputState::new(window, cx).placeholder("脱敏摘要"));
        let session_filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索仓库、目录或工具…"));
        let quote_filter = cx.new(|cx| InputState::new(window, cx).placeholder("搜索原话或目录…"));
        let folder_filter = cx.new(|cx| InputState::new(window, cx).placeholder("查找项目…"));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索记忆…"));
        let budget_input = cx.new(|cx| InputState::new(window, cx));
        let budget_slider = cx.new(|_| {
            SliderState::new()
                .min(1.)
                .max(32768.)
                .step(1.)
                .default_value(4096.)
        });
        let chat_port = cx.new(|cx| InputState::new(window, cx));
        let model_id =
            cx.new(|cx| InputState::new(window, cx).placeholder("留空使用目录中的首个模型"));
        let embed_port = cx.new(|cx| InputState::new(window, cx));
        let rerank_port = cx.new(|cx| InputState::new(window, cx));
        let laya_port = cx.new(|cx| InputState::new(window, cx));
        let task = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder("输入用于测试召回的任务或关键词…")
        });
        let draft = cx.new(|cx| TextareaState::new(window, cx).placeholder("写一句可复用的经验…"));
        budget_input.update(cx, |state, cx| state.set_value("4096", window, cx));
        chat_port.update(cx, |state, cx| {
            state.set_value(memora::model::DEFAULT_CHAT_PORT.to_string(), window, cx)
        });
        embed_port.update(cx, |state, cx| {
            state.set_value(
                memora::model::DEFAULT_EMBEDDING_PORT.to_string(),
                window,
                cx,
            )
        });
        rerank_port.update(cx, |state, cx| {
            state.set_value(memora::model::DEFAULT_RERANK_PORT.to_string(), window, cx)
        });
        laya_port.update(cx, |state, cx| {
            state.set_value(memora::model::DEFAULT_LAYA_PORT.to_string(), window, cx)
        });
        cx.subscribe(&find_all, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.queue_browse(cx);
            }
        })
        .detach();
        cx.subscribe(&session_filter, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.discovery.cancel_confirm();
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&quote_filter, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.search_records(cx);
            }
        })
        .detach();
        cx.subscribe(&folder_filter, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.queue_inbox(cx);
            }
        })
        .detach();
        cx.subscribe(&task, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.lab_seq += 1;
                this.trial.clear();
                this.lab = Value::Null;
                this.lab_running = false;
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&budget_input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let next = this.budget(cx) as f32;
                if (this.budget_slider.read(cx).value().start() - next).abs() > 0.5 {
                    this.pending_slider = Some(next);
                }
                if this.recall_open && (this.lab_running || !this.lab.is_null()) {
                    this.queue_lab(cx);
                }
            }
        })
        .detach();
        cx.subscribe(&budget_slider, |this, _, event: &SliderEvent, cx| {
            if let SliderEvent::Change(SliderValue::Single(value)) = event {
                let next = value.round().clamp(1., 32768.) as usize;
                if this.budget(cx) != next {
                    this.pending_budget = Some(next);
                    cx.notify();
                }
            }
        })
        .detach();
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            dock_width: 0.,
            host,
            models,
            project: 0,
            projects: Vec::new(),
            page: Page::Library,
            graph: graph::State::default(),
            graph_panels: Default::default(),
            network: Self::new_network(dark, cx),
            graph_search,
            dark,
            toast_text: None,
            toast_seq: 0,
            feed_seq: 0,
            inbox_seq: 0,
            lab_seq: 0,
            detail_seq: 0,
            code_seq: 0,
            code_status: String::new(),
            progress_seq: 0,
            sync_seq: 0,
            model_seq: 0,
            view: "highlights",
            page_offset: 0,
            feed: Vec::new(),
            feed_more: false,
            discovery: Default::default(),
            shelf: "today",
            brief: Value::Null,
            events: Vec::new(),
            marked: Vec::new(),
            quotes: HashMap::new(),
            open_quotes: HashSet::new(),
            located: None,
            progress: String::new(),
            busy: false,
            model_status: Value::Null,
            checking: false,
            last_scan: None,
            sync: json!({"minutes": 0}),
            seen_check: None,
            seen_organized: None,
            inbox_state: "source".into(),
            offset: 0,
            items: Vec::new(),
            total: 0,
            metric: String::new(),
            sources: Vec::new(),
            selected: None,
            detail: Value::Null,
            multiple: false,
            picked: Vec::new(),
            filters: false,
            menu: None,
            pending_budget: None,
            pending_slider: None,
            kind_filter: String::new(),
            source_filter: String::new(),
            reading: false,
            recall_open: false,
            trial: Vec::new(),
            lab: Value::Null,
            lab_running: false,
            dialog: None,
            update_state: Value::Null,
            update_confirm: false,
            model_role: "chat",
            weights: Value::Null,
            find_all,
            session_filter,
            quote_filter,
            folder_filter,
            grant_trigger,
            grant_topic,
            grant_summary,
            search,
            task,
            budget_input,
            budget_slider,
            draft,
            chat_port,
            model_id,
            embed_port,
            rerank_port,
            laya_port,
            focus,
            logo: Arc::new(Image::from_bytes(
                ImageFormat::Svg,
                include_bytes!("../../../web/memora.svg").to_vec(),
            )),
        }
    }

    pub fn boot(&mut self, cx: &mut Context<Self>) {
        self.load_projects(true, cx);
    }

    pub fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        self.dark = !self.dark;
        self.update_graph_colors(cx);
        cx.emit(StudioEvent::Theme(self.dark));
        cx.notify();
    }

    pub fn set_update(&mut self, state: Value, cx: &mut Context<Self>) {
        let announce = self.dialog.is_none()
            && state["available"].as_str().is_some()
            && !state["busy"].as_bool().unwrap_or(false)
            && self.update_state["available"] != state["available"];
        self.update_state = state;
        if announce {
            self.toast("发现新版 Memora，打开设置查看", cx);
        }
        cx.notify();
    }

    pub fn show_brief(&mut self, cx: &mut Context<Self>) {
        if self.project == 0 {
            return;
        }
        self.close_recall(cx);
        self.page = Page::Brief;
        self.emit_page(cx);
        self.check_models(None, cx);
        self.read_brief(cx);
        self.poll_progress(false, cx);
        cx.notify();
    }

    pub fn show_inbox(&mut self, cx: &mut Context<Self>) {
        if self.project == 0 {
            return;
        }
        self.close_recall(cx);
        self.page = Page::Inbox;
        self.reading = false;
        self.emit_page(cx);
        self.load_inbox(self.selected, cx);
    }

    fn reset_project_views(&mut self, cx: &mut Context<Self>) {
        self.inbox_seq += 1;
        self.detail_seq += 1;
        self.selected = None;
        self.detail = Value::Null;
        self.reading = false;
        self.items.clear();
        self.multiple = false;
        self.picked.clear();
        self.menu = None;
        self.close_recall(cx);
    }

    pub fn go_home(&mut self, cx: &mut Context<Self>) {
        if self.dialog.is_some() || self.discovery.blocked() {
            return;
        }
        self.reset_project_views(cx);
        self.discovery.close();
        self.project = 0;
        self.code_seq += 1;
        self.code_status.clear();
        self.page = Page::Library;
        self.emit_scope(cx);
        self.load_projects(false, cx);
    }

    pub fn inspect(&mut self, id: i64, cx: &mut Context<Self>) {
        self.inbox_seq += 1;
        self.detail_seq += 1;
        let seq = self.detail_seq;
        let project = self.project;
        self.call(
            json!({"op": "detail", "id": id}),
            cx,
            move |this, result, cx| {
                if this.project != project || this.detail_seq != seq {
                    return;
                }
                let detail = match result {
                    Ok(detail) => detail,
                    Err(error) => {
                        this.fail(error, cx);
                        return;
                    }
                };
                this.close_recall(cx);
                this.page = Page::Inbox;
                this.inbox_state = detail["memory"]["state"]
                    .as_str()
                    .unwrap_or("pending")
                    .to_string();
                this.offset = 0;
                this.kind_filter.clear();
                this.source_filter.clear();
                this.selected = Some(id);
                this.detail = detail;
                this.reading = true;
                this.emit_page(cx);
                this.load_inbox_page(Some(id), true, cx);
            },
        );
    }

    fn emit_scope(&self, cx: &mut Context<Self>) {
        cx.emit(StudioEvent::Scope {
            id: self.project,
            label: format::project_label(&self.projects, self.project),
        });
    }

    fn emit_page(&self, cx: &mut Context<Self>) {
        if self.project == 0 {
            return;
        }
        cx.emit(StudioEvent::Page(match self.page {
            Page::Inbox => 1,
            Page::Graph => 2,
            _ => 0,
        }));
    }

    fn toast(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.toast_seq += 1;
        let seq = self.toast_seq;
        self.toast_text = Some(text.into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            executor.timer(Duration::from_millis(3500)).await;
            this.update(cx, |this, cx| {
                if this.toast_seq == seq {
                    this.toast_text = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn fail(&mut self, error: String, cx: &mut Context<Self>) {
        self.toast(error, cx);
    }

    fn call<F>(&self, body: Value, cx: &mut Context<Self>, done: F)
    where
        F: FnOnce(&mut Self, Result<Value, String>, &mut Context<Self>) + 'static,
    {
        self.call_in_project(self.project, body, cx, done);
    }

    fn call_in_project<F>(&self, project: i64, body: Value, cx: &mut Context<Self>, done: F)
    where
        F: FnOnce(&mut Self, Result<Value, String>, &mut Context<Self>) + 'static,
    {
        let host = self.host.clone();
        cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            let result = executor
                .spawn(async move { client::post(&host, project, &body) })
                .await;
            this.update(cx, |this, cx| done(this, result, cx)).ok();
        })
        .detach();
    }

    fn later<F>(&self, delay: u64, cx: &mut Context<Self>, done: F)
    where
        F: FnOnce(&mut Self, &mut Context<Self>) + 'static,
    {
        cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            executor.timer(Duration::from_millis(delay)).await;
            this.update(cx, |this, cx| done(this, cx)).ok();
        })
        .detach();
    }

    fn load_projects(&mut self, initial: bool, cx: &mut Context<Self>) {
        self.call(json!({"op": "projects"}), cx, move |this, result, cx| {
            let data = match result {
                Ok(data) => data,
                Err(error) => {
                    if initial && error == "无法连接本地工作台" {
                        this.later(300, cx, |this, cx| this.load_projects(true, cx));
                    } else {
                        this.fail(error, cx);
                    }
                    return;
                }
            };
            this.projects = data["projects"].as_array().cloned().unwrap_or_default();
            if initial {
                let id = data["initial"].as_i64().unwrap_or(0);
                if this
                    .projects
                    .iter()
                    .any(|item| item["id"].as_i64() == Some(id))
                    && id != 0
                {
                    this.project = id;
                    this.watch_code(true, cx);
                    this.page = Page::Brief;
                    this.emit_scope(cx);
                    this.show_brief(cx);
                    return;
                }
            }
            this.emit_scope(cx);
            this.browse(cx);
        });
    }

    fn queue_browse(&mut self, cx: &mut Context<Self>) {
        self.feed_seq += 1;
        let seq = self.feed_seq;
        let searching = !self.find_all.read(cx).value().trim().is_empty();
        self.later(180, cx, move |this, cx| {
            if this.feed_seq != seq {
                return;
            }
            this.view = if searching { "records" } else { "highlights" };
            this.page_offset = 0;
            this.browse(cx);
        });
    }

    fn browse(&mut self, cx: &mut Context<Self>) {
        self.feed_seq += 1;
        let seq = self.feed_seq;
        let body = json!({
            "op": "browse",
            "filter": self.view,
            "search": self.find_all.read(cx).value().to_string(),
            "offset": self.page_offset,
        });
        self.call(body, cx, move |this, result, cx| {
            if this.feed_seq != seq {
                return;
            }
            let data = match result {
                Ok(data) => data,
                Err(error) => {
                    this.fail(error, cx);
                    return;
                }
            };
            let mut items = data["items"].as_array().cloned().unwrap_or_default();
            if items.is_empty() && this.page_offset > 0 {
                this.page_offset = 0;
                this.browse(cx);
                return;
            }
            this.feed_more = data["more"].as_bool().unwrap_or(false);
            this.feed = std::mem::take(&mut items);
            cx.notify();
        });
    }

    fn open_project(&mut self, id: i64, focus: Option<Value>, cx: &mut Context<Self>) {
        if self.dialog.is_some() {
            return;
        }
        self.reset_project_views(cx);
        self.discovery.close();
        self.progress_seq += 1;
        self.progress.clear();
        self.brief = Value::Null;
        self.events.clear();
        self.last_scan = None;
        self.project = id;
        self.watch_code(true, cx);
        self.page = Page::Brief;
        self.shelf = "today";
        self.marked.clear();
        self.quotes.clear();
        self.open_quotes.clear();
        self.located = focus.as_ref().and_then(|note| note["id"].as_i64());
        if let Some(note) = &focus
            && note["summary"].as_bool().unwrap_or(false)
            && matches!(note["state"].as_str(), Some("active" | "pending"))
        {
            self.shelf = if note["state"] == "active" {
                "active"
            } else if note["conflict"].as_bool().unwrap_or(false) {
                "conflict"
            } else {
                "pending"
            };
        }
        self.emit_scope(cx);
        self.show_brief(cx);
        self.watch_sync(None, cx);
    }

    fn open_path(&mut self, path: String, cx: &mut Context<Self>) {
        self.call(
            json!({"op": "open_folder", "path": path}),
            cx,
            |this, result, cx| match result {
                Ok(data) => {
                    this.dialog = None;
                    if let Some(id) = data["id"].as_i64() {
                        this.open_project(id, None, cx);
                    }
                }
                Err(error) => {
                    if this.dialog.is_some() {
                        this.toast(error, cx);
                    } else {
                        this.fail(error, cx);
                    }
                }
            },
        );
    }

    pub fn pick_folder(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.choose_directory(false, cx)
    }

    fn choose_directory(&mut self, manual: bool, cx: &mut Context<Self>) {
        if self.dialog.is_some() || self.discovery.blocked() {
            return;
        }
        let task = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(
                if manual {
                    "选择记忆所属目录"
                } else {
                    "打开项目"
                }
                .into(),
            ),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = task.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| {
                    let path = path.display().to_string();
                    if manual {
                        this.manual_memory(path, cx)
                    } else {
                        this.open_path(path, cx)
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    pub(crate) fn copy_text(&mut self, text: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        self.toast("已复制到剪贴板", cx);
    }

    fn content_width(&self, window: &Window) -> f32 {
        f32::from(window.viewport_size().width) - self.dock_width
    }

    fn palette(&self) -> Palette {
        Palette { dark: self.dark }
    }

    fn current(&self) -> Option<&Value> {
        self.projects
            .iter()
            .find(|item| item["id"].as_i64() == Some(self.project))
    }

    fn budget(&self, cx: &App) -> usize {
        self.budget_input
            .read(cx)
            .value()
            .parse::<usize>()
            .unwrap_or(4096)
            .clamp(1, 32768)
    }
}

impl Render for Studio {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let narrow = self.content_width(window) < 760.;
        let page = if self.project == 0 {
            self.library(window, cx)
        } else {
            match self.page {
                Page::Inbox => self.inbox(narrow, window, cx),
                Page::Graph => self.graph_page(cx),
                _ => self.memory(narrow, window, cx),
            }
        };
        let pending_budget = self.pending_budget.take();
        let pending_slider = self.pending_slider.take();
        if pending_budget.is_some() || pending_slider.is_some() {
            let studio = cx.entity();
            window.defer(cx, move |window, cx| {
                studio.update(cx, |this, cx| {
                    if let Some(value) = pending_budget {
                        let text = value.to_string();
                        if this.budget_input.read(cx).value().as_ref() != text {
                            this.budget_input
                                .update(cx, |state, cx| state.set_value(text, window, cx));
                        }
                    }
                    if let Some(value) = pending_slider
                        && (this.budget_slider.read(cx).value().start() - value).abs() > 0.5
                    {
                        this.budget_slider
                            .update(cx, |state, cx| state.set_value(value, window, cx));
                    }
                });
            });
        }
        let toast = self.toast_text.clone();
        let dialog = self.dialog.clone();
        div()
            .id("memora-studio")
            .relative()
            .size_full()
            .text_size(px(14.))
            .text_color(p.text())
            .overflow_hidden()
            .track_focus(&self.focus)
            .on_key_down(
                cx.listener(|this, event: &gpui_kit::KeyDownEvent, window, cx| {
                    this.key(event, window, cx);
                }),
            )
            .child(
                div()
                    .size_full()
                    .pt(px(16.))
                    .px(px(28.))
                    .pb(px(24.))
                    .child(page),
            )
            .children(toast.map(|text| self.toast_view(text, p)))
            .children(dialog.map(|dialog| self.dialog_view(dialog, p, window, cx)))
    }
}

impl Studio {
    fn toast_view(&self, text: String, p: Palette) -> impl IntoElement {
        div()
            .absolute()
            .bottom(px(28.))
            .left(px(0.))
            .right(px(0.))
            .flex()
            .justify_center()
            .child(
                div()
                    .px(px(22.))
                    .py(px(12.))
                    .rounded_full()
                    .bg(rgba(0x132d43cc))
                    .border_1()
                    .border_color(rgba(0xffffff40))
                    .text_color(rgba(0xffffffff))
                    .shadow(theme::frost(p))
                    .child(text),
            )
    }

    fn key(&mut self, event: &gpui_kit::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let command = event.keystroke.modifiers.platform || event.keystroke.modifiers.control;
        if command && key.eq_ignore_ascii_case("o") {
            self.pick_folder(window, cx);
            return;
        }
        if command && key.eq_ignore_ascii_case("j") {
            cx.emit(StudioEvent::ToggleDock);
            return;
        }
        if key == "escape" {
            if self.dialog.is_some() {
                self.dialog = None;
                self.update_confirm = false;
            } else if self.recall_open {
                self.close_recall(cx);
                self.focus.focus(window, cx);
            } else if self.page == Page::Graph {
                self.graph_panels.focus = false;
            } else {
                self.reading = false;
            }
            cx.notify();
            return;
        }
        if self.typing(window, cx) || self.dialog.is_some() {
            return;
        }
        if key == "/" {
            self.focus_find(window, cx);
        } else if self.page == Page::Inbox
            && !self.recall_open
            && matches!(key, "up" | "down" | "arrowup" | "arrowdown")
        {
            self.move_selection(key == "down" || key == "arrowdown", cx);
        }
    }

    fn typing(&self, window: &Window, cx: &App) -> bool {
        let input = |field: &Entity<InputState>| field.read(cx).focus_handle(cx).is_focused(window);
        let area =
            |field: &Entity<TextareaState>| field.read(cx).focus_handle(cx).is_focused(window);
        input(&self.find_all)
            || input(&self.graph_search)
            || input(&self.folder_filter)
            || input(&self.session_filter)
            || input(&self.quote_filter)
            || self.discovery.draft_focused(window, cx)
            || input(&self.grant_trigger)
            || input(&self.grant_topic)
            || input(&self.grant_summary)
            || input(&self.search)
            || input(&self.budget_input)
            || input(&self.chat_port)
            || input(&self.model_id)
            || input(&self.embed_port)
            || input(&self.rerank_port)
            || input(&self.laya_port)
            || area(&self.task)
            || area(&self.draft)
    }

    fn focus_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.project == 0 && self.discovery.open {
            let field = if self.discovery.reviewing() {
                &self.quote_filter
            } else {
                &self.session_filter
            };
            field.update(cx, |s, cx| s.focus(window, cx));
        } else if self.project == 0 {
            self.find_all
                .update(cx, |state, cx| state.focus(window, cx));
        } else if self.page == Page::Graph {
            self.graph_panels.reveal_search();
            cx.notify();
            self.graph_search
                .update(cx, |state, cx| state.focus(window, cx));
        } else if self.recall_open {
            self.task.update(cx, |state, cx| state.focus(window, cx));
        } else if self.page == Page::Inbox {
            self.search.update(cx, |state, cx| state.focus(window, cx));
        } else {
            self.show_inbox(cx);
        }
    }
}
