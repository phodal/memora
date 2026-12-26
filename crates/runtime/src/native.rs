//! Native panels share the scoped attachment policy and ACP transport with the browser.
//! A native conversation never inherits a user's external CLI credentials or workspace.
pub use super::context::Scope;
use super::{
    agents::{self, Provider},
    chat::Chat,
    library::Library,
};
use anyhow::{Context, Result};
pub use memora_harness::chat::{Attachment, Retrieval};
use std::{
    path::Path,
    sync::mpsc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub struct Session {
    chat: Chat,
    provider: Provider,
}
pub enum Update {
    Connected(String),
    Sources(Attachment),
    Delta(String),
}
pub enum Request {
    Ask {
        question: String,
        scope: Scope,
        reference: Option<i64>,
        options: Option<Retrieval>,
    },
    Stop,
}
pub fn agents() -> Vec<(String, String)> {
    agents::discover()
        .into_iter()
        .filter(|p| !p.external)
        .map(|p| (p.id, p.name))
        .collect()
}
fn load(db: &Path) -> Result<Library> {
    let read =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    Library::new(read, Default::default(), None)
}

pub fn preview(
    db: &Path,
    project: i64,
    question: &str,
    scope: Scope,
    reference: Option<i64>,
    options: Option<&Retrieval>,
) -> Result<Attachment> {
    let _foreground = super::indexing::foreground();
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    load(db)?.chat_context(project, scope, question, reference, options, now)
}

impl Session {
    pub fn open(agent: &str) -> Result<Self> {
        let provider = agents::discover()
            .into_iter()
            .find(|p| p.id == agent && !p.external)
            .context("请使用本机 Agent")?;
        Ok(Self {
            chat: Chat::default(),
            provider,
        })
    }
    pub fn serve(
        &mut self,
        db: &Path,
        project: i64,
        requests: mpsc::Receiver<Request>,
        mut update: impl FnMut(Result<Option<Update>>),
    ) {
        while let Ok(cmd) = requests.recv() {
            let Request::Ask {
                question,
                scope,
                reference,
                options,
            } = cmd
            else {
                continue;
            };
            let result = (|| -> Result<()> {
                let attachment =
                    preview(db, project, &question, scope, reference, options.as_ref())?;
                let mut receipt = Some(attachment.clone());
                self.chat.ask(
                    std::env::temp_dir(),
                    question,
                    attachment,
                    self.provider.clone(),
                    crate::local_host::MemoryHost::from_settings(
                        memora_memory::models::Settings::read(&load(db)?.db)?,
                    ),
                    Some(Box::new(super::indexing::foreground())),
                )?;
                let mut sent = 0;
                let mut connected = false;
                loop {
                    {
                        let state = self.chat.state.lock().unwrap();
                        if !connected && let Some(name) = &state.connected {
                            update(Ok(Some(Update::Connected(name.clone()))));
                            connected = true;
                        }
                        if let Some(turn) = state.messages.last()
                            && turn.answer.len() > sent
                        {
                            if let Some(attachment) = receipt.take() {
                                update(Ok(Some(Update::Sources(attachment))));
                            }
                            update(Ok(Some(Update::Delta(turn.answer[sent..].to_string()))));
                            sent = turn.answer.len();
                        }
                        if !state.running {
                            if let Some(error) = state.error {
                                anyhow::bail!(error)
                            }
                            return Ok(());
                        }
                    }
                    match requests.recv_timeout(Duration::from_millis(45)) {
                        Ok(Request::Stop) => self.chat.stop(),
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            self.chat.stop();
                            return Ok(());
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Ok(Request::Ask { .. }) => anyhow::bail!("正在回答上一个问题"),
                    }
                }
            })();
            update(result.map(|_| None));
        }
    }
}
