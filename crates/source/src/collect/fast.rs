use super::{Format, Source};
use serde::Deserialize;

// Never trust length and mtime alone. Rewrites with restored timestamps
// change ctime, and atomic replacement changes the file identity.
#[cfg(unix)]
pub(super) fn stamp(src: &Source) -> Option<(u64, String)> {
    use std::os::unix::fs::MetadataExt;
    if src.format != Format::Session || src.path.extension()? != "jsonl" {
        return None;
    }
    let m = src.path.symlink_metadata().ok()?;
    if !m.is_file() || (m.ctime_nsec() == 0 && m.mtime_nsec() == 0) {
        return None;
    }
    Some((
        m.len(),
        format!(
            "{}:{}:{}:{}:{}:{}",
            m.dev(),
            m.ino(),
            m.ctime(),
            m.ctime_nsec(),
            m.mtime(),
            m.mtime_nsec()
        ),
    ))
}

#[cfg(not(unix))]
pub(super) fn stamp(_: &Source) -> Option<(u64, String)> {
    None
}

// Large tool outputs dominate transcript bytes. Inspect only discriminants.
// Unknown shapes and malformed input go through the normal parser.
#[derive(Deserialize)]
struct Envelope {
    r#type: Option<String>,
    payload: Option<Body>,
    message: Option<Body>,
}
#[derive(Deserialize)]
struct Body {
    r#type: Option<String>,
    content: Option<Vec<Block>>,
}
#[derive(Deserialize)]
struct Block {
    r#type: Option<String>,
}

pub(super) fn irrelevant(agent: &str, line: &[u8]) -> bool {
    if line.len() < 1024 || !matches!(agent, "codex" | "claude" | "qoder" | "cursor" | "pi") {
        return false;
    }
    let Ok(text) = std::str::from_utf8(line) else {
        return false;
    };
    let Ok(row) = serde_json::from_str::<Envelope>(text) else {
        return false;
    };
    let body = match (agent, row.r#type.as_deref()) {
        ("codex", Some("session_meta" | "turn_context")) | ("pi", Some("session")) => return false,
        ("codex", Some("response_item")) => row
            .payload
            .filter(|p| p.r#type.as_deref() == Some("message")),
        ("codex", _) => None,
        _ => row.message,
    };
    !body.and_then(|b| b.content).is_some_and(|blocks| {
        blocks.iter().any(|b| {
            matches!(
                b.r#type.as_deref(),
                Some("text" | "input_text" | "output_text")
            )
        })
    })
}
