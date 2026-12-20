//! ACP Server transport: initialize, sessions, streamed prompt turns, and cancel.
//!
//! The server speaks Agent Client Protocol over stdio. Session work is delegated
//! to [`ServerHost`] so this crate stays independent of runtime storage and the
//! code index.
use agent_client_protocol::{
    self as acp, Agent, ConnectTo, ConnectionTo, Stdio,
    schema::{ProtocolVersion, v1::*},
};
use anyhow::Result;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

/// Identity advertised during ACP `initialize`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerIdentity {
    pub name: String,
    pub title: String,
    pub version: String,
}

/// Memory, code, and graph text recalled for one prompt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecalledContext {
    pub text: String,
}

/// Incremental output streamed as `session/update` notifications.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerUpdate {
    Thought(String),
    Message(String),
}

/// Terminal state of one prompt turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnStop {
    EndTurn,
    Cancelled,
}

/// Host backend for ACP server requests.
///
/// Parallel to [`crate::chat::LocalHost`]: the harness owns the protocol, and
/// the runtime injects project-scoped recall, generation, and cancellation.
pub trait ServerHost: Send + Sync {
    fn identity(&self) -> ServerIdentity;

    fn initialize(&self) -> Result<()>;

    fn new_session(&self, cwd: &Path) -> Result<String>;

    fn recall_context(
        &self,
        session_id: &str,
        query: &str,
        cancel: &AtomicBool,
    ) -> Result<RecalledContext>;

    fn prompt(
        &self,
        session_id: &str,
        prompt: &str,
        context: &str,
        cancel: &AtomicBool,
        emit: &mut dyn FnMut(ServerUpdate) -> bool,
    ) -> Result<TurnStop>;

    fn cancel(&self, session_id: &str);
}

struct LiveSession {
    cancel: Arc<AtomicBool>,
    running: AtomicBool,
}

struct ServerState {
    host: Arc<dyn ServerHost>,
    sessions: Mutex<HashMap<String, LiveSession>>,
}

impl ServerState {
    fn new(host: Arc<dyn ServerHost>) -> Self {
        Self {
            host,
            sessions: Mutex::new(HashMap::new()),
        }
    }

    fn cancel_all(&self) {
        let sessions = self.sessions.lock().unwrap();
        for (session_id, session) in sessions.iter() {
            session.cancel.store(true, Ordering::Relaxed);
            self.host.cancel(session_id);
        }
    }
}

/// Serve ACP on the current process stdin/stdout until the client closes the pipe.
pub async fn serve_stdio(host: Arc<dyn ServerHost>) -> acp::Result<()> {
    let state = Arc::new(ServerState::new(host));
    let result = agent_from_state(state.clone())
        .connect_to(Stdio::new())
        .await;
    state.cancel_all();
    result
}

/// Block the current thread on [`serve_stdio`].
pub fn serve_stdio_blocking(host: Arc<dyn ServerHost>) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(serve_stdio(host));
    runtime.shutdown_timeout(std::time::Duration::from_secs(2));
    result?;
    Ok(())
}

/// Build an in-process ACP agent that routes requests through `host`.
pub fn agent(host: Arc<dyn ServerHost>) -> impl acp::ConnectTo<agent_client_protocol::Client> {
    agent_from_state(Arc::new(ServerState::new(host)))
}

