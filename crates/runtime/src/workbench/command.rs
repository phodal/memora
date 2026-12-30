//! Stable JSON command contract for the workbench host.
//!
//! Keeping the wire enum separate from the stateful dispatcher makes the
//! workbench protocol reviewable without mixing it with job orchestration.

use crate::library::Filter;
use crate::{chat, chat_dock, connect, library, models};
use memora_memory::{Kind, Review, State};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Dock {
        dock: Option<chat_dock::ChatDock>,
        event: Option<chat_dock::ChatDockEvent>,
        wide: bool,
    },
    Chat {
        agent: Option<String>,
        action: chat::Action,
    },
    Feedback {
        id: i64,
        value: i32,
    },
    Pin {
        id: i64,
        pinned: bool,
    },
    Timeline,
    Projects,
    RecentProjects,
    SessionCatalog,
    SessionPatterns {
        #[serde(default)]
        verify: bool,
        #[serde(default)]
        semantic: bool,
        paths: Vec<String>,
    },
    SavedPatterns,
    GrantShared {
        grant: library::patterns::Grant,
    },
    UngrantShared {
        reference: String,
    },
    ConfirmPatternSource {
        #[serde(default)]
        verify: bool,
        #[serde(default)]
        semantic: bool,
        paths: Vec<String>,
        key: String,
        occurrence: i64,
    },
    ReviewPattern {
        #[serde(default)]
        verify: bool,
        #[serde(default)]
        semantic: bool,
        paths: Vec<String>,
        key: String,
        approve: bool,
        #[serde(default)]
        grouped: bool,
    },
    PatternMember {
        key: String,
        project: String,
        member: bool,
        revision: i64,
    },
    RevokePattern {
        key: String,
    },
    SessionRecords {
        paths: Vec<String>,
        search: String,
        offset: u32,
    },
    SaveProjectMemory {
        source: Option<(i64, i64)>,
        content: String,
        kind: Kind,
    },
    ImportSessions {
        paths: Vec<String>,
        snapshot: Option<std::collections::BTreeMap<String, String>>,
    },
    SessionProgress,
    DetachSessions {
        path: String,
    },
    Models {
        request: models::Action,
    },
    Connection {
        client: connect::Client,
        install: bool,
        #[serde(default)]
        hooks: bool,
    },
    SyncSettings {
        minutes: Option<i64>,
    },
    ModelStatus {
        settings: Option<Value>,
    },
    ScanAndOrganize,
    AutoSettings {
        enabled: bool,
    },
    #[serde(skip)]
    AutoOrganize,
    OpenFolder {
        path: String,
    },
    Browse {
        filter: Filter,
        search: String,
        offset: u32,
    },
    Scan,
    Brief,
    Revise {
        id: i64,
        content: String,
    },
    Adopt {
        ids: Vec<i64>,
    },
    Embed,
    Consolidate,
    Progress,
    CodeStatus {
        #[serde(default)]
        activate: bool,
    },
    CodeExamples,
    CodeSearch {
        query: String,
        limit: Option<usize>,
        #[serde(default)]
        lexical: bool,
        #[serde(default)]
        bilingual: bool,
    },
    CodeExpand {
        ticket: u64,
    },
    Inbox {
        state: Option<State>,
        kind: Option<Kind>,
        agent: Option<String>,
        search: String,
        offset: u32,
    },
    Sessions {
        search: String,
        agent: Option<String>,
        kind: Option<Kind>,
        offset: u32,
    },
    Detail {
        id: i64,
        occurrence: Option<i64>,
    },
    Review {
        id: i64,
        action: Review,
    },
    Suggest {
        ids: Vec<i64>,
        content: String,
        replaces: Option<i64>,
    },
    ProposeSource {
        id: i64,
    },
    TaskPreview {
        task: String,
        intent: String,
        budget: usize,
        sources: Vec<String>,
    },
    Distill {
        ids: Vec<i64>,
        content: String,
        kind: Kind,
    },
    Lab {
        task: String,
        budget: usize,
        #[serde(default)]
        trial: Vec<i64>,
    },
    KnowledgeBuild,
    KnowledgeQuery {
        query: String,
        #[serde(default)]
        include_candidates: bool,
        limit: Option<usize>,
    },
    KnowledgeInspect {
        id: String,
    },
    KnowledgePack {
        query: String,
        mode: Option<String>,
        budget: Option<usize>,
        #[serde(default)]
        include_candidates: bool,
    },
    KnowledgeReview {
        id: String,
        action: String,
    },
}
