//! Adapt Pero's typed panel intents to Memora's project-bound ACP sessions.
mod sidebar;
use gpui_kit::{
    component::{
        Selectable, Sizable,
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
    agent: Option<String>,
    // One entry per emitted user message, including turns without an answer.
    turns: Vec<Turn>,
}
#[derive(Default)]
struct Turn {
    receipt: Option<Attachment>,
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
    reading: Option<usize>,
    preview_text: Option<String>,
    revision: u64,
    _subscriptions: [Subscription; 3],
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
        // The shared composer offers file and tool completions. This host only
        // accepts its own scoped memory attachments. Keep @ and / as plain text.
        let changes = cx.observe(&panel, |this, panel, cx| {
            let picker = &panel.read(cx).composer_state;
            if picker.open {
                let add = picker.add_anchor.is_some();
                panel.update(cx, |p, cx| {
                    p.close_composer_picker(cx);
                    p.composer_state.loading = false;
                    if add {
                        p.composer_state.completion = None;
                    }
                });
                if add {
                    let key = this.active(cx);
                    if this.selection(&key).reference.is_some() {
                        this.check(cx);
                    } else {
                        this.advanced = !this.advanced;
                        this.invalidate(cx);
                    }
                }
            }
            cx.notify();
        });
        composer.update(cx, |input, cx| {
            input.set_placeholder("输入问题，按 Enter 发送", window, cx);
        });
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
            reading: None,
            preview_text: None,
            revision: 0,
            _subscriptions: [sub, input, changes],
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
        self.reading = None;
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
                        Ok(a) => format!("发送时会重新核验\n{}", a.text),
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
            // We mount Pero's message views directly. Preserve ChatPanel's
            // link capture so Markdown cannot invoke arbitrary OS URL handlers.
            if matches!(kind, "user_message" | "session_update")
                && let Some(message) = p
                    .chats
                    .iter()
                    .find(|chat| chat.id == id)
                    .and_then(|chat| chat.messages.last())
                && !message.view.read(cx).capture_links
            {
                message.view.update(cx, |view, _| view.capture_links = true);
            }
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
                        agent: None,
                        turns: Vec::new(),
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
                                Ok(Some(Update::Sources(a))) => {
                                    if let Some(turn) = thread.turns.last_mut() {
                                        turn.receipt = Some(a);
                                    }
                                }
                                Ok(Some(Update::Connected(name))) => thread.agent = Some(name),
                                Ok(Some(Update::Delta(delta))) => {
                                    let chunk = json!({
                                        "sessionUpdate":"agent_message_chunk",
                                        "content":{"type":"text","text":delta}
                                    });
                                    this.emit(&id, "session_update", String::new(), chunk, cx)
                                }
                                Ok(None) => {
                                    if let Some(turn) = thread.turns.last_mut() {
                                        turn.finished = true;
                                    }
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
                t.turns.push(Turn::default());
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