fn agent_from_state(state: Arc<ServerState>) -> impl acp::ConnectTo<agent_client_protocol::Client> {
    let initialize = state.clone();
    let new_session = state.clone();
    let prompt = state.clone();
    let cancel = state;
    Agent
        .builder()
        .name("memora")
        .on_receive_request(
            async move |req: InitializeRequest, responder, _| {
                let _ = req.protocol_version;
                initialize
                    .host
                    .initialize()
                    .map_err(|_| acp::Error::internal_error())?;
                let version = ProtocolVersion::V1;
                let identity = initialize.host.identity();
                responder.respond(
                    InitializeResponse::new(version)
                        .agent_capabilities(AgentCapabilities::new())
                        .agent_info(
                            Implementation::new(identity.name, identity.version)
                                .title(identity.title),
                        ),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: NewSessionRequest, responder, _| {
                let session_id = new_session
                    .host
                    .new_session(&req.cwd)
                    .map_err(|_| acp::Error::internal_error())?;
                new_session.sessions.lock().unwrap().insert(
                    session_id.clone(),
                    LiveSession {
                        cancel: Arc::new(AtomicBool::new(false)),
                        running: AtomicBool::new(false),
                    },
                );
                responder.respond(NewSessionResponse::new(session_id))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_notification(
            async move |note: CancelNotification, _| {
                let session_id = note.session_id.0.to_string();
                if let Some(session) = cancel.sessions.lock().unwrap().get(&session_id) {
                    session.cancel.store(true, Ordering::Relaxed);
                }
                cancel.host.cancel(&session_id);
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |req: PromptRequest,
                        responder,
                        conn: ConnectionTo<agent_client_protocol::Client>| {
                let session_id = req.session_id.0.to_string();
                let prompt_text = prompt_text(&req.prompt);
                if prompt_text.trim().is_empty() {
                    return Err(acp::Error::invalid_params());
                }
                let cancel_flag = {
                    let mut sessions = prompt.sessions.lock().unwrap();
                    let Some(session) = sessions.get_mut(&session_id) else {
                        return Err(acp::Error::invalid_params());
                    };
                    if session.running.swap(true, Ordering::Relaxed) {
                        return Err(acp::Error::invalid_params());
                    }
                    let token = Arc::new(AtomicBool::new(false));
                    session.cancel = token.clone();
                    token
                };
                let host = prompt.host.clone();
                let sessions = prompt.clone();
                let conn_for_prompt = conn.clone();
                conn.spawn(async move {
                    let stop = run_prompt(
                        host,
                        session_id.clone(),
                        prompt_text,
                        cancel_flag,
                        conn_for_prompt.clone(),
                        req.session_id,
                    )
                    .await;
                    if let Some(session) = sessions.sessions.lock().unwrap().get(&session_id) {
                        session.running.store(false, Ordering::Relaxed);
                    }
                    match stop {
                        Ok(TurnStop::Cancelled) => {
                            responder.respond(PromptResponse::new(StopReason::Cancelled))
                        }
                        Ok(TurnStop::EndTurn) => {
                            responder.respond(PromptResponse::new(StopReason::EndTurn))
                        }
                        Err(err) => responder.respond_with_error(err),
                    }
                })
            },
            agent_client_protocol::on_receive_request!(),
        )
}

async fn run_prompt(
    host: Arc<dyn ServerHost>,
    session_id: String,
    prompt: String,
    cancel: Arc<AtomicBool>,
    conn: ConnectionTo<agent_client_protocol::Client>,
    acp_session: SessionId,
) -> acp::Result<TurnStop> {
    if cancel.load(Ordering::Relaxed) {
        return Ok(TurnStop::Cancelled);
    }
    let recalled = {
        let host = host.clone();
        let session_id = session_id.clone();
        let prompt = prompt.clone();
        let cancel = cancel.clone();
        tokio::task::spawn_blocking(move || host.recall_context(&session_id, &prompt, &cancel))
            .await
            .map_err(acp::Error::into_internal_error)?
            .map_err(|_| acp::Error::new(-32603, "context recall failed"))?
    };
    if cancel.load(Ordering::Relaxed) {
        return Ok(TurnStop::Cancelled);
    }
    if !recalled.text.trim().is_empty() {
        conn.send_notification(SessionNotification::new(
            acp_session.clone(),
            SessionUpdate::AgentThoughtChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new("Recalled project memory, code, and graph context."),
            ))),
        ))?;
    }
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let worker_cancel = cancel.clone();
    let context = recalled.text;
    let worker = tokio::task::spawn_blocking(move || {
        host.prompt(
            &session_id,
            &prompt,
            &context,
            &worker_cancel,
            &mut |update| tx.send(update).is_ok(),
        )
    });
    loop {
        tokio::select! {
            update = rx.recv() => {
                let Some(update) = update else { break };
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let chunk = match update {
                    ServerUpdate::Thought(text) => SessionUpdate::AgentThoughtChunk(ContentChunk::new(
                        ContentBlock::Text(TextContent::new(text)),
                    )),
                    ServerUpdate::Message(text) => SessionUpdate::AgentMessageChunk(ContentChunk::new(
                        ContentBlock::Text(TextContent::new(text)),
                    )),
                };
                conn.send_notification(SessionNotification::new(acp_session.clone(), chunk))?;
            }
            _ = tokio::time::sleep(std::time::Duration::from_millis(20)) => {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
            }
        }
    }
    if cancel.load(Ordering::Relaxed) {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), worker).await;
        return Ok(TurnStop::Cancelled);
    }
    let stop = worker
        .await
        .map_err(acp::Error::into_internal_error)?
        .map_err(|_| acp::Error::new(-32603, "prompt turn failed"))?;
    if cancel.load(Ordering::Relaxed) {
        Ok(TurnStop::Cancelled)
    } else {
        Ok(stop)
    }
}

