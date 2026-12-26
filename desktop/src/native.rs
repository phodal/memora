//! Adapt Pero's typed panel intents to Memora's project-bound ACP sessions.
use gpui_kit::{
    component::{
        IconName, Selectable, Sizable,
        button::{Button, ButtonVariants},
        h_flex, v_flex,
    },
    component::{
        input::{InputContent, InputEvent},
        scroll::ScrollableElement,
    },
    prelude::*,
    *,
};
use memora_runtime::native::{
    Attachment, Request, Retrieval, Scope, Session, Update, agents, preview,
};
use pero_chat_ui::{AgentChoice, ChatAction, ChatPanel, theme};
use pero_contracts::{HostCommand, HostEvent};
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf, sync::mpsc};

pub fn appearance(dark: bool, cx: &mut App) {
    let palettes: theme::Palettes =
        serde_json::from_str(include_str!(env!("PERO_THEME"))).expect("Pero palettes");
    theme::UiAppearance::resolve(&Default::default(), dark, &palettes).install(cx);
}
pub enum Navigation {
    Inspect(i64),
    Close,
    Folder,
    Propose(Value),
}
impl EventEmitter<Navigation> for Dock {}
struct Thread {
    tx: mpsc::Sender<Request>,
    receipt: Option<Attachment>,
    agent: Option<String>,
    answer: String,
    finished: bool,
}
#[derive(Clone)]
struct Selection {
    reference: Option<i64>,
    scope: Scope,
    retrieval: Retrieval,
}
impl Selection {
    fn options(&self) -> Option<Retrieval> {
        (self.scope == Scope::Recall && self.reference.is_none()).then(|| self.retrieval.clone())
    }
}
pub struct Dock {
    panel: Entity<ChatPanel>,
    db: PathBuf,
    project: i64,
    threads: HashMap<String, Thread>,
    selections: HashMap<String, Selection>,
    advanced: bool,
    reading: bool,
    preview_text: Option<String>,
    revision: u64,
    _subscriptions: [Subscription; 2],
}
impl Dock {
    pub fn new(
        db: PathBuf,
        project: i64,
        label: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let panel = cx.new(|cx| ChatPanel::new("zh-CN".into(), window, cx));
        let sub = cx.subscribe(&panel, |this, _, a: &ChatAction, cx| match a {
            ChatAction::Command(cmd) => this.handle(cmd, cx),
            ChatAction::ChooseWorkspace => cx.emit(Navigation::Folder),
            ChatAction::Selected { thread_id } => {
                // Pero retains the composer when changing the local ACP agent,
                // but replaces the draft thread ID. Move only that draft's choices.
                if let Some(new) = thread_id {
                    let panel = this.panel.read(cx);
                    let old = this
                        .selections
                        .keys()
                        .find(|id| panel.replacement_thread(id) == Some(new.as_str()))
                        .cloned();
                    if let Some(old) = old
                        && let Some(choice) = this.selections.remove(&old)
                    {
                        this.selections.insert(new.clone(), choice);
                    }
                }
                this.advanced = false;
                this.invalidate(cx)
            }
            ChatAction::ChooseContext { .. } => {
                this.advanced = true;
                this.invalidate(cx);
            }
            _ => {}
        });
        panel.update(cx, |p, cx| {
            p.set_conversation_page(true);
            p.agents = agents()
                .into_iter()
                .map(|(id, name)| AgentChoice {
                    id,
                    name,
                    available: true,
                })
                .collect();
            // Prefer the dedicated question-answering agent for a first run.
            // Installed coding agents remain selectable in the composer.
            p.agent_index = p.agents.iter().position(|a| a.id == "local").unwrap_or(0);
            p.workspace = if project == 0 {
                "全局记忆".into()
            } else {
                label.into()
            };
            p.receive(&HostEvent::new("ready", None, String::new()), cx);
            let mut replay = HostEvent::new("replay", None, String::new());
            replay.data = json!({"events":[],"active":[]});
            p.receive(&replay, cx);
            p.ensure_conversation_target(cx);
        });
        let composer = panel.read(cx).composer.clone();
        let input = cx.subscribe(&composer, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) && this.preview_text.is_some() {
                this.invalidate(cx);
            }
        });
        Self {
            panel,
            db,
            project,
            threads: HashMap::new(),
            selections: HashMap::new(),
            advanced: false,
            reading: false,
            preview_text: None,
            revision: 0,
            _subscriptions: [sub, input],
        }
    }
    pub fn attach(&mut self, id: i64, cx: &mut Context<Self>) {
        self.panel.update(cx, |p, cx| {
            p.new_chat(cx);
            p.composer_restore = Some(InputContent::new(
                "这条项目记忆要求我怎么做？请简短回答并注明依据。",
            ));
            cx.notify();
        });
        let key = self.active(cx);
        self.selection(&key).reference = Some(id);
        self.advanced = false;
        self.invalidate(cx);
    }
    fn active(&self, cx: &App) -> String {
        let p = self.panel.read(cx);
        p.active_chat
            .and_then(|i| p.chats.get(i))
            .map(|c| c.id.clone())
            .unwrap_or_default()
    }
    fn selection(&mut self, key: &str) -> &mut Selection {
        self.selections
            .entry(key.to_string())
            .or_insert_with(|| Selection {
                reference: None,
                scope: if self.project == 0 {
                    Scope::Off
                } else {
                    Scope::Recall
                },
                retrieval: Retrieval::default(),
            })
    }
    fn invalidate(&mut self, cx: &mut Context<Self>) {
        self.revision += 1;
        self.preview_text = None;
        self.reading = false;
        cx.notify()
    }
    fn configure(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Selection)) {
        let key = self.active(cx);
        f(self.selection(&key));
        self.invalidate(cx);
    }
    fn check(&mut self, cx: &mut Context<Self>) {
        let key = self.active(cx);
        let choice = self.selection(&key).clone();
        let question = self.panel.read(cx).composer.read(cx).value().to_string();
        self.invalidate(cx);
        if question.trim().is_empty() && choice.reference.is_none() {
            self.preview_text = Some("先在下方输入问题，再查看将附加的资料。".into());
            return;
        }
        self.preview_text = Some("正在检索…".into());
        let seq = self.revision;
        let project = self.project;
        let db = self.db.clone();
        let work = cx.background_executor().spawn(async move {
            preview(
                &db,
                project,
                &question,
                choice.scope,
                choice.reference,
                choice.options().as_ref(),
            )
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if seq == this.revision && key == this.active(cx) {
                    this.preview_text = Some(match result {
                        Ok(a) if a.text.is_empty() => "未附加资料".into(),
                        Ok(a) => format!(
                            "发送前预览 · {} B，发送时重新核验\n{}",
                            a.text.len(),
                            a.text
                        ),
                        Err(e) => e.to_string(),
                    });
                    cx.notify();
                }
            });
        })
        .detach();
    }
    fn emit(&self, id: &str, kind: &str, text: String, data: Value, cx: &mut Context<Self>) {
        let mut event = HostEvent::new(kind, None, text);
        event.thread_id = Some(id.into());
        event.data = data;
        self.panel.update(cx, |p, cx| {
            p.receive(&event, cx);
            cx.notify();
        });
    }
    fn handle(&mut self, cmd: &HostCommand, cx: &mut Context<Self>) {
        match cmd {
            HostCommand::NewSession {
                thread_id: id,
                agent_id,
                ..
            } => {
                let Ok(mut session) = Session::open(agent_id) else {
                    self.emit(
                        id,
                        "session_error",
                        "只支持已发现的本机 Agent".into(),
                        Value::Null,
                        cx,
                    );
                    return;
                };
                let (tx, rx) = mpsc::channel();
                let (send, receive) = async_channel::unbounded();
                let db = self.db.clone();
                let project = self.project;
                std::thread::spawn(move || {
                    session.serve(&db, project, rx, |result| {
                        let _ = send.try_send(result);
                    })
                });
                self.threads.insert(
                    id.clone(),
                    Thread {
                        tx,
                        receipt: None,
                        agent: None,
                        answer: String::new(),
                        finished: false,
                    },
                );
                let workspace = self.panel.read(cx).workspace.clone();
                self.emit(
                    id,
                    "session_created",
                    String::new(),
                    json!({"workspace":workspace,"agent":agent_id}),
                    cx,
                );
                self.emit(
                    id,
                    "session_ready",
                    String::new(),
                    json!({"sessionId":id}),
                    cx,
                );
                let id = id.clone();
                cx.spawn(async move |this, cx| {
                    while let Ok(event) = receive.recv().await {
                        let updated = this.update(cx, |this, cx| {
                            let Some(thread) = this.threads.get_mut(&id) else {
                                return;
                            };
                            match event {
                                Ok(Some(Update::Sources(a))) => thread.receipt = Some(a),
                                Ok(Some(Update::Connected(name))) => thread.agent = Some(name),
                                Ok(Some(Update::Delta(delta))) => {
                                    thread.answer.push_str(&delta);
                                    let chunk = json!({
                                        "sessionUpdate":"agent_message_chunk",
                                        "content":{"type":"text","text":delta}
                                    });
                                    this.emit(&id, "session_update", String::new(), chunk, cx)
                                }
                                Ok(None) => {
                                    thread.finished = true;
                                    this.emit(
                                        &id,
                                        "turn_finished",
                                        String::new(),
                                        json!({"stopReason":"end_turn"}),
                                        cx,
                                    )
                                }
                                Err(e) => {
                                    thread.agent = None;
                                    this.emit(&id, "session_error", e.to_string(), Value::Null, cx)
                                }
                            }
                            cx.notify();
                        });
                        if updated.is_err() {
                            break;
                        }
                    }
                })
                .detach();
            }
            HostCommand::Prompt {
                thread_id: id,
                text,
                contexts,
            } => {
                if !contexts.is_empty() {
                    self.emit(
                        id,
                        "session_error",
                        "此面板仅允许引用 Memora 中的记忆。".into(),
                        Value::Null,
                        cx,
                    );
                    return;
                }
                let choice = self.selection(id).clone();
                self.advanced = false;
                self.invalidate(cx);
                let Some(t) = self.threads.get_mut(id) else {
                    return;
                };
                t.finished = false;
                t.receipt = None;
                t.answer.clear();
                if t.tx
                    .send(Request::Ask {
                        question: text.clone(),
                        reference: choice.reference,
                        scope: choice.scope,
                        options: choice.options(),
                    })
                    .is_err()
                {
                    self.emit(
                        id,
                        "session_error",
                        "会话已关闭，请新建对话".into(),
                        Value::Null,
                        cx,
                    );
                    return;
                }
                self.selection(id).reference = None;
                self.emit(id, "user_message", text.clone(), Value::Null, cx);
                self.emit(id, "turn_started", String::new(), Value::Null, cx);
            }
            HostCommand::Cancel { thread_id } => {
                if let Some(t) = self.threads.get(thread_id) {
                    let _ = t.tx.send(Request::Stop);
                }
            }
            HostCommand::Close { thread_id } | HostCommand::Delete { thread_id } => {
                self.threads.remove(thread_id);
                self.selections.remove(thread_id);
                self.emit(
                    thread_id,
                    if matches!(cmd, HostCommand::Close { .. }) {
                        "session_closed"
                    } else {
                        "session_deleted"
                    },
                    String::new(),
                    Value::Null,
                    cx,
                )
            }
            _ => {}
        }
        cx.notify()
    }
}
impl Render for Dock {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let key = self.active(cx);
        let choice = self.selection(&key).clone();
        let p = self.panel.read(cx);
        let current = p.active_chat.unwrap_or_default();
        let count = p.chats.len();
        let t = p.chats.get(current).and_then(|c| self.threads.get(&c.id));
        let label = t
            .and_then(|t| t.agent.clone())
            .unwrap_or_else(|| "本机对话".into());
        let palette = theme::UiAppearance::global(cx).palette.clone();
        let choices = if self.project == 0 {
            vec![(Scope::Off, "不附加"), (Scope::Personal, "个人收藏")]
        } else {
            vec![
                (Scope::Recall, "项目记忆"),
                (Scope::Timeline, "时间线"),
                (Scope::Off, "不附加"),
            ]
        };
        let mut bar = h_flex().w_full().p_2().gap_1().child(
            div()
                .flex_1()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(label),
        );
        if count > 1 {
            for (i, icon) in [(0, IconName::ChevronLeft), (1, IconName::ChevronRight)] {
                let index = if i == 0 {
                    (current + count - 1) % count
                } else {
                    (current + 1) % count
                };
                bar = bar.child(
                    Button::new(("thread", i as usize))
                        .ghost()
                        .small()
                        .icon(icon)
                        .tooltip(format!("对话 {}/{}", index + 1, count))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.panel.update(cx, |p, cx| p.focus_chat(Some(index), cx))
                        })),
                );
            }
        }
        bar = bar
            .child(
                Button::new("new")
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .tooltip("新对话")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.panel.update(cx, |p, cx| p.new_chat(cx));
                        // The shared panel can reuse a draft whose text was cleared.
                        this.selections.remove(&this.active(cx));
                        this.advanced = false;
                        this.invalidate(cx);
                    })),
            )
            .child(
                Button::new("close")
                    .ghost()
                    .small()
                    .icon(IconName::Close)
                    .tooltip("收起")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Navigation::Close))),
            );
        let mut scope = h_flex().px_2().gap_1().pb_2().flex_wrap();
        if let Some(id) = choice.reference {
            scope = scope.child(
                Button::new("reference")
                    .small()
                    .label(format!("本次引用 #{id}  ×"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.configure(cx, |s| s.reference = None);
                    })),
            )
        } else {
            for (index, (key, mut name)) in choices.into_iter().enumerate() {
                if key == Scope::Recall && choice.retrieval.sources != ["approved_memory"] {
                    name = "项目检索";
                }
                scope = scope.child(
                    Button::new(("scope", index))
                        .small()
                        .ghost()
                        .selected(choice.scope == key)
                        .label(name)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.advanced = false;
                            this.configure(cx, |s| s.scope = key);
                        })),
                )
            }
        }
        if choice.options().is_some() {
            scope = scope.child(
                Button::new("advanced")
                    .small()
                    .ghost()
                    .selected(self.advanced)
                    .label(format!("来源 · {}", choice.retrieval.sources.len()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.advanced = !this.advanced;
                        this.invalidate(cx);
                    })),
            );
        }
        if choice.reference.is_some() || choice.scope != Scope::Off {
            scope = scope.child(
                Button::new("preview")
                    .small()
                    .ghost()
                    .label(if self.preview_text.is_some() {
                        "收起预览"
                    } else {
                        "预览"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.preview_text.is_some() {
                            this.invalidate(cx)
                        } else {
                            this.check(cx)
                        }
                    })),
            );
        }
        let mut view = v_flex()
            .size_full()
            .min_h_0()
            .bg(palette.surface)
            .text_color(palette.text)
            .child(bar)
            .child(scope);
        if self.advanced && choice.options().is_some() {
            let opts = &choice.retrieval;
            let mut sources = h_flex().gap_1().flex_wrap().child("来源");
            for (key, name) in [
                ("approved_memory", "记忆"),
                ("code", "代码"),
                ("history", "提交"),
                ("knowledge", "知识"),
            ] {
                let selected = opts.sources.iter().any(|k| k == key);
                sources = sources.child(
                    Button::new(key)
                        .small()
                        .ghost()
                        .selected(selected)
                        .label(name)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.configure(cx, |s| {
                                let list = &mut s.retrieval.sources;
                                if !selected {
                                    list.push(key.into());
                                } else if list.len() > 1 {
                                    list.retain(|v| v != key);
                                }
                            })
                        })),
                );
            }
            let mut intent = h_flex().gap_1().flex_wrap().child("意图");
            for (key, name) in [
                ("auto", "自动"),
                ("what", "实现"),
                ("why", "原因"),
                ("should", "约定"),
            ] {
                intent = intent.child(
                    Button::new(key)
                        .small()
                        .ghost()
                        .selected(opts.intent == key)
                        .label(name)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.configure(cx, |s| s.retrieval.intent = key.into())
                        })),
                );
            }
            let mut budget = h_flex().gap_1().flex_wrap().child("预算");
            for n in [2048, 4096, 6000, 12000] {
                budget = budget.child(
                    Button::new(("budget", n))
                        .small()
                        .ghost()
                        .selected(opts.budget == n)
                        .label(format!("{n} B"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.configure(cx, |s| s.retrieval.budget = n)
                        })),
                );
            }
            view = view.child(
                v_flex()
                    .px_3()
                    .pb_2()
                    .gap_1()
                    .text_sm()
                    .child(sources)
                    .when(opts.sources != ["approved_memory"], |v| v.child(intent))
                    .child(budget)
                    .child("代码、提交和知识需要 Git 仓库。仅发送给本机 Agent。"),
            );
        }
        let mut detail = self.preview_text.clone();
        if let Some(t) = t
            && let Some(a) = &t.receipt
            && !a.text.is_empty()
        {
            let mut refs = h_flex().px_2().pb_1().flex_wrap().gap_1().child(
                Button::new("receipt")
                    .small()
                    .ghost()
                    .selected(self.reading)
                    .label(format!("本轮已附加 · {} B", a.text.len()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let show = !this.reading;
                        this.invalidate(cx);
                        this.reading = show;
                    })),
            );
            if self.reading {
                detail = Some(a.text.clone());
            }
            for &id in a.ids.iter().filter(|_| self.project != 0) {
                refs = refs.child(
                    Button::new(("cite", id as usize))
                        .small()
                        .ghost()
                        .label(format!("#{id}"))
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(Navigation::Inspect(id)))),
                );
            }
            if self.project != 0 && !a.ids.is_empty() && t.finished && !t.answer.is_empty() {
                let value = json!({"citations":a.ids,"answer":t.answer});
                refs = refs.child(
                    Button::new("suggest")
                        .small()
                        .ghost()
                        .label("提炼建议")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(Navigation::Propose(value.clone()))
                        })),
                );
            }
            view = view.child(refs)
        }
        if let Some(text) = detail {
            view = view.child(
                div()
                    .id("context-detail")
                    .px_3()
                    .py_2()
                    .max_h(px(144.))
                    .overflow_y_scrollbar()
                    .text_sm()
                    .child(text),
            );
        }
        view.child(div().flex_1().min_h_0().w_full().child(self.panel.clone()))
    }
}
