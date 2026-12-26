//! Project-bound occurrence windows. No source files are opened at read time.
use anyhow::{Context as _, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::path::Path;

#[derive(Serialize, Debug)]
pub struct SessionMessage {
    pub occurrence: i64,
    pub id: i64,
    pub role: String,
    pub content: String,
    pub event_time: Option<String>,
    pub number: usize,
}
#[derive(Serialize, Debug)]
pub struct SessionWindow {
    pub agent: String,
    pub session: String,
    pub total: usize,
    pub matched: usize,
    pub messages: Vec<SessionMessage>,
    /// Disjoint final messages let a reviewer spot later corrections.
    pub closing: Vec<SessionMessage>,
}

pub fn session_name(agent: &str, path: &str, position: &str) -> String {
    if agent == "opencode" {
        position
            .split_once(':')
            .map_or(position, |p| p.0)
            .to_string()
    } else {
        Path::new(path)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}

/// JSONL offsets are numeric. OpenCode stores many sessions in one database
/// and must be partitioned by session ID before ordering by part timestamp.
pub fn session_window(
    db: &Connection,
    project: &str,
    occurrence: i64,
    before: usize,
    after: usize,
) -> Result<SessionWindow> {
    ensure!(
        before <= 32 && after <= 32,
        "window must be at most 32 messages per side"
    );
    let (agent, path, position): (String, String, String) = db
        .query_row(
            "SELECT agent,path,position FROM source_messages WHERE project=? AND occurrence=?",
            params![project, occurrence],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .context("会话记录不可用，请重新搜索")?;
    let session = session_name(&agent, &path, &position);
    let mut stmt=db.prepare("WITH ordered AS (
            SELECT e.occurrence,e.id,e.role,e.event_time,e.content,
            row_number() OVER(ORDER BY CASE WHEN e.agent='opencode' THEN CAST(e.event_time AS INTEGER)
              ELSE CAST(substr(e.position,6) AS INTEGER) END,e.position,e.occurrence) AS n,
            count(*) OVER() AS total
            FROM source_messages e WHERE e.project=?1 AND e.agent=?2 AND e.path=?3
              AND (e.agent!='opencode' OR substr(e.position,1,instr(e.position,':')-1)=?4)
        ), target AS (SELECT n AS anchor FROM ordered WHERE occurrence=?5)
        SELECT o.occurrence,o.id,o.role,o.content,o.event_time,o.n,o.total,anchor
        FROM ordered o CROSS JOIN target
        WHERE o.n BETWEEN anchor-?6 AND anchor+?7 OR (o.n>anchor+?7 AND o.n>o.total-2) ORDER BY o.n")?;
    let mut rows = stmt.query(params![
        project,
        agent,
        path,
        session,
        occurrence,
        before as i64,
        after as i64
    ])?;
    let mut messages = Vec::new();
    let mut closing = Vec::new();
    let mut total = 0;
    while let Some(r) = rows.next()? {
        let msg = SessionMessage {
            occurrence: r.get(0)?,
            id: r.get(1)?,
            role: r.get(2)?,
            content: r.get(3)?,
            event_time: r.get(4)?,
            number: r.get::<_, i64>(5)? as usize,
        };
        total = r.get::<_, i64>(6)? as usize;
        if msg.number > r.get::<_, i64>(7)? as usize + after {
            closing.push(msg)
        } else {
            messages.push(msg)
        }
    }
    let matched = messages
        .iter()
        .position(|m| m.occurrence == occurrence)
        .context("会话记录已变更")?;
    Ok(SessionWindow {
        agent,
        session,
        total,
        matched,
        messages,
        closing,
    })
}
