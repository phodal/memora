use crate::model::{SCHEMA, SessionDocument, SessionHeader, SessionItem};
use crate::{MAX_INPUT_BYTES, MAX_ITEMS, MAX_LINE_BYTES};
use anyhow::{Context as _, Result, ensure};
use std::fs;
use std::path::Path;

pub fn write_session(path: &Path, session: &SessionDocument) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, encode_session(session)?)?;
    Ok(())
}

pub fn encode_session(session: &SessionDocument) -> Result<String> {
    let mut out = String::new();
    out.push_str(&serde_json::to_string(&session.header)?);
    out.push('\n');
    for item in &session.items {
        out.push_str(&serde_json::to_string(item)?);
        out.push('\n');
    }
    Ok(out)
}

pub fn read_session(path: &Path) -> Result<SessionDocument> {
    let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
    parse_session(&bytes)
}

pub fn parse_session(bytes: &[u8]) -> Result<SessionDocument> {
    ensure!(
        bytes.len() <= MAX_INPUT_BYTES,
        "session JSONL exceeds byte limit"
    );
    ensure!(!bytes.contains(&0), "session JSONL contains NUL");
    let text = std::str::from_utf8(bytes).context("session JSONL is not UTF-8")?;
    let mut header = None;
    let mut items = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        ensure!(
            line.len() <= MAX_LINE_BYTES,
            "session line {} is too large",
            index + 1
        );
        let value: serde_json::Value = serde_json::from_str(line)
            .with_context(|| format!("session line {} is not JSON", index + 1))?;
        let record = value.get("record").and_then(|v| v.as_str()).unwrap_or("");
        if header.is_none() {
            ensure!(
                record == "session",
                "universal session must start with a session record"
            );
            let parsed: SessionHeader = serde_json::from_value(value)?;
            ensure!(parsed.schema == SCHEMA, "unsupported session schema");
            header = Some(parsed);
            continue;
        }
        ensure!(
            record == "item",
            "universal session items must use record=item"
        );
        ensure!(items.len() < MAX_ITEMS, "session exceeds item limit");
        let item: SessionItem = serde_json::from_value(value)?;
        ensure!(item.schema == SCHEMA, "unsupported session item schema");
        items.push(item);
    }
    Ok(SessionDocument {
        header: header.context("universal session is missing a header")?,
        items,
    })
}
