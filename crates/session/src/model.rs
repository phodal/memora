use serde::{Deserialize, Serialize};

pub const SCHEMA: &str = "memora.session/v1";

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct WorkspaceRef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SessionHeader {
    pub schema: String,
    pub record: String,
    pub id: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub workspace: WorkspaceRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionItemKind {
    Message,
    ToolCall,
    ToolResult,
    Reasoning,
    Compaction,
    System,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionRole {
    User,
    Assistant,
    Tool,
    System,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct SessionItem {
    pub schema: String,
    pub record: String,
    pub id: String,
    pub seq: u32,
    pub kind: SessionItemKind,
    pub role: SessionRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SessionDocument {
    pub header: SessionHeader,
    pub items: Vec<SessionItem>,
}

impl SessionHeader {
    pub fn new(id: impl Into<String>, provider: impl Into<String>) -> Self {
        Self {
            schema: SCHEMA.into(),
            record: "session".into(),
            id: id.into(),
            provider: provider.into(),
            native_session_id: None,
            product: None,
            title: None,
            workspace: WorkspaceRef::default(),
            model: None,
            warnings: Vec::new(),
        }
    }
}

impl SessionItem {
    pub fn message(seq: u32, role: SessionRole, text: impl Into<String>) -> Self {
        Self {
            schema: SCHEMA.into(),
            record: "item".into(),
            id: format!("itm_{seq}"),
            seq,
            kind: SessionItemKind::Message,
            role,
            text: Some(text.into()),
            call_id: None,
            name: None,
            input: None,
            is_error: None,
            timestamp: None,
            model: None,
        }
    }
}