fn prompt_text(blocks: &[ContentBlock]) -> String {
    let mut text = String::new();
    for block in blocks {
        if let ContentBlock::Text(part) = block {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&part.text);
        }
    }
    text
}

/// Test host used by the harness stub binary and unit tests.
#[doc(hidden)]
pub struct StubHost {
    project: PathBuf,
    sessions: Mutex<HashMap<String, PathBuf>>,
    next_id: AtomicU64,
}

impl StubHost {
    pub fn new(project: impl Into<PathBuf>) -> Self {
        Self {
            project: project.into(),
            sessions: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
        }
    }
}

impl ServerHost for StubHost {
    fn identity(&self) -> ServerIdentity {
        ServerIdentity {
            name: "memora".into(),
            title: "Memora".into(),
            version: env!("CARGO_PKG_VERSION").into(),
        }
    }

    fn initialize(&self) -> Result<()> {
        Ok(())
    }

    fn new_session(&self, cwd: &Path) -> Result<String> {
        let id = format!("stub-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let cwd = if cwd.as_os_str().is_empty() {
            self.project.clone()
        } else {
            cwd.to_path_buf()
        };
        self.sessions.lock().unwrap().insert(id.clone(), cwd);
        Ok(id)
    }

    fn recall_context(
        &self,
        session_id: &str,
        query: &str,
        cancel: &AtomicBool,
    ) -> Result<RecalledContext> {
        anyhow::ensure!(
            self.sessions.lock().unwrap().contains_key(session_id),
            "unknown session"
        );
        if cancel.load(Ordering::Relaxed) {
            return Ok(RecalledContext::default());
        }
        Ok(RecalledContext {
            text: format!("stub-context:{query}"),
        })
    }

    fn prompt(
        &self,
        session_id: &str,
        prompt: &str,
        context: &str,
        cancel: &AtomicBool,
        emit: &mut dyn FnMut(ServerUpdate) -> bool,
    ) -> Result<TurnStop> {
        anyhow::ensure!(
            self.sessions.lock().unwrap().contains_key(session_id),
            "unknown session"
        );
        let _ = context;
        if prompt == "hold" || prompt == "stall" {
            while !cancel.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            return Ok(TurnStop::Cancelled);
        }
        if !emit(ServerUpdate::Message("echo:".into())) {
            return Ok(TurnStop::Cancelled);
        }
        if cancel.load(Ordering::Relaxed) {
            return Ok(TurnStop::Cancelled);
        }
        if !emit(ServerUpdate::Message(prompt.into())) {
            return Ok(TurnStop::Cancelled);
        }
        Ok(TurnStop::EndTurn)
    }

