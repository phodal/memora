//! Stateful workbench orchestration: review commands, jobs, chat, models, and indexing.
use crate::{
    agents, chat, chat_dock, connect, context, indexing,
    library::{self, Filter, Library},
    models,
};
use anyhow::Context as _;
use anyhow::{Result, ensure};
use memora_context::{ContextEngine, ContextRequest};
use memora_memory::store::{SCOPED, memory, name};
use memora_memory::{Kind, MemoryStore, Review, State, query};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::{collections::HashMap, path::PathBuf};

fn search_scores(
    db: &rusqlite::Connection,
    project: &str,
    task: &str,
    now: i64,
    mixed: bool,
) -> (&'static str, Option<HashMap<i64, f32>>) {
    if task.trim().is_empty() {
        return ("", Some(HashMap::new()));
    }
    let scores = memora_memory::embedding::scores(db, project, task, now, mixed);
    let metric = match &scores {
        Ok(s) if !s.is_empty() => "混合检索",
        Ok(_) => "词项检索",
        Err(_) => "向量服务离线 · 词项检索",
    };
    (metric, scores.ok())
}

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
    Dependencies {
        id: i64,
        confirm: Option<String>,
        #[serde(default)]
        select: Vec<String>,
        #[serde(default)]
        remove: Vec<String>,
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
#[derive(Serialize)]
struct Entry {
    #[serde(flatten)]
    item: memora_memory::Memory,
    agents: Vec<String>,
    event_time: Option<String>,
    summary: bool,
    imported: bool,
}

pub(crate) fn handle(store: &mut MemoryStore, command: Command, now: i64) -> Result<Value> {
    Ok(match command {
        Command::Feedback { id, value } => {
            ensure!(
                (-1..=1).contains(&value) && store.owned_memory(id, now)?.state == State::Active,
                "只可评价已采纳的记忆"
            );
            store.connection().execute("INSERT INTO recall_hint(memory_id,feedback) VALUES(?,?) ON CONFLICT(memory_id) DO UPDATE SET feedback=excluded.feedback",params![id,value])?;
            json!({})
        }
        Command::Pin { id, pinned } => {
            let m = store.owned_memory(id, now)?;
            ensure!(!pinned || m.state == State::Active, "只可收藏已采纳的记忆");
            store.connection().execute(
                if pinned {
                    "INSERT OR IGNORE INTO personal_pin VALUES(?)"
                } else {
                    "DELETE FROM personal_pin WHERE memory_id=?"
                },
                [id],
            )?;
            json!({})
        }
        Command::Timeline => {
            let mut stmt=store.connection().prepare("SELECT a.memory_id,a.at,a.action,b.title,substr(m.content,1,160),m.replaces FROM audit a JOIN memory m ON m.id=a.memory_id LEFT JOIN brief_item b ON b.id=m.id WHERE m.project=? AND (a.action!='proposed' OR b.id IS NOT NULL OR EXISTS(SELECT 1 FROM library_support WHERE summary=m.id)) ORDER BY a.at DESC,a.rowid DESC LIMIT 120")?;
            let events=stmt.query_map([store.project()],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"at":r.get::<_,i64>(1)?,"action":r.get::<_,String>(2)?,"title":r.get::<_,Option<String>>(3)?,"content":r.get::<_,String>(4)?,"replaces":r.get::<_,Option<i64>>(5)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
            json!({"events":events})
        }
        Command::Brief => {
            let run = store
                .connection()
                .query_row(
                    "SELECT model,at,report FROM brief_run WHERE project=?",
                    [store.project()],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    },
                )
                .optional()?;
            let mut notes = vec![];
            // Direct approvals and manually distilled summaries have no brief_item.
            // Keep model-only actions restricted to ranked suggestions.
            let mut stmt = store.connection().prepare(&format!(
                "{SCOPED}
                    SELECT s.id,s.kind,s.content,s.topic,s.status,s.observed_at,s.valid_from,
                           s.valid_until,s.replaces,s.sources,b.title,b.peer,b.reason,
                           coalesce(h.feedback,0),p.memory_id IS NOT NULL,b.rank IS NOT NULL
                    FROM scoped s LEFT JOIN brief_item b ON b.id=s.id
                    LEFT JOIN recall_hint h ON h.memory_id=s.id
                    LEFT JOIN personal_pin p ON p.memory_id=s.id
                    WHERE b.rank IS NOT NULL OR s.state='active'
                       OR (s.state='pending' AND EXISTS(SELECT 1 FROM source_document WHERE id=s.id))
                       OR (b.id IS NULL AND EXISTS(SELECT 1 FROM library_support WHERE summary=s.id))
                    ORDER BY b.rank IS NULL,b.rank,s.id DESC"
            ))?;
            let mut sources = store.connection().prepare(
                "SELECT observation FROM library_support WHERE summary=? ORDER BY observation",
            )?;
            let mut rows = stmt.query(params![store.project(), now])?;
            while let Some(r) = rows.next()? {
                let m = memory(r)?;
                let ids = sources
                    .query_map([m.id], |r| r.get::<_, i64>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                notes.push(json!({
                    "memory":m, "title":r.get::<_,Option<String>>(10)?,
                    "peer":r.get::<_,Option<i64>>(11)?, "reason":r.get::<_,Option<String>>(12)?,
                    "feedback":r.get::<_,i32>(13)?, "pinned":r.get::<_,bool>(14)?,
                    "ranked":r.get::<_,bool>(15)?, "sources":ids
                }));
            }
            let stats = if let Some((model, at, raw)) = run {
                json!({"model":model,"at":at,"report":serde_json::from_str::<memora_memory::reflection::Report>(&raw)?})
            } else {
                Value::Null
            };
            json!({"notes":notes,"run":stats,"project":Path::new(store.project()).file_name().unwrap_or_default().to_string_lossy()})
        }
        Command::Revise { id, content } => json!({"id":store.revise(id,content,now)?}),
        Command::Adopt { ids } => {
            store.adopt(ids, now)?;
            json!({})
        }
        Command::Embed
        | Command::Consolidate
        | Command::CodeStatus { .. }
        | Command::CodeExamples
        | Command::CodeSearch { .. }
        | Command::CodeExpand { .. }
        | Command::Progress
        | Command::Scan
        | Command::SyncSettings { .. }
        | Command::Connection { .. }
        | Command::Models { .. }
        | Command::SessionCatalog
        | Command::SessionPatterns { .. }
        | Command::GrantShared { .. }
        | Command::UngrantShared { .. }
        | Command::SavedPatterns
        | Command::ConfirmPatternSource { .. }
        | Command::ReviewPattern { .. }
        | Command::PatternMember { .. }
        | Command::RevokePattern { .. }
        | Command::SessionRecords { .. }
        | Command::ImportSessions { .. }
        | Command::SessionProgress
        | Command::DetachSessions { .. }
        | Command::RecentProjects
        | Command::ModelStatus { .. }
        | Command::AutoSettings { .. }
        | Command::AutoOrganize
        | Command::ScanAndOrganize
        | Command::Projects
        | Command::OpenFolder { .. }
        | Command::Chat { .. }
        | Command::Dock { .. }
        | Command::Browse { .. } => unreachable!(),
        Command::Inbox {
            state,
            kind,
            agent,
            search,
            offset,
        } => {
            let library = memora_memory::store::LIBRARY;
            let (metric, scores) = search_scores(
                store.connection(),
                store.project(),
                &search,
                now,
                state != Some(State::Active),
            );
            let embedding_offline = scores.is_none();
            let scores = scores.unwrap_or_default();
            let neighbors = serde_json::to_string(
                &memora_context::retrieval::Neighbors::load(
                    store.connection(),
                    store.project(),
                    &scores,
                )?
                .ids,
            )?;
            let terms = (!search.trim().is_empty())
                .then(|| query(&search))
                .transpose()?;
            let filter="WHERE (?3 IS NULL OR status=?3)
                    AND (?4 IS NULL OR kind=?4)
                    AND (?5 IS NULL OR EXISTS(SELECT 1 FROM library_evidence e WHERE e.agent=?5 AND
                        (e.memory_id=scoped.id OR e.memory_id IN (SELECT observation FROM library_support WHERE summary=scoped.id))))
                    AND (?6 IS NULL OR id IN (SELECT rowid FROM terms WHERE terms MATCH ?6 UNION SELECT rowid FROM source_terms WHERE source_terms MATCH ?6) OR id IN (SELECT value FROM json_each(?7)))";
            let args = params![
                store.project(),
                now,
                state.map(name),
                kind.map(name),
                agent,
                terms,
                neighbors
            ];
            let mut total: i64 = store.connection().query_row(
                &format!("{library} SELECT count(*) FROM scoped {filter}"),
                args,
                |r| r.get(0),
            )?;
            let sql=format!("{library}
                    SELECT id,kind,content,topic,status,observed_at,valid_from,valid_until,replaces,sources,
                    (SELECT group_concat(DISTINCT agent) FROM library_evidence e WHERE e.memory_id=scoped.id
                       OR e.memory_id IN (SELECT observation FROM library_support WHERE summary=scoped.id)),
                    (SELECT max(event_time) FROM library_evidence e WHERE e.memory_id=scoped.id),
                    EXISTS(SELECT 1 FROM library_support WHERE summary=scoped.id) AS summary,
                    EXISTS(SELECT 1 FROM library_evidence e WHERE e.memory_id=scoped.id AND path!='proposal' AND live)
                    FROM scoped {filter}
                    ORDER BY coalesce((SELECT key FROM json_each(?7) WHERE value=scoped.id),64),summary DESC,topic IS NOT NULL DESC,
                     row_number() OVER (PARTITION BY kind ORDER BY length(content) BETWEEN 48 AND 450 DESC,id DESC),
                     CASE kind WHEN 'preference' THEN 0 WHEN 'decision' THEN 1 WHEN 'semantic' THEN 2
                     WHEN 'procedural' THEN 3 WHEN 'constraint' THEN 4 ELSE 5 END, id DESC LIMIT 40 OFFSET {offset}");
            let mut items = store
                .connection()
                .prepare(&sql)?
                .query_map(args, |r| {
                    Ok(Entry {
                        item: memory(r)?,
                        agents: r
                            .get::<_, Option<String>>(10)?
                            .map(|s| s.split(',').map(str::to_owned).collect())
                            .unwrap_or_default(),
                        event_time: r.get(11)?,
                        summary: r.get(12)?,
                        imported: r.get(13)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut rerank = memora_context::rerank::Rerank::default();
            let ranked_search = matches!(state, None | Some(State::Active | State::Pending));
            if ranked_search && embedding_offline {
                items.truncate(memora_context::rerank::POOL);
                total = items.len() as i64;
            } else if ranked_search && !scores.is_empty() {
                let candidates = items
                    .iter()
                    .filter(|e| {
                        matches!(e.item.state, State::Source | State::Pending | State::Active)
                    })
                    .map(|e| e.item.clone())
                    .collect();
                let selected = rerank.select(store.connection(), &search, candidates);
                items = selected
                    .into_iter()
                    .filter_map(|m| {
                        let index = items.iter().position(|e| e.item.id == m.id)?;
                        Some(items.swap_remove(index))
                    })
                    .collect();
                total = items.len() as i64;
            }
            for entry in &mut items {
                entry.item.content = entry.item.content.chars().take(240).collect();
            }
            let metric = if rerank.offline() {
                "重排离线 · 候选排序"
            } else if rerank.relevance.is_empty() {
                metric
            } else {
                "本机重排"
            };
            json!({"project":Path::new(store.project()).file_name().unwrap_or_default().to_string_lossy(),
                       "metric":metric,"items":items,"total":total,"agents":store.counts()?})
        }
        Command::Sessions {
            search,
            agent,
            kind,
            offset,
        } => {
            let page = ContextEngine::for_store(store).search_sessions(
                &memora_context::session::SessionQuery {
                    query: &search,
                    agent: agent.as_deref(),
                    kind,
                    offset,
                    limit: 40,
                },
                now,
            )?;
            let metric = match page.mode {
                memora_context::RetrievalMode::Hybrid => "会话 · 混合检索",
                memora_context::RetrievalMode::EmbeddingOffline => "会话 · 词项回退",
                _ => "历史会话",
            };
            json!({"items":page.items,"total":page.total,"metric":metric,"agents":store.counts()?})
        }
        Command::Detail { id, occurrence } => {
            let mut detail = serde_json::to_value(store.explain(id, now)?)?;
            detail["source_refs"] = json!(store.source_refs(id)?);
            detail["has_loci"] =
                json!(store.owned_memory(id, now).is_ok() && !store.loci(id)?.is_empty());
            if let Some(key) = occurrence {
                let window = ContextEngine::for_store(store).session_window(key, 3, 4)?;
                ensure!(
                    window.messages[window.matched].id == id,
                    "会话记录已更新，请重新搜索"
                );
                detail["session"] = serde_json::to_value(window)?;
            }
            detail
        }
        Command::Dependencies {
            id,
            confirm,
            select,
            remove,
        } => serde_json::to_value(crate::dependencies::review(
            store,
            id,
            now,
            confirm.as_deref(),
            &select,
            &remove,
        )?)?,
        Command::Review { id, action } => json!({"state":store.review(id,action,"local",now)?}),
        Command::Suggest {
            ids,
            content,
            replaces,
        } => json!({"id":store.suggest(ids,content,replaces,now)?}),
        Command::ProposeSource { id } => json!({"id":store.propose_source(id,"local",now)?}),
        Command::TaskPreview { .. } => unreachable!("handled by workbench"),
        Command::SaveProjectMemory {
            source,
            content,
            kind,
        } => {
            let id = if let Some((document, occurrence)) = source {
                library::sessions::confirm_record(store, document, occurrence, content, kind, now)?
            } else {
                store.confirm_local_note(content, kind, now)?
            };
            json!({"id":id})
        }
        Command::Distill { ids, content, kind } => {
            json!({"id":store.distill("local",ids,content,kind,now)?})
        }
        Command::KnowledgeBuild => {
            json!(memora_knowledge::build(
                &memora_knowledge::KnowledgeStore::new(store.connection(), store.project())?,
                now
            )?)
        }
        Command::KnowledgeQuery {
            query,
            include_candidates,
            limit,
        } => {
            json!(
                memora_knowledge::KnowledgeStore::new(store.connection(), store.project())?
                    .search(&query, include_candidates, limit.unwrap_or(12).min(50), now,)?
            )
        }
        Command::KnowledgeInspect { id } => json!(
            memora_knowledge::KnowledgeStore::new(store.connection(), store.project())?
                .inspect(&id, now)?
        ),
        Command::KnowledgePack {
            query,
            mode,
            budget,
            include_candidates,
        } => {
            let mut request = memora_context::PackRequest::new(query);
            request.mode = mode;
            request.budget = budget;
            request.include_candidates = include_candidates;
            let mut conflicts = vec![];
            let mut pack =
                ContextEngine::for_store(store).context_pack_with_filter(&request, now, |ids| {
                    crate::reconcile::guard(
                        store.connection(),
                        store.project(),
                        ids,
                        now,
                        &mut conflicts,
                    )
                })?;
            pack.note_memory_conflicts(conflicts);
            for memory in &mut pack.memory_context {
                memory.applicability = crate::applicability::evaluate_at(
                    store.connection(),
                    store.project(),
                    memory.id,
                    now,
                )?;
            }
            pack.rebudget_after_injection()?;
            json!(pack)
        }
        Command::KnowledgeReview { id, action } => json!({
            "state": memora_knowledge::KnowledgeStore::new(store.connection(), store.project())?
                .review(
                    &id,
                    memora_knowledge::ReviewAction::parse(&action)?,
                    "local",
                    now
                )?
        }),
        Command::Lab {
            task,
            budget,
            trial,
        } => {
            ensure!(budget <= 32768, "budget exceeds MCP limit");
            let request = ContextRequest::new(task, budget);
            crate::lifecycle::refresh(store, now)?;
            let engine = ContextEngine::for_store(store);
            let mut conflicts = vec![];
            let mut inspection = engine.simulate_with_filter(&request, &trial, now, |ids| {
                crate::reconcile::guard(
                    store.connection(),
                    store.project(),
                    ids,
                    now,
                    &mut conflicts,
                )
            })?;
            crate::reconcile::attach_notices(&mut inspection.actual.context, &conflicts, budget);
            crate::reconcile::attach_notices(&mut inspection.preview, &conflicts, budget);
            use memora_context::RetrievalMode;
            let metric = match inspection.actual.mode {
                RetrievalMode::Lexical => "词项检索",
                RetrievalMode::Hybrid => "本机重排",
                RetrievalMode::EmbeddingOffline => "向量服务离线 · 词项检索",
                RetrievalMode::RerankOffline => "重排离线 · 候选排序",
            };
            let mut results = inspection.results;
            let mut sources = store.connection().prepare(
                    "SELECT DISTINCT agent FROM library_evidence WHERE memory_id=?1
                     OR memory_id IN (SELECT observation FROM library_support WHERE summary=?1) ORDER BY agent"
                )?;
            let mut agents = std::collections::BTreeMap::new();
            let mut cost = std::collections::BTreeMap::new();
            for m in &mut results {
                let names = sources
                    .query_map([m.id], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                agents.insert(m.id, names);
                let bytes = inspection
                    .preview
                    .memory_content(m.id, &m.content)
                    .or_else(|| inspection.actual.context.memory_content(m.id, &m.content))
                    .map_or_else(
                        || m.context_line().len(),
                        |content| format!("[#{}] {}\n", m.id, content).len(),
                    );
                cost.insert(m.id, bytes);
                m.content = m.content.chars().take(200).collect()
            }
            json!({"metric":metric,"relevance":inspection.relevance,"similarity":inspection.similarity,
                   "actual":inspection.actual.context,"preview":inspection.preview,"trace":inspection.actual.candidates,
                   "results":results,"agents":agents,"cost":cost})
        }
    })
}

#[derive(Default, Clone, Serialize)]
pub(crate) struct Progress {
    pub(crate) running: bool,
    pub(crate) automatic: bool,
    pub(crate) scanning: bool,
    pub(crate) embedding: bool,
    pub(crate) translating: bool,
    pub(crate) unchanged: bool,
    pub(crate) scanned: Option<usize>,
    pub(crate) done: usize,
    pub(crate) total: usize,
    pub(crate) error: Option<String>,
}
pub struct Workbench {
    pub models: Arc<Mutex<models::Models>>,
    pub(crate) providers: Vec<agents::Provider>,
    chats: HashMap<(i64, String), chat::Chat>,
    pub(crate) jobs: HashMap<i64, Arc<Mutex<Progress>>>,
    pub(crate) indexing: indexing::Indexing,
    translator: Option<indexing::translate::Translator>,
    pub(crate) library: Library,
    pub(crate) prewarm: crate::shared::Prewarm,
    pub(crate) discovery: library::patterns::Discovery,
    pub(crate) session_batch: library::SessionBatch,
    pub(crate) current: Option<MemoryStore>,
    pub(crate) last_lifecycle_sweep: Option<i64>,
}

impl Workbench {
    pub fn from_store(store: MemoryStore, home: PathBuf) -> Result<Self> {
        let (db, project) = store.into_parts();
        memora_knowledge::ensure_schema(&db)?;
        Self::assemble(Library::new(db, home, Some(&project))?)
    }
    pub fn open(db: PathBuf, home: PathBuf, project: Option<PathBuf>) -> Result<Self> {
        let initial = project.as_deref().map(MemoryStore::directory).transpose()?;
        let db = MemoryStore::database(db)?;
        memora_knowledge::ensure_schema(&db)?;
        Self::assemble(Library::new(db, home, initial.as_deref())?)
    }
    pub(crate) fn assemble(mut library: Library) -> Result<Self> {
        let models = Arc::new(Mutex::new(models::Models::load(
            &library.home,
            &library.db,
        )?));
        // Source writes can be large. Keep the project list and other readers
        // available on the previous committed snapshot while indexing.
        library.db.pragma_update(None, "journal_mode", "WAL")?;
        let indexing = indexing::Indexing::new(&mut library, &models)?;
        Ok(Self {
            indexing,
            translator: indexing::translate::Translator::configured(),
            library,
            prewarm: Default::default(),
            discovery: Default::default(),
            session_batch: Default::default(),
            current: None,
            last_lifecycle_sweep: None,
            models,
            providers: agents::discover(),
            chats: Default::default(),
            jobs: Default::default(),
        })
    }
    pub fn dispatch(&mut self, cmd: Command, scope: Option<i64>, now: i64) -> Result<Value> {
        let _foreground = matches!(
            cmd,
            Command::Inbox { .. }
                | Command::Sessions { .. }
                | Command::Lab { .. }
                | Command::Chat {
                    action: chat::Action::Ask { .. } | chat::Action::Preview { .. },
                    ..
                }
        )
        .then(indexing::foreground);
        match cmd {
            Command::Dock { dock, event, wide } => {
                let mut next = dock.unwrap_or_else(|| chat_dock::ChatDock::new(false));
                if let Some(event) = event {
                    next = next.apply(event)
                }
                return Ok(
                    json!({"dock":next,"view":next.effective(chat_dock::DockFit{side_panel:wide,overlay:true})}),
                );
            }
            Command::Chat { agent, action } => {
                let id = scope.or(self.library.initial).unwrap_or(0);
                let available: Vec<_> = self
                    .providers
                    .iter()
                    .filter(|p| id != 0 || !p.external)
                    .collect();
                let provider = available
                    .iter()
                    .copied()
                    .find(|p| agent.as_ref().is_none_or(|a| a == &p.id))
                    .context("该 Agent 在当前范围不可用")?;
                let chat = self.chats.entry((id, provider.id.clone())).or_default();
                match action {
                    chat::Action::Preview {
                        question,
                        reference,
                        scope,
                        options,
                    } => {
                        ensure!(!provider.external, "外部 Agent 不接收项目资料");
                        let attachment = self.library.chat_context(
                            id,
                            scope,
                            &question,
                            reference,
                            options.as_ref(),
                            now,
                        )?;
                        return Ok(serde_json::to_value(attachment)?);
                    }
                    chat::Action::Ask {
                        options,
                        question,
                        reference,
                        scope,
                    } => {
                        ensure!(
                            !provider.external
                                || (reference.is_none()
                                    && scope == context::Scope::Off
                                    && options.is_none()),
                            "外部 Agent 不接收记忆"
                        );
                        let cwd = if id == 0 {
                            self.library.home.clone()
                        } else {
                            PathBuf::from(self.library.path(id)?)
                        };
                        let attachment = self.library.chat_context(
                            id,
                            scope,
                            &question,
                            reference,
                            options.as_ref(),
                            now,
                        )?;
                        let foreground = (!provider.external)
                            .then(|| Box::new(indexing::foreground()) as Box<dyn Send>);
                        chat.ask(
                            cwd,
                            question,
                            attachment,
                            provider.clone(),
                            crate::local_host::MemoryHost::from_settings(
                                memora_memory::models::Settings::read(&self.library.db)?,
                            ),
                            foreground,
                        )?;
                    }
                    chat::Action::Save => {
                        ensure!(!provider.external, "仅可保存本机对话");
                        let (title, turns) = chat.saved()?;
                        self.library.db.execute("INSERT INTO saved_chat(workspace_id,agent,at,title,turns) VALUES(?,?,?,?,?)",params![id,provider.id,now,title,turns])?;
                    }
                    chat::Action::History => {
                        let mut stmt=self.library.db.prepare("SELECT id,title,at FROM saved_chat WHERE workspace_id=? AND agent=? ORDER BY id DESC")?;
                        let sessions=stmt.query_map(params![id,provider.id],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"title":r.get::<_,String>(1)?,"at":r.get::<_,i64>(2)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
                        return Ok(json!({"sessions":sessions}));
                    }
                    chat::Action::Restore { id: key } => {
                        ensure!(!provider.external, "仅可恢复本机对话");
                        let turns:String=self.library.db.query_row("SELECT turns FROM saved_chat WHERE id=? AND workspace_id=? AND agent=?",params![key,id,provider.id],|r|r.get(0))?;
                        chat.restore(&turns)?;
                    }
                    chat::Action::Delete { id: key } => {
                        self.library.db.execute(
                            "DELETE FROM saved_chat WHERE id=? AND workspace_id=? AND agent=?",
                            params![key, id, provider.id],
                        )?;
                    }
                    chat::Action::Configure { model, value } => {
                        ensure!(!model || provider.external, "本机模式使用指定的本地模型");
                        chat.configure(model, value)?;
                    }
                    chat::Action::Stop => chat.stop(),
                    chat::Action::Clear => {
                        chat.stop();
                        *chat = Default::default();
                    }
                    chat::Action::Read => {}
                }
                return Ok(
                    json!({"chat":chat.snapshot(),"external":provider.external,"agent":provider.id,"agents":self.providers}),
                );
            }
            Command::Models { request } => {
                return self
                    .models
                    .lock()
                    .unwrap()
                    .handle(&self.library.db, request);
            }
            Command::SessionPatterns {
                paths,
                semantic,
                verify,
            } => {
                return self.session_patterns(
                    paths,
                    None,
                    library::patterns::Mode::requested(semantic, verify),
                    now,
                );
            }
            Command::ConfirmPatternSource {
                verify,
                semantic,
                paths,
                key,
                occurrence,
            } => {
                return self.confirm_pattern_source(
                    paths,
                    key,
                    occurrence,
                    library::patterns::Mode::requested(semantic, verify),
                    now,
                );
            }
            Command::ReviewPattern {
                verify,
                semantic,
                paths,
                key,
                approve,
                grouped,
            } => {
                return self.session_patterns(
                    paths,
                    Some((key, approve, grouped)),
                    library::patterns::Mode::requested(semantic, verify),
                    now,
                );
            }
            Command::PatternMember {
                key,
                project,
                member,
                revision,
            } => return self.pattern_member(key, project, member, revision, now),
            Command::GrantShared { grant } => return self.grant_shared(grant, now),
            Command::UngrantShared { reference } => return self.ungrant_shared(reference, now),
            Command::SavedPatterns => return self.saved_patterns(None, now),
            Command::RevokePattern { key } => return self.saved_patterns(Some(key), now),
            Command::SessionCatalog => return self.session_catalog(),
            Command::SessionRecords {
                paths,
                search,
                offset,
            } => return self.session_records(paths, search, offset, now),
            Command::ImportSessions { paths, snapshot } => {
                return self.import_sessions(paths, snapshot, now);
            }
            Command::SessionProgress => return Ok(self.session_batch.status()),
            Command::DetachSessions { path } => return self.detach_sessions(&path),
            Command::RecentProjects => {
                return Ok(json!({"folders":library::recent_projects(&self.library.home)}));
            }
            Command::ModelStatus { settings } => {
                if let Some(patch) = settings {
                    let mut merged = serde_json::to_value(memora_memory::models::Settings::read(
                        &self.library.db,
                    )?)?;
                    let fields = patch.as_object().context("请检查模型设置")?;
                    for (key, value) in fields {
                        merged[key] = value.clone();
                    }
                    let settings: memora_memory::models::Settings = serde_json::from_value(merged)?;
                    settings.save(&self.library.db)?;
                }
                let settings = memora_memory::models::Settings::read(&self.library.db)?;
                return Ok(memora_memory::models::status(&settings));
            }
            Command::Projects => {
                let mut catalog = self.library.projects(now)?;
                catalog["initial"] = json!(self.library.initial);
                return Ok(catalog);
            }
            Command::OpenFolder { path } => {
                let id = self.library.open(&path)?;
                if let Some(mt) = &mut self.translator {
                    mt.cancel();
                }
                self.indexing.activate(id, self.library.path(id)?)?;
                return Ok(json!({"id":id}));
            }
            Command::Browse {
                filter,
                search,
                offset,
            } => return self.library.browse(filter, &search, offset, now),
            _ => {}
        }
        let id = scope.or(self.library.initial).context("请先选择一个项目")?;
        let project = self.library.path(id)?;
        if let Command::CodeExpand { ticket } = cmd {
            self.indexing.matrix(id)?;
            let Some((text, first, limit, until)) = self
                .translator
                .as_mut()
                .and_then(|mt| mt.finish(id, ticket))
            else {
                let mut timer = memora_context::code::IndexTimer::start();
                timer.record("query.expand.skip", "untranslated", 1, 0);
                return Ok(json!({"expanded":false}));
            };
            // finish() already waited only until the adoption deadline. A
            // translation that is in hand is expanded even if it arrived near
            // or just after that deadline.
            match indexing::translate::plan(std::time::Instant::now(), until, true) {
                indexing::translate::ExpandPlan::Run => {}
                indexing::translate::ExpandPlan::SkipBudget
                | indexing::translate::ExpandPlan::SkipLate => {
                    let mut timer = memora_context::code::IndexTimer::start();
                    timer.record("query.expand.skip", "late", 1, 0);
                    return Ok(json!({"expanded":false}));
                }
            }
            let engine = ContextEngine::new(&self.library.db, &project);
            let index = engine.code_index();
            let mut timer = memora_context::code::IndexTimer::start();
            let result = index.expand_bilingual(first, &text, limit)?;
            timer.lap("query.expand", result.hits.len());
            // Adopt a completed expansion even if the wall clock crossed the
            // original budget. Discarding already-ranked hits only loses recall.
            let mut data = serde_json::to_value(result)?;
            data["expanded"] = json!(true);
            return Ok(data);
        }
        if let Command::CodeExamples = cmd {
            let engine = ContextEngine::new(&self.library.db, &project);
            let index = engine.code_index().with_cache(self.indexing.matrix(id)?);
            return Ok(serde_json::to_value(index.search_examples()?)?);
        }
        if let Command::CodeSearch {
            query,
            limit,
            lexical,
            bilingual,
        } = cmd
        {
            let _fixed = (!self.indexing.adaptive).then(indexing::foreground);
            let encode = |port, text: &str| self.indexing.encode(&self.models, port, text);
            let engine = ContextEngine::new(&self.library.db, &project);
            let mut index = engine.code_index().with_cache(self.indexing.matrix(id)?);
            if self.indexing.adaptive {
                index = index.with_query_encoder(&encode);
            }
            let limit = limit.unwrap_or(8);
            let ticket = if bilingual && limit > 1 && limit <= 50 {
                self.translator.as_mut().and_then(|mt| mt.start(&query))
            } else {
                None
            };
            let results = index.search(&query, limit, !lexical, &[])?;
            self.indexing
                .note_paths(results.hits.iter().map(|hit| hit.location.path.as_str()));
            let mut data = serde_json::to_value(&results)?;
            if let (Some(mt), Some(ticket)) = (&mut self.translator, ticket)
                && !results.literal_only
                && !results
                    .hits
                    .first()
                    .is_some_and(|h| h.location.name.rsplit("::").next() == Some(query.trim()))
            {
                data["ticket"] = json!(mt.save(id, ticket, results, limit));
            }
            return Ok(data);
        }
        if let Command::TaskPreview {
            task,
            intent,
            budget,
            sources,
        } = cmd
        {
            let path = self
                .library
                .db
                .path()
                .filter(|p| !p.is_empty())
                .context("需要本地数据库")?;
            let service = crate::MemoraService::open(path, &project)?;
            anyhow::ensure!(
                service.project() == project,
                "项目路径已变更，请重新选择项目"
            );
            let sources = sources
                .iter()
                .map(|s| crate::ContextInput::parse(s))
                .collect::<Result<Vec<_>>>()?;
            let result = service.preview_task(
                crate::TaskRequest {
                    query: &task,
                    intent: &intent,
                    budget,
                    sessions: false,
                    semantic: false,
                    workspace: "default",
                },
                crate::TaskEvidenceOptions {
                    sources: &sources,
                    expected_head: None,
                    review_base: None,
                },
                now,
                None,
            )?;
            return Ok(serde_json::to_value(result)?);
        }
        if let Command::CodeStatus { activate } = cmd {
            if activate {
                if let Some(mt) = &mut self.translator {
                    mt.cancel();
                }
                self.indexing.activate(id, project)?;
            }
            return self.indexing.status(id);
        }
        let progress = self.jobs.entry(id).or_default().clone();
        match cmd {
            Command::AutoSettings { enabled } => self.set_auto(id, enabled, now),
            Command::SyncSettings { minutes } => self.sync_settings(id, minutes, now),
            Command::Connection {
                client,
                install,
                hooks,
            } => client.setup(&self.library, &project, install, hooks),
            Command::Progress => Ok(serde_json::to_value(progress.lock().unwrap().clone())?),
            Command::AutoOrganize
            | Command::Embed
            | Command::Consolidate
            | Command::Scan
            | Command::ScanAndOrganize => {
                let mut state = progress.lock().unwrap();
                if !state.running {
                    let path = self
                        .library
                        .db
                        .path()
                        .filter(|p| !p.is_empty())
                        .ok_or_else(|| anyhow::anyhow!("需要本地数据库"))?
                        .to_owned();
                    let home = self.library.home.clone();
                    let embedding = matches!(cmd, Command::Embed);
                    let scanning = matches!(cmd, Command::Scan | Command::ScanAndOrganize);
                    let combined = matches!(cmd, Command::ScanAndOrganize);
                    let automatic = matches!(cmd, Command::AutoOrganize);
                    *state = Progress {
                        running: true,
                        automatic,
                        scanning,
                        embedding,
                        ..Progress::default()
                    };
                    let progress = progress.clone();
                    let writes = self.indexing.writes.clone();
                    let models = self.models.clone();
                    let inference = (!matches!(cmd, Command::Scan)).then(indexing::foreground);
                    std::thread::spawn(move || {
                        let _foreground = inference;
                        let result =
                            writes.open(&path, project).and_then(|mut c| {
                                ensure!(
                                    MemoryStore::directory(Path::new(c.project()))? == c.project(),
                                    "项目目录已变更"
                                );
                                if embedding {
                                    c.embed(false, now, |done, total| {
                                        let mut state = progress.lock().unwrap();
                                        state.done = done;
                                        state.total = total;
                                    })?;
                                    // A CLI-built English index opts this project into incremental refresh.
                                    let bilingual:bool=c.connection().query_row(
                                    "SELECT EXISTS(SELECT 1 FROM english_summary e JOIN memory m
                                     ON m.id=e.memory_id WHERE m.project=?)",
                                    [c.project()],|r|r.get(0))?;
                                    if bilingual {
                                        c.index_english(now, |done, total| {
                                            let mut state = progress.lock().unwrap();
                                            state.translating = true;
                                            state.done = done;
                                            state.total = total;
                                        })?;
                                    }
                                    return Ok(());
                                }
                                if scanning {
                                    let report = c.scan(&home, false, now)?;
                                    progress.lock().unwrap().scanned = Some(report.observations);
                                    c.connection().execute(
                                        "UPDATE project_sync SET checked_at=?, observations=?, withdrawn=?, failures=? WHERE workspace_id=?",
                                        params![now, report.observations as i64, report.withdrawn as i64, report.errors.len() as i64, id],
                                    )?;
                                    let changed = report.snapshots + report.appended + report.withdrawn + report.observations > 0;
                                    c.connection().execute("UPDATE auto_brief SET dirty=dirty OR ?1, failure=?2 WHERE workspace_id=?3",
                                        params![changed,(!report.errors.is_empty()).then_some("导入未完成，暂缓整理"),id])?;
                                    ensure!(
                                        report.errors.is_empty(),
                                        "有 {} 个来源未能导入，请检查文件权限",
                                        report.errors.len()
                                    );
                                    if !combined || (report.observations == 0 && !c.connection().query_row(
                                        "SELECT EXISTS(SELECT 1 FROM library_memory m JOIN library_evidence e ON e.memory_id=m.id WHERE m.project=? AND e.live AND e.path!='proposal')",
                                        [c.project()], |r| r.get::<_, bool>(0))?) {
                                        return Ok(());
                                    }
                                    progress.lock().unwrap().scanning = false;
                                }
                                // Automatic jobs stay on the managed listener that passed the gate.
                                let port = if automatic {
                                    Some(
                                        models
                                            .lock()
                                            .unwrap()
                                            .managed_chat_port(c.connection())
                                            .context("自动整理需要 Memora 启动的对话服务")?,
                                    )
                                } else {
                                    None
                                };
                                let organized = c.consolidate_with_port(port, |done, total| {
                                    let mut state = progress.lock().unwrap();
                                    state.done = done;
                                    state.total = total;
                                });
                                if organized.is_ok() {
                                    c.connection().execute("UPDATE auto_brief SET dirty=0,completed=?,failure=NULL WHERE workspace_id=?",params![now,id])?;
                                    let _ = crate::lifecycle::sweep(&c, "local", now);
                                } else if automatic {
                                    c.connection().execute("UPDATE auto_brief SET failure='整理失败，下一轮同步后重试' WHERE workspace_id=?",[id])?;
                                }
                                organized.map(|report| progress.lock().unwrap().unchanged = report.unchanged)
                            });
                        let mut state = progress.lock().unwrap();
                        state.running = false;
                        let translating = state.translating;
                        let scanning = state.scanning;
                        state.error = result.err().map(|e| {
                            if translating {return "向量已更新，英文索引未完成。请检查对话模型设置后重试。".into()}
                            if embedding{return "索引未完成，请检查模型设置中的向量服务。已完成的批次可复用。".into()}
                            if scanning {
                                return format!("导入未全部完成 · {e}");
                            }
                            match e.to_string().as_str() {
                                "无法连接模型服务" | "未找到指定模型" | "需要认证" => {
                                    "请检查模型设置，或进入资料库手动提炼。"
                                }
                                "no suitable observations" => {
                                    "没有可整理的记录。请先导入项目记录。"
                                }
                                _ => "本地整理未完成，上次结果仍然保留。请检查模型后重试。",
                            }
                            .into()
                        });
                    });
                }
                Ok(serde_json::to_value(state.clone())?)
            }
            _ => {
                if self.current.as_ref().is_none_or(|c| c.project() != project) {
                    let path = self
                        .library
                        .db
                        .path()
                        .filter(|p| !p.is_empty())
                        .context("需要本地数据库")?;
                    self.current = Some(self.indexing.writes.open(path, project)?);
                }
                handle(self.current.as_mut().unwrap(), cmd, now)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use memora_memory::Proposal;

    #[test]
    fn trial_is_ranked_bounded_and_never_published() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = MemoryStore::open(":memory:", dir.path())?;
        let mut ids = vec![];
        for label in ["approved", "candidate", "refused"] {
            ids.push(db.propose(
                "demo",
                Proposal {
                    kind: Kind::Decision,
                    content: format!("engine {label}"),
                    topic: None,
                    replaces: None,
                    valid_until: None,
                },
                1,
            )?);
        }
        db.review(ids[0], Review::Approve, "owner", 2)?;
        db.review(ids[2], Review::Reject, "owner", 2)?;
        let experiment = |budget| Command::Lab {
            task: "engine".into(),
            budget,
            trial: ids.clone(),
        };
        let result = handle(&mut db, experiment(1000), 3)?;
        assert_eq!(
            result["actual"],
            serde_json::to_value(
                ContextEngine::for_store(&db).recall(&ContextRequest::new("engine", 1000), 3)?
            )?
        );
        assert_eq!(result["actual"]["selected"], json!([ids[0]]));
        assert_eq!(result["preview"]["selected"], json!([ids[1], ids[0]]));
        let small = handle(&mut db, experiment(1), 3)?;
        assert_eq!(small["preview"]["over_budget"], json!([ids[1], ids[0]]));
        assert_eq!(db.explain(ids[1], 3)?.memory.state, State::Pending);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn preview_refuses_rebound_project_path() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        std::fs::create_dir(&a)?;
        std::fs::create_dir(&b)?;
        let mut bench = Workbench::open(
            dir.path().join("local.db"),
            dir.path().to_owned(),
            Some(a.clone()),
        )?;
        let scope = bench.library.initial;
        let preview = || Command::TaskPreview {
            task: "sandbox".into(),
            intent: "should".into(),
            budget: 4096,
            sources: vec!["approved_memory".into()],
        };
        bench.dispatch(preview(), scope, 1)?;
        std::fs::remove_dir(&a)?;
        std::os::unix::fs::symlink(&b, &a)?;
        assert!(bench.dispatch(preview(), scope, 2).is_err());
        Ok(())
    }

    #[test]
    fn inbox_filters_and_summary_provenance_share_project_scope() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let other = tempfile::tempdir()?;
        let path = dir.path().join("local.db");
        std::fs::write(dir.path().join("AGENTS.md"), "Inspect engine logs")?;
        let mut db = MemoryStore::open(&path, dir.path())?;
        db.scan(dir.path(), false, 1)?;
        let inbox = || Command::Inbox {
            state: None,
            kind: None,
            agent: Some("project".into()),
            search: "engine".into(),
            offset: 0,
        };
        let r = handle(&mut db, inbox(), 2)?;
        let source = r["items"][0]["id"].as_i64().unwrap();
        let summary = db.distill(
            "owner",
            vec![source],
            "Check engine output".into(),
            Kind::Procedural,
            3,
        )?;
        let r = handle(&mut db, inbox(), 4)?;
        assert_eq!(r["total"], 2);
        assert_eq!(r["items"][0]["id"], summary);
        assert_eq!(r["items"][0]["agents"], json!(["project"]));
        let brief = handle(&mut db, Command::Brief, 4)?;
        assert!(brief["run"].is_null());
        assert_eq!(brief["notes"][0]["sources"], json!([source]));
        assert_eq!(brief["notes"][0]["ranked"], false);
        assert!(db.adopt(vec![summary], 4).is_err());
        db.review(summary, Review::Approve, "owner", 5)?;
        db.review(source, Review::Approve, "owner", 5)?;
        let brief = handle(&mut db, Command::Brief, 5)?;
        let notes = brief["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 2);
        assert!(notes.iter().all(|n| n["memory"]["state"] == "active"));
        db.review(source, Review::Revoke, "owner", 6)?;
        assert_eq!(
            handle(&mut db, Command::Brief, 6)?["notes"][0]["memory"]["state"],
            "stale"
        );
        let mut second = MemoryStore::open(path, other.path())?;
        assert_eq!(handle(&mut second, Command::Brief, 6)?["notes"], json!([]));
        assert_eq!(handle(&mut second, inbox(), 4)?["total"], 0);
        assert!(
            handle(
                &mut second,
                Command::Detail {
                    id: summary,
                    occurrence: None
                },
                4
            )
            .is_err()
        );
        Ok(())
    }
}
