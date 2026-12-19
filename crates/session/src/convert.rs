use crate::jsonl::parse_session;
use crate::model::{
    SCHEMA, SessionDocument, SessionHeader, SessionItem, SessionItemKind, SessionRole,
};
use crate::redact::{redact_json, redact_text};
use crate::{MAX_INPUT_BYTES, MAX_ITEMS, MAX_LINE_BYTES};
use anyhow::{Context as _, Result, bail, ensure};
use serde_json::Value;
use std::fs;
use std::path::Path;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Provider {
    Auto,
    Universal,
    Claude,
    Codex,
    Cursor,
    Pi,
    Omnigent,
    Orca,
}

impl Provider {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "auto" => Ok(Self::Auto),
            "universal" | "memora" => Ok(Self::Universal),
            "claude" | "claude-code" | "claude_code" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            "cursor" => Ok(Self::Cursor),
            "pi" => Ok(Self::Pi),
            "omnigent" => Ok(Self::Omnigent),
            "orca" => Ok(Self::Orca),
            _ => bail!("unknown session provider: {value}"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Universal => "universal",
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Cursor => "cursor",
            Self::Pi => "pi",
            Self::Omnigent => "omnigent",
            Self::Orca => "orca",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ConvertOptions {
    pub provider: Option<Provider>,
    pub native_session_id: Option<String>,
    pub portable: bool,
}

#[derive(Clone, Debug)]
pub struct ConvertReport {
    pub provider: Provider,
    pub session: SessionDocument,
    pub warnings: Vec<String>,
}

pub fn convert_path(path: &Path, options: &ConvertOptions) -> Result<ConvertReport> {
    let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
    convert_bytes(&bytes, options)
}

pub fn convert_text(text: &str, options: &ConvertOptions) -> Result<ConvertReport> {
    convert_bytes(text.as_bytes(), options)
}

pub fn convert_bytes(bytes: &[u8], options: &ConvertOptions) -> Result<ConvertReport> {
    ensure!(
        bytes.len() <= MAX_INPUT_BYTES,
        "session input exceeds byte limit"
    );
    ensure!(!bytes.contains(&0), "session input contains NUL");
    let text = std::str::from_utf8(bytes).context("session input is not UTF-8")?;
    let provider = match options.provider.unwrap_or(Provider::Auto) {
        Provider::Auto => detect_provider(text)?,
        other => other,
    };
    let mut report = match provider {
        Provider::Universal => convert_universal(text)?,
        Provider::Claude => convert_claude(text, options)?,
        Provider::Codex => convert_codex(text, options)?,
        Provider::Cursor => convert_cursor(text, options)?,
        Provider::Pi => convert_pi(text, options)?,
        Provider::Omnigent => convert_omnigent(text, options)?,
        Provider::Orca => convert_orca(text, options)?,
        Provider::Auto => unreachable!(),
    };
    finalize(&mut report, options);
    Ok(report)
}

pub fn detect_provider(text: &str) -> Result<Provider> {
    for line in text.lines().filter(|line| !line.trim().is_empty()).take(24) {
        ensure!(line.len() <= MAX_LINE_BYTES, "session line is too large");
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if value.get("schema").and_then(Value::as_str) == Some(SCHEMA) {
            return Ok(Provider::Universal);
        }
        if value.get("record_type").is_some() {
            return Ok(Provider::Omnigent);
        }
        if value
            .get("kind")
            .and_then(Value::as_str)
            .is_some_and(|kind| matches!(kind, "frame" | "dispatch" | "meta"))
        {
            return Ok(Provider::Orca);
        }
        match value.get("type").and_then(Value::as_str) {
            Some("session_meta" | "response_item" | "event_msg" | "turn_context") => {
                return Ok(Provider::Codex);
            }
            Some("session") => return Ok(Provider::Pi),
            Some("user" | "assistant" | "system") if value.get("message").is_some() => {
                if value.get("cwd").is_some() || value.get("uuid").is_some() {
                    return Ok(Provider::Claude);
                }
                return Ok(Provider::Cursor);
            }
            _ => {}
        }
        if value.get("message").is_some() && value.get("role").is_some() {
            return Ok(Provider::Cursor);
        }
        if value.get("type").and_then(Value::as_str) == Some("message")
            && value.get("message").is_some()
        {
            return Ok(Provider::Pi);
        }
    }
    bail!("could not detect session provider")
}

fn convert_universal(text: &str) -> Result<ConvertReport> {
    let session = parse_session(text.as_bytes())?;
    Ok(ConvertReport {
        provider: Provider::Universal,
        warnings: session.header.warnings.clone(),
        session,
    })
}

fn convert_claude(text: &str, options: &ConvertOptions) -> Result<ConvertReport> {
    let mut builder = Builder::new("claude", "claude-code", text, options);
    for value in records(text)? {
        if value.get("isSidechain") == Some(&Value::Bool(true)) {
            continue;
        }
        if let Some(cwd) = value.get("cwd").and_then(Value::as_str) {
            builder.cwd(cwd);
        }
        if builder.header.native_session_id.is_none() {
            builder.header.native_session_id = value
                .get("sessionId")
                .or_else(|| value.get("session_id"))
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
        if builder.header.title.is_none() {
            builder.header.title = value
                .get("customTitle")
                .or_else(|| value.get("aiTitle"))
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
        let ty = value.get("type").and_then(Value::as_str).unwrap_or("");
        if !matches!(ty, "user" | "assistant") {
            continue;
        }
        let body = value.get("message").unwrap_or(&value);
        let timestamp = value
            .get("timestamp")
            .and_then(Value::as_str)
            .map(str::to_owned);
        ingest_message_body(&mut builder, body, timestamp, ty == "user");
    }
    builder.finish(Provider::Claude)
}

fn convert_codex(text: &str, options: &ConvertOptions) -> Result<ConvertReport> {
    let mut builder = Builder::new("codex", "codex", text, options);
    let mut saw_response_message = false;
    let mut pending_events = Vec::new();
    for value in records(text)? {
        let ty = value.get("type").and_then(Value::as_str).unwrap_or("");
        let payload = value.get("payload").unwrap_or(&value);
        let timestamp = value
            .get("timestamp")
            .and_then(Value::as_str)
            .map(str::to_owned);
        match ty {
            "session_meta" => {
                if let Some(cwd) = payload.get("cwd").and_then(Value::as_str) {
                    builder.cwd(cwd);
                }
                if builder.header.native_session_id.is_none() {
                    builder.header.native_session_id =
                        payload.get("id").and_then(Value::as_str).map(str::to_owned);
                }
            }
            "turn_context" => {
                if let Some(cwd) = payload.get("cwd").and_then(Value::as_str) {
                    builder.cwd(cwd);
                }
                if builder.header.model.is_none() {
                    builder.header.model = payload
                        .get("model")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                }
            }
            "response_item" => {
                let pty = payload.get("type").and_then(Value::as_str).unwrap_or("");
                match pty {
                    "message" => {
                        saw_response_message = true;
                        ingest_message_body(
                            &mut builder,
                            payload,
                            timestamp,
                            payload.get("role").and_then(Value::as_str) == Some("user"),
                        );
                    }
                    "function_call" | "custom_tool_call" => {
                        builder.tool_call(
                            payload
                                .get("call_id")
                                .or_else(|| payload.get("id"))
                                .and_then(Value::as_str)
                                .unwrap_or(""),
                            payload
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("tool"),
                            payload
                                .get("arguments")
                                .or_else(|| payload.get("input"))
                                .cloned()
                                .unwrap_or(Value::Null),
                            timestamp,
                        );
                    }
                    "function_call_output" | "custom_tool_call_output" => {
                        builder.tool_result(
                            payload.get("call_id").and_then(Value::as_str).unwrap_or(""),
                            text_from_content(payload.get("output").unwrap_or(&Value::Null)),
                            timestamp,
                        );
                    }
                    "reasoning" => {
                        if let Some(text) = payload.get("text").and_then(Value::as_str) {
                            builder.reasoning(text, timestamp);
                        }
                    }
                    _ => {}
                }
            }
            "event_msg" => pending_events.push((payload.clone(), timestamp)),
            "compacted" => {
                if let Some(text) = payload
                    .get("message")
                    .or_else(|| payload.get("text"))
                    .and_then(Value::as_str)
                {
                    builder.compaction(text);
                }
            }
            _ => {}
        }
    }
    if !saw_response_message {
        for (payload, timestamp) in pending_events {
            if payload.get("type").and_then(Value::as_str) != Some("item_completed") {
                continue;
            }
            let item = payload.get("item").unwrap_or(&payload);
            match item.get("type").and_then(Value::as_str) {
                Some("UserMessage") => builder.message(
                    SessionRole::User,
                    text_from_content(item.get("content").unwrap_or(&Value::Null)),
                    timestamp,
                ),
                Some("AgentMessage") => builder.message(
                    SessionRole::Assistant,
                    text_from_content(item.get("content").unwrap_or(&Value::Null)),
                    timestamp,
                ),
                _ => {}
            }
        }
    }
    builder.finish(Provider::Codex)
}

fn convert_cursor(text: &str, options: &ConvertOptions) -> Result<ConvertReport> {
    let mut builder = Builder::new("cursor", "cursor", text, options);
    for value in records(text)? {
        let body = value.get("message").unwrap_or(&value);
        let role = body
            .get("role")
            .or_else(|| value.get("role"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if !matches!(role, "user" | "assistant" | "tool" | "system") {
            continue;
        }
        ingest_message_body(
            &mut builder,
            body,
            value
                .get("timestamp")
                .and_then(Value::as_str)
                .map(str::to_owned),
            role == "user",
        );
    }
    builder.finish(Provider::Cursor)
}

fn convert_pi(text: &str, options: &ConvertOptions) -> Result<ConvertReport> {
    let mut builder = Builder::new("pi", "pi", text, options);
    for value in records(text)? {
        let ty = value.get("type").and_then(Value::as_str).unwrap_or("");
        if ty == "session" {
            if let Some(cwd) = value.get("cwd").and_then(Value::as_str) {
                builder.cwd(cwd);
            }
            if builder.header.native_session_id.is_none() {
                builder.header.native_session_id =
                    value.get("id").and_then(Value::as_str).map(str::to_owned);
            }
            continue;
        }
        if ty != "message" {
            continue;
        }
        let body = value.get("message").unwrap_or(&value);
        ingest_message_body(
            &mut builder,
            body,
            value
                .get("timestamp")
                .and_then(Value::as_str)
                .map(str::to_owned),
            body.get("role").and_then(Value::as_str) == Some("user"),
        );
    }
    builder.finish(Provider::Pi)
}

fn convert_omnigent(text: &str, options: &ConvertOptions) -> Result<ConvertReport> {
    let mut builder = Builder::new("omnigent", "omnigent", text, options);
    for value in records(text)? {
        if value.get("record_type").and_then(Value::as_str) == Some("session_meta") {
            builder.header.title = value
                .get("title")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if let Some(harness) = value.get("harness").and_then(Value::as_str) {
                builder.header.product = Some(harness.to_string());
            }
            if builder.header.native_session_id.is_none() {
                builder.header.native_session_id = value
                    .get("session_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
            continue;
        }
        let item = if value.get("record_type").and_then(Value::as_str) == Some("item") {
            value.clone()
        } else if value.get("type").is_some() && value.get("data").is_some() {
            let mut merged = value.get("data").cloned().unwrap_or(Value::Null);
            if let Some(obj) = merged.as_object_mut() {
                obj.insert(
                    "type".into(),
                    value.get("type").cloned().unwrap_or(Value::Null),
                );
                obj.insert("id".into(), value.get("id").cloned().unwrap_or(Value::Null));
            }
            merged
        } else {
            value
        };
        match item.get("type").and_then(Value::as_str) {
            Some("function_call") => builder.tool_call(
                item.get("call_id").and_then(Value::as_str).unwrap_or(""),
                item.get("name").and_then(Value::as_str).unwrap_or("tool"),
                item.get("arguments")
                    .cloned()
                    .or_else(|| item.get("input").cloned())
                    .unwrap_or(Value::Null),
                None,
            ),
            Some("function_call_output") => builder.tool_result(
                item.get("call_id").and_then(Value::as_str).unwrap_or(""),
                item.get("output")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                None,
            ),
            Some("message") | None => {
                let role = item
                    .get("role")
                    .and_then(Value::as_str)
                    .unwrap_or("assistant");
                builder.message(
                    parse_role(role),
                    text_from_content(item.get("content").unwrap_or(&Value::Null)),
                    None,
                );
            }
            _ => {}
        }
    }
    builder.finish(Provider::Omnigent)
}

fn convert_orca(text: &str, options: &ConvertOptions) -> Result<ConvertReport> {
    let mut builder = Builder::new("orca", "orca", text, options);
    for value in records(text)? {
        if value.get("kind").and_then(Value::as_str) == Some("meta") {
            builder.header.native_session_id = value
                .get("providerSessionId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            continue;
        }
        if value.get("kind").and_then(Value::as_str) == Some("dispatch") {
            if let Some(text) = value.get("text").and_then(Value::as_str) {
                builder.message(SessionRole::User, text.to_string(), None);
            }
            continue;
        }
        if value.get("kind").and_then(Value::as_str) == Some("frame") {
            let frame = value.get("frame").unwrap_or(&value);
            ingest_orca_frame(&mut builder, frame);
            continue;
        }
        if value.get("role").is_some() {
            ingest_message_body(&mut builder, &value, None, false);
        }
    }
    builder.finish(Provider::Orca)
}

fn ingest_orca_frame(builder: &mut Builder, frame: &Value) {
    let ty = frame.get("type").and_then(Value::as_str).unwrap_or("");
    if ty == "assistant" || ty == "user" {
        let body = frame.get("message").unwrap_or(frame);
        ingest_message_body(builder, body, None, ty == "user");
        return;
    }
    if let Some(text) = frame.get("result").and_then(Value::as_str) {
        builder.message(SessionRole::Assistant, text.to_string(), None);
    }
}

fn ingest_message_body(
    builder: &mut Builder,
    body: &Value,
    timestamp: Option<String>,
    default_user: bool,
) {
    let role = body
        .get("role")
        .and_then(Value::as_str)
        .map(parse_role)
        .unwrap_or(if default_user {
            SessionRole::User
        } else {
            SessionRole::Assistant
        });
    let content = body.get("content").unwrap_or(body);
    if let Some(text) = content.as_str() {
        builder.message(role, text.to_string(), timestamp);
        return;
    }
    let Some(blocks) = content.as_array() else {
        let text = text_from_content(content);
        if !text.is_empty() {
            builder.message(role, text, timestamp);
        }
        return;
    };
    let mut texts = Vec::new();
    for block in blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("tool_use" | "tool-call") => {
                if !texts.is_empty() {
                    builder.message(role, texts.join("\n"), timestamp.clone());
                    texts.clear();
                }
                builder.tool_call(
                    block
                        .get("id")
                        .or_else(|| block.get("callId"))
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                    block.get("name").and_then(Value::as_str).unwrap_or("tool"),
                    block.get("input").cloned().unwrap_or(Value::Null),
                    timestamp.clone(),
                );
            }
            Some("tool_result" | "tool-result") => {
                if !texts.is_empty() {
                    builder.message(role, texts.join("\n"), timestamp.clone());
                    texts.clear();
                }
                builder.tool_result(
                    block
                        .get("tool_use_id")
                        .or_else(|| block.get("callId"))
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                    text_from_content(
                        block
                            .get("content")
                            .or_else(|| block.get("output"))
                            .unwrap_or(&Value::Null),
                    ),
                    timestamp.clone(),
                );
            }
            Some("thinking" | "reasoning") => {
                if let Some(text) = block
                    .get("text")
                    .or_else(|| block.get("thinking"))
                    .and_then(Value::as_str)
                {
                    builder.reasoning(text, timestamp.clone());
                }
            }
            _ => {
                let text = text_from_content(block);
                if !text.is_empty() {
                    texts.push(text);
                }
            }
        }
    }
    if !texts.is_empty() {
        builder.message(role, texts.join("\n"), timestamp);
    }
}

fn records(text: &str) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        ensure!(
            line.len() <= MAX_LINE_BYTES,
            "session line {} is too large",
            index + 1
        );
        match serde_json::from_str::<Value>(line) {
            Ok(value) => out.push(value),
            Err(_) => continue,
        }
        ensure!(out.len() <= MAX_ITEMS * 4, "session exceeds record limit");
    }
    Ok(out)
}

fn text_from_content(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(text_from_content)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(map) => map
            .get("text")
            .or_else(|| map.get("output"))
            .or_else(|| map.get("content"))
            .map(text_from_content)
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn parse_role(role: &str) -> SessionRole {
    match role {
        "user" => SessionRole::User,
        "tool" => SessionRole::Tool,
        "system" => SessionRole::System,
        _ => SessionRole::Assistant,
    }
}

fn finalize(report: &mut ConvertReport, options: &ConvertOptions) {
    if options.portable {
        report.session.header.workspace.cwd = None;
    }
    if report.session.header.title.is_none() {
        report.session.header.title = report
            .session
            .items
            .iter()
            .find(|item| item.role == SessionRole::User)
            .and_then(|item| item.text.clone())
            .map(|text| text.chars().take(80).collect());
    }
    report.warnings = report.session.header.warnings.clone();
}

struct Builder {
    header: SessionHeader,
    items: Vec<SessionItem>,
}

impl Builder {
    fn new(provider: &str, product: &str, source: &str, options: &ConvertOptions) -> Self {
        let mut header = SessionHeader::new(session_id(provider, source), provider);
        header.product = Some(product.into());
        header.native_session_id = options.native_session_id.clone();
        Self {
            header,
            items: Vec::new(),
        }
    }

    fn cwd(&mut self, cwd: &str) {
        if self.header.workspace.cwd.is_none() {
            self.header.workspace.cwd = Some(cwd.to_string());
        }
    }

    fn message(&mut self, role: SessionRole, text: String, timestamp: Option<String>) {
        if text.trim().is_empty() {
            return;
        }
        let (text, redacted) = redact_text(&text);
        if redacted {
            self.warn("redacted_secret");
        }
        let mut item = SessionItem::message(self.next_seq(), role, text);
        item.timestamp = timestamp;
        self.push(item);
    }

    fn tool_call(&mut self, call_id: &str, name: &str, input: Value, timestamp: Option<String>) {
        let input = match input {
            Value::String(text) => serde_json::from_str(&text).unwrap_or(Value::String(text)),
            other => other,
        };
        let (input, redacted) = redact_json(&input);
        if redacted {
            self.warn("redacted_secret");
        }
        let seq = self.next_seq();
        self.push(SessionItem {
            schema: SCHEMA.into(),
            record: "item".into(),
            id: format!("itm_{seq}"),
            seq,
            kind: SessionItemKind::ToolCall,
            role: SessionRole::Assistant,
            text: None,
            call_id: Some(call_id.to_string()),
            name: Some(name.to_string()),
            input: Some(input),
            is_error: None,
            timestamp,
            model: None,
        });
    }

    fn tool_result(&mut self, call_id: &str, text: String, timestamp: Option<String>) {
        let (text, redacted) = redact_text(&text);
        if redacted {
            self.warn("redacted_secret");
        }
        let seq = self.next_seq();
        self.push(SessionItem {
            schema: SCHEMA.into(),
            record: "item".into(),
            id: format!("itm_{seq}"),
            seq,
            kind: SessionItemKind::ToolResult,
            role: SessionRole::Tool,
            text: Some(text),
            call_id: Some(call_id.to_string()),
            name: None,
            input: None,
            is_error: None,
            timestamp,
            model: None,
        });
    }

    fn reasoning(&mut self, text: &str, timestamp: Option<String>) {
        let (text, redacted) = redact_text(text);
        if redacted {
            self.warn("redacted_secret");
        }
        let seq = self.next_seq();
        self.push(SessionItem {
            schema: SCHEMA.into(),
            record: "item".into(),
            id: format!("itm_{seq}"),
            seq,
            kind: SessionItemKind::Reasoning,
            role: SessionRole::Assistant,
            text: Some(text),
            call_id: None,
            name: None,
            input: None,
            is_error: None,
            timestamp,
            model: None,
        });
    }

    fn compaction(&mut self, text: &str) {
        let (text, _) = redact_text(text);
        let seq = self.next_seq();
        self.push(SessionItem {
            schema: SCHEMA.into(),
            record: "item".into(),
            id: format!("itm_{seq}"),
            seq,
            kind: SessionItemKind::Compaction,
            role: SessionRole::System,
            text: Some(text),
            call_id: None,
            name: None,
            input: None,
            is_error: None,
            timestamp: None,
            model: None,
        });
    }

    fn warn(&mut self, warning: &str) {
        if !self.header.warnings.iter().any(|item| item == warning) {
            self.header.warnings.push(warning.into());
        }
    }

    fn next_seq(&self) -> u32 {
        (self.items.len() as u32) + 1
    }

    fn push(&mut self, item: SessionItem) {
        if self.items.len() < MAX_ITEMS {
            self.items.push(item);
        } else {
            self.warn("truncated_items");
        }
    }

    fn finish(self, provider: Provider) -> Result<ConvertReport> {
        ensure!(
            !self.items.is_empty(),
            "session contains no convertible items"
        );
        Ok(ConvertReport {
            provider,
            warnings: self.header.warnings.clone(),
            session: SessionDocument {
                header: self.header,
                items: self.items,
            },
        })
    }
}

fn session_id(provider: &str, source: &str) -> String {
    format!(
        "ses_{}",
        &blake3::hash(format!("{provider}\n{source}").as_bytes()).to_hex()[..16]
    )
}