    fn cancel(&self, session_id: &str) {
        let _ = session_id;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::{
        Client,
        schema::v1::{
            CancelNotification, InitializeRequest, NewSessionRequest, PromptRequest, StopReason,
        },
    };

    #[test]
    fn prompt_text_keeps_plain_text_blocks() {
        let text = prompt_text(&[
            ContentBlock::Text(TextContent::new("hello")),
            ContentBlock::Text(TextContent::new("world")),
        ]);
        assert_eq!(text, "hello\nworld");
    }

    #[test]
    fn in_process_client_talks_to_the_host_agent() {
        let host = Arc::new(StubHost::new("."));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            Client
                .builder()
                .connect_with(agent(host), async |conn| {
                    let initialized = conn
                        .send_request(InitializeRequest::new(ProtocolVersion::V1))
                        .block_task()
                        .await?;
                    assert_eq!(initialized.protocol_version, ProtocolVersion::V1);
                    assert_eq!(
                        initialized
                            .agent_info
                            .as_ref()
                            .map(|info| info.name.as_str()),
                        Some("memora")
                    );
                    let session = conn
                        .send_request(NewSessionRequest::new(PathBuf::from(".")))
                        .block_task()
                        .await?;
                    let reply = conn
                        .send_request(PromptRequest::new(
                            session.session_id,
                            vec![ContentBlock::Text(TextContent::new("hello"))],
                        ))
                        .block_task()
                        .await?;
                    assert_eq!(reply.stop_reason, StopReason::EndTurn);
                    Ok(())
                })
                .await
                .unwrap();
        });
    }

    #[test]
    fn stub_host_cancels_a_held_turn() {
        let host = StubHost::new(".");
        let session = host.new_session(Path::new(".")).unwrap();
        let cancel = AtomicBool::new(true);
        let stop = host
            .prompt(&session, "hold", "", &cancel, &mut |_| true)
            .unwrap();
        assert_eq!(stop, TurnStop::Cancelled);
    }

    struct DelayedCancelHost {
        inner: StubHost,
        seen: Mutex<Vec<(String, bool)>>,
    }

    impl ServerHost for DelayedCancelHost {
        fn identity(&self) -> ServerIdentity {
            self.inner.identity()
        }

        fn initialize(&self) -> Result<()> {
            self.inner.initialize()
        }

        fn new_session(&self, cwd: &Path) -> Result<String> {
            self.inner.new_session(cwd)
        }

        fn recall_context(
            &self,
            session_id: &str,
            query: &str,
            cancel: &AtomicBool,
        ) -> Result<RecalledContext> {
            self.inner.recall_context(session_id, query, cancel)
        }

        fn prompt(
            &self,
            session_id: &str,
            prompt: &str,
            context: &str,
            cancel: &AtomicBool,
            emit: &mut dyn FnMut(ServerUpdate) -> bool,
        ) -> Result<TurnStop> {
            if prompt == "linger" {
                std::thread::sleep(std::time::Duration::from_millis(350));
                let cancelled = cancel.load(Ordering::Relaxed);
                self.seen
                    .lock()
                    .unwrap()
                    .push((prompt.to_string(), cancelled));
                if cancelled {
                    return Ok(TurnStop::Cancelled);
                }
                let _ = emit(ServerUpdate::Message("resurrected".into()));
                return Ok(TurnStop::EndTurn);
            }
            self.inner.prompt(session_id, prompt, context, cancel, emit)
        }

        fn cancel(&self, session_id: &str) {
            self.inner.cancel(session_id);
        }
    }

    #[test]
    fn cancelled_turn_token_stays_set_after_the_next_prompt() {
        let host = Arc::new(DelayedCancelHost {
            inner: StubHost::new("."),
            seen: Mutex::new(Vec::new()),
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let host_for_client = host.clone();
            Client
                .builder()
                .connect_with(agent(host_for_client), async |conn| {
                    conn.send_request(InitializeRequest::new(ProtocolVersion::V1))
                        .block_task()
                        .await?;
                    let session = conn
                        .send_request(NewSessionRequest::new(PathBuf::from(".")))
                        .block_task()
                        .await?;
                    let first = conn.send_request(PromptRequest::new(
                        session.session_id.clone(),
                        vec![ContentBlock::Text(TextContent::new("linger"))],
                    ));
                    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                    conn.send_notification(CancelNotification::new(session.session_id.clone()))?;
                    let cancelled = first.block_task().await?;
                    assert_eq!(cancelled.stop_reason, StopReason::Cancelled);
                    let second = conn
                        .send_request(PromptRequest::new(
                            session.session_id,
                            vec![ContentBlock::Text(TextContent::new("hello"))],
                        ))
                        .block_task()
                        .await?;
                    assert_eq!(second.stop_reason, StopReason::EndTurn);
                    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                    Ok(())
                })
                .await
                .unwrap();
        });
        let seen = host.seen.lock().unwrap().clone();
        assert_eq!(seen, vec![("linger".into(), true)], "{seen:?}");
    }
}
