//! MCP tool listing, profile/group filtering, and server construction.

use super::{
    Server, expansion, feedback, graph, guidance, read_handler, schemas::normalize_bound_session,
    search,
};
use crate::MemoraService;
use anyhow::{Result, ensure};
use rmcp::ServiceExt;
use std::sync::{Mutex, OnceLock};

pub(super) struct ListedTool {
    // Preloading puts a schema in tools/list but does not satisfy a delegated call.
    discovered: bool,
    name: String,
    // One successful call adds a window of new discoveries, capped at two.
    // This bounds the influence of a previous task without recording arguments.
    credit: usize,
}

/// Connection-local visibility only. Calls never add tools or change permissions.
pub(super) struct ListedTools {
    // Permanent entries are visible immediately. Only a full search result
    // marks one as discovered for the separate delegated-call check.
    permanent: std::collections::BTreeMap<String, bool>,
    recent: Vec<ListedTool>,
    limit: usize,
}

impl ListedTools {
    pub(super) fn names(&self) -> impl Iterator<Item = &str> {
        self.permanent
            .keys()
            .map(String::as_str)
            .chain(self.recent.iter().map(|t| t.name.as_str()))
    }

    pub(super) fn discovered(&self, name: &str) -> bool {
        self.permanent
            .get(name)
            .copied()
            .unwrap_or_else(|| self.recent.iter().any(|t| t.name == name && t.discovered))
    }

    pub(super) fn used(&mut self, name: &str) {
        if self.limit == usize::MAX {
            return;
        }
        if let Some(i) = self.recent.iter().position(|t| t.name == name) {
            let mut tool = self.recent.remove(i);
            tool.credit = tool
                .credit
                .saturating_add(self.limit)
                .min(self.limit.saturating_mul(2));
            self.recent.push(tool);
        }
    }

    pub(super) fn discover<'a>(&mut self, page: impl DoubleEndedIterator<Item = &'a str>) -> bool {
        // Set aside the entire page before eviction, including previously listed
        // matches. The highest-ranked result becomes the most recent entry.
        let mut incoming = Vec::new();
        let mut added = 0;
        for name in page.rev() {
            if let Some(discovered) = self.permanent.get_mut(name) {
                *discovered = true;
                continue;
            }
            if let Some(i) = self.recent.iter().position(|t| t.name == name) {
                let mut tool = self.recent.remove(i);
                tool.discovered = true;
                incoming.push(tool);
            } else {
                added += 1;
                incoming.push(ListedTool {
                    discovered: true,
                    name: name.to_owned(),
                    credit: 0,
                });
            }
        }
        let scope = incoming
            .last()
            .and_then(|t| t.name.split_once('.'))
            .map(|(ns, _)| ns);
        while self.recent.len() + incoming.len() > self.limit {
            // Prefer repeated successful use, then related used tools. With
            // no usage evidence the oldest discovery still leaves first.
            let (victim, _) = self
                .recent
                .iter()
                .enumerate()
                .min_by_key(|(_, t)| {
                    let related = t.credit > 0
                        && t.name
                            .split_once('.')
                            .is_some_and(|(ns, _)| Some(ns) == scope);
                    (t.credit.div_ceil(self.limit), related)
                })
                .expect("the discovery page fits in the window");
            self.recent.remove(victim);
        }
        self.recent.extend(incoming);
        for tool in &mut self.recent {
            tool.credit = tool.credit.saturating_sub(added);
        }
        added > 0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "mcp-cli", derive(clap::ValueEnum))]
pub enum ToolProfile {
    #[default]
    Standard,
    Lean,
    Guided,
}

/// Per-connection discovery settings. Pinning never enables a disabled tool.
#[cfg_attr(feature = "mcp-cli", derive(clap::Args))]
pub struct ToolOptions {
    /// Grant code.task and code.read access to a named extra project. Requires --code.
    #[cfg_attr(feature = "mcp-cli", arg(long = "workspace", value_name = "NAME=PATH"))]
    pub workspaces: Vec<String>,
    /// Expose only code.search, code.def and compact code.context with inline evidence.
    #[cfg_attr(feature = "mcp-cli", arg(long))]
    pub code_only: bool,
    /// Expose a focused retrieval catalog for delegated context agents.
    #[cfg_attr(feature = "mcp-cli", arg(long))]
    pub context_only: bool,
    /// Expose only memory.recall for agents that just need approved context.
    #[cfg_attr(feature = "mcp-cli", arg(long))]
    pub recall_only: bool,
    /// Expose only approved memory and project knowledge recall.
    #[cfg_attr(feature = "mcp-cli", arg(long))]
    pub memory_only: bool,
    #[cfg(feature = "maxscore")]
    #[cfg_attr(feature = "mcp-cli", arg(skip))]
    #[cfg_attr(not(feature = "mcp-cli"), allow(dead_code))]
    pub maxscore: bool,
    /// Limit recent discoveries beyond core and pinned tools (minimum 8).
    #[cfg_attr(feature = "mcp-cli", arg(long))]
    pub tool_window: Option<usize>,
    /// Allow tool.search to invoke a supported read without separate approval. Repeat for more.
    #[cfg_attr(
        feature = "mcp-cli",
        arg(long = "allow-tool-call", value_name = "NAME")
    )]
    pub grants: Vec<String>,
    /// Keep an enabled tool visible outside the discovery window. Repeat for more.
    #[cfg_attr(feature = "mcp-cli", arg(long = "pin-tool", value_name = "NAME"))]
    pub pins: Vec<String>,
    /// Pin a curated set of tools. Repeat for more groups.
    #[cfg_attr(feature = "mcp-cli", arg(long = "tool-group", value_enum))]
    pub groups: Vec<ToolGroup>,
    /// Preload up to three tools using a short non-sensitive task hint (1..256 bytes).
    #[cfg_attr(feature = "mcp-cli", arg(long = "tool-task", value_name = "HINT"))]
    pub task: Option<String>,
    /// Reduce schema overhead and shorten discovery help.
    #[cfg_attr(feature = "mcp-cli", arg(long))]
    pub compact_tools: bool,
    /// Client-selected presentation and bounded read planning. Standard preserves wire results.
    #[cfg_attr(feature = "mcp-cli", arg(long, value_enum, default_value = "standard"))]
    pub tool_profile: ToolProfile,
    /// Use call outcomes and repeated searches to rank ambiguous reads in this connection.
    #[cfg_attr(feature = "mcp-cli", arg(long))]
    pub tool_feedback: bool,
    /// Persist only consecutive successful read pairs in a dedicated SQLite file. Enables feedback.
    #[cfg_attr(feature = "mcp-cli", arg(long, value_name = "PATH"))]
    pub tool_history: Option<std::path::PathBuf>,
    /// Blend BM25 with Memora embeddings on this loopback port. Sends tool metadata and search text.
    #[cfg_attr(feature = "mcp-cli", arg(long, value_name = "PORT"))]
    pub tool_embedding_port: Option<u16>,
    /// Minimum dense cosine similarity (0..1, default 0.70). Requires --tool-embedding-port.
    #[cfg_attr(feature = "mcp-cli", arg(long))]
    pub tool_min_cosine: Option<f64>,
    /// Compatibility switch. Embedding retrieval already uses reciprocal rank fusion.
    #[cfg_attr(feature = "mcp-cli", arg(long))]
    pub tool_rrf: bool,
    /// Trusted loopback chat server to rerank candidates and reject unrelated requests.
    #[cfg_attr(feature = "mcp-cli", arg(long, value_name = "PORT"))]
    pub tool_rerank_port: Option<u16>,
    /// Exact chat model ID for reranking. Requires --tool-rerank-port.
    #[cfg_attr(feature = "mcp-cli", arg(long, value_name = "ID"))]
    pub tool_rerank_model: Option<String>,
    /// SQLite expansion cache. Omit --tool-expansion-port to use it strictly offline.
    #[cfg_attr(feature = "mcp-cli", arg(long, value_name = "PATH"))]
    pub tool_expansion_cache: Option<std::path::PathBuf>,
    /// Trusted loopback chat server for uncached public tool definitions.
    #[cfg_attr(feature = "mcp-cli", arg(long, value_name = "PORT"))]
    pub tool_expansion_port: Option<u16>,
    /// Exact chat model ID for query generation. No model substitution.
    #[cfg_attr(feature = "mcp-cli", arg(long, value_name = "ID"))]
    pub tool_expansion_model: Option<String>,
    /// Populate the expansion cache and exit before starting stdio.
    #[cfg_attr(feature = "mcp-cli", arg(long))]
    pub tool_expansion_only: bool,
    /// Estimated token limit for additional task schemas (one token per four JSON bytes).
    #[cfg_attr(feature = "mcp-cli", arg(long))]
    pub tool_task_tokens: Option<usize>,
}

impl Default for ToolOptions {
    fn default() -> Self {
        Self {
            workspaces: Vec::new(),
            code_only: false,
            context_only: false,
            recall_only: false,
            memory_only: false,
            #[cfg(feature = "maxscore")]
            maxscore: true,
            tool_window: None,
            grants: Vec::new(),
            pins: Vec::new(),
            groups: Vec::new(),
            task: None,
            compact_tools: false,
            tool_profile: ToolProfile::Standard,
            tool_feedback: false,
            tool_history: None,
            tool_embedding_port: None,
            tool_min_cosine: None,
            tool_rrf: false,
            tool_rerank_port: None,
            tool_rerank_model: None,
            tool_expansion_cache: None,
            tool_expansion_port: None,
            tool_expansion_model: None,
            tool_expansion_only: false,
            tool_task_tokens: None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
#[cfg_attr(feature = "mcp-cli", derive(clap::ValueEnum))]
pub enum ToolGroup {
    /// Code analysis (requires --code).
    Code,
    /// Reviewed project memories and proposals.
    Memory,
    /// Portable session handoffs.
    Session,
    /// Domain graph queries.
    Graph,
}

impl ToolGroup {
    fn names(self) -> &'static [&'static str] {
        match self {
            Self::Code => &[
                "code.def",
                "code.explain",
                "code.neighbors",
                "code.impact",
                "code.history",
                "code.task",
            ],
            Self::Memory => &[
                "memory.search",
                "memory.recall",
                "memory.list",
                "memory.explain",
                "memory.store",
                "memory.update",
                "memory.supersede",
                "memory.verify",
                "memory.lifecycle",
            ],
            Self::Session => &[
                "session_handoff.list",
                "session_handoff.get",
                "session_handoff.create",
                "session_handoff.resume",
            ],
            Self::Graph => &[
                "knowledge.query",
                "knowledge.inspect",
                "knowledge.expand",
                "knowledge.recall",
            ],
        }
    }
}

const CONTEXT_ONLY_TOOLS: [&str; 4] = [
    "code.task",
    "code.read",
    "memory.recall",
    "knowledge.recall",
];
const MEMORY_ONLY_TOOLS: [&str; 2] = ["memory.recall", "knowledge.recall"];

/// Serve the configured catalog using the same route and grant checks as the default CLI.
#[tokio::main]
pub async fn serve_with_catalog(
    service: MemoraService,
    actor: String,
    enable_code: bool,
    session_id: Option<String>,
    options: ToolOptions,
) -> Result<()> {
    serve_async(service, actor, enable_code, session_id, options).await
}

pub(super) async fn serve_async(
    service: MemoraService,
    actor: String,
    enable_code: bool,
    session_id: Option<String>,
    ToolOptions {
        #[cfg(feature = "maxscore")]
        maxscore,
        code_only,
        context_only,
        recall_only,
        memory_only,
        workspaces: bindings,
        tool_window,
        grants: allowed,
        pins,
        groups,
        task,
        compact_tools,
        tool_profile,
        tool_feedback,
        tool_history,
        tool_embedding_port,
        tool_min_cosine,
        tool_rrf,
        tool_rerank_port,
        tool_rerank_model,
        tool_expansion_cache,
        tool_expansion_port,
        tool_expansion_model,
        tool_expansion_only,
        tool_task_tokens,
    }: ToolOptions,
) -> Result<()> {
    ensure!(
        !tool_rrf || tool_embedding_port.is_some(),
        "--tool-rrf requires --tool-embedding-port"
    );
    ensure!(
        tool_task_tokens.is_none() || task.is_some(),
        "--tool-task-tokens requires --tool-task"
    );
    let compact_tools = compact_tools || tool_profile != ToolProfile::Standard;
    let limit = tool_window.unwrap_or(usize::MAX);
    ensure!(
        limit >= search::PREFIX_PAGE,
        "--tool-window must be at least {}",
        search::PREFIX_PAGE
    );
    let session_id = normalize_bound_session(session_id)?;
    let mut tool_router = Server::tool_router();
    ensure!(
        !recall_only || !(enable_code || code_only || context_only),
        "--recall-only conflicts with code and context modes"
    );
    ensure!(
        !(memory_only && (enable_code || code_only || context_only || recall_only)),
        "--memory-only conflicts with code, context and recall modes"
    );
    ensure!(
        !(code_only && enable_code),
        "--code-only conflicts with --code"
    );
    ensure!(
        !(code_only && context_only),
        "--code-only conflicts with --context-only"
    );
    ensure!(
        bindings.is_empty() || enable_code || context_only,
        "--workspace requires --code"
    );
    let mut workspaces = std::collections::BTreeMap::new();
    for binding in bindings {
        let (name, path) = binding
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("expected --workspace NAME=PATH"))?;
        ensure!(
            !path.is_empty()
                && name != "default"
                && !name.is_empty()
                && name.len() <= 64
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                && !workspaces.contains_key(name),
            "invalid or duplicate --workspace alias"
        );
        let database = service
            .connection()
            .path()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("--workspace requires a file database"))?;
        let other = MemoraService::open(database, path)?;
        workspaces.insert(name.to_owned(), Mutex::new(other));
    }
    let enable_code = enable_code || code_only || context_only;
    if context_only || code_only || recall_only || memory_only {
        let mode = if recall_only {
            "--recall-only"
        } else if memory_only {
            "--memory-only"
        } else if context_only {
            "--context-only"
        } else {
            "--code-only"
        };
        ensure!(
            allowed.is_empty()
                && groups.is_empty()
                && pins.is_empty()
                && task.is_none()
                && tool_embedding_port.is_none()
                && tool_rerank_port.is_none()
                && tool_rerank_model.is_none()
                && tool_expansion_port.is_none()
                && tool_expansion_model.is_none()
                && tool_expansion_cache.is_none()
                && !tool_expansion_only
                && tool_history.is_none()
                && tool_window.is_none()
                && !tool_feedback,
            "{mode} uses a fixed catalog without discovery options"
        );
    }
    if memory_only {
        tool_router += Server::graph_router();
        tool_router
            .map
            .retain(|name, _| MEMORY_ONLY_TOOLS.contains(&name.as_ref()));
    } else if recall_only {
        tool_router
            .map
            .retain(|name, _| name.as_ref() == "memory.recall");
    } else if context_only {
        tool_router += Server::graph_router();
        tool_router
            .map
            .retain(|name, _| CONTEXT_ONLY_TOOLS.contains(&name.as_ref()));
    } else if code_only {
        tool_router
            .map
            .retain(|name, _| matches!(name.as_ref(), "code.search" | "code.def"));
        tool_router += Server::compact_router();
    } else if !enable_code {
        tool_router.map.retain(|name, _| !name.starts_with("code."));
    } else {
        tool_router += Server::graph_router();
    }
    let mut grants = std::collections::HashMap::new();
    for name in allowed {
        let handler = read_handler(&name)
            .filter(|_| tool_router.get(&name).is_some())
            .ok_or_else(|| {
                anyhow::anyhow!("disabled or unsupported --allow-tool-call target: {name}")
            })?;
        grants.insert(name, handler);
    }
    for route in tool_router.map.values_mut() {
        guidance::configure(&mut route.attr, compact_tools, !grants.is_empty());
        if recall_only {
            route.attr.description = Some(
                "Look up recorded conventions once per unanswered topic. Memora prompt records count as a completed search. Use covered records directly. Pass the user's original question with its constraints. Never run parallel variants or retry a hit or miss. Default budget is 4096 bytes.".into(),
            );
        } else if code_only {
            guidance::configure_code_only(&mut route.attr);
        }
    }
    if !workspaces.is_empty()
        && let Some(route) = tool_router.map.get_mut("code.task")
    {
        let aliases = workspaces.keys().cloned().collect::<Vec<_>>().join(", ");
        route.attr.description = Some(
            format!(
                "{} Additional workspace aliases: {aliases}.",
                route.attr.description.as_deref().unwrap_or_default()
            )
            .into(),
        );
    }
    let initial: &[&str] = if memory_only {
        &MEMORY_ONLY_TOOLS
    } else if recall_only {
        &["memory.recall"]
    } else if context_only {
        &CONTEXT_ONLY_TOOLS
    } else if code_only {
        &["code.search", "code.context", "code.def"]
    } else if enable_code {
        &["code.search", "code.context", "code.read", "tool.search"]
    } else {
        &[
            "memory.search",
            "memory.recall",
            "memory.store",
            "tool.search",
        ]
    };
    let mut permanent = initial
        .iter()
        .map(|&name| (name.to_owned(), false))
        .collect::<std::collections::BTreeMap<_, _>>();
    for group in groups {
        if enable_code && matches!(group, ToolGroup::Graph) {
            for &name in graph::READ_TOOLS {
                permanent.insert(name.to_owned(), false);
            }
        }
        for &name in group.names() {
            ensure!(
                tool_router.get(name).is_some(),
                "disabled --tool-group target: {name} (requires --code)"
            );
            permanent.insert(name.to_owned(), false);
        }
    }
    for name in pins {
        ensure!(
            tool_router.get(&name).is_some(),
            "disabled or unknown --pin-tool target: {name}"
        );
        permanent.insert(name, false);
    }
    let search_index = OnceLock::new();
    ensure!(
        tool_embedding_port != Some(0),
        "--tool-embedding-port must be nonzero"
    );
    ensure!(
        tool_min_cosine
            .is_none_or(|value| tool_embedding_port.is_some() && (0.0..=1.0).contains(&value)),
        "--tool-min-cosine requires --tool-embedding-port and a number in 0..1"
    );
    let rerank = match (tool_rerank_port, tool_rerank_model) {
        (None, None) => None,
        (Some(port), Some(model)) if !tool_expansion_only => Some((port, model)),
        _ => anyhow::bail!(
            "supply --tool-rerank-port and --tool-rerank-model together, without --tool-expansion-only"
        ),
    };
    let generator = match (
        tool_expansion_cache,
        tool_expansion_port,
        tool_expansion_model,
    ) {
        (None, None, None) => None,
        (Some(path), None, Some(model)) if !tool_expansion_only => {
            Some(expansion::Generator::offline(&path, model)?)
        }
        (Some(path), Some(port), Some(model)) => {
            Some(expansion::Generator::open(&path, port, model)?)
        }
        _ => anyhow::bail!(
            "supply --tool-expansion-cache and --tool-expansion-model together, plus --tool-expansion-port for generation"
        ),
    };
    ensure!(
        !tool_expansion_only || generator.is_some(),
        "--tool-expansion-only requires --tool-expansion-cache, --tool-expansion-port and --tool-expansion-model"
    );
    if tool_embedding_port.is_some() || generator.is_some() || rerank.is_some() {
        let index = search::Index::build(
            tool_router.list_all(),
            tool_embedding_port,
            tool_min_cosine,
            generator,
            rerank,
        )?;
        if tool_expansion_only {
            return Ok(());
        }
        search_index.get_or_init(|| index);
    }
    let mut recent = Vec::new();
    if let Some(hint) = task {
        let query = hint.trim();
        ensure!(
            (1..=256).contains(&query.len()),
            "--tool-task requires 1..256 query bytes"
        );
        let index = search_index.get_or_init(|| search::Index::new(tool_router.list_all()));
        let mut remaining = tool_task_tokens.unwrap_or(usize::MAX);
        let mut plan = if tool_profile == ToolProfile::Standard {
            index.preload(query)
        } else {
            index.plan(query)
        };
        if enable_code
            && index.local_preload
            && std::env::var("MEMORA_TOOL_TASK_FOCUS").as_deref() == Ok("1")
        {
            index.focus_symbol(query, &mut plan);
            // Describe handle provenance on task connections only, after
            // building the index so usage notes cannot affect discovery.
            for route in tool_router.map.values_mut() {
                guidance::task_inputs(&mut route.attr);
            }
        }
        for name in plan {
            if permanent.contains_key(name) {
                continue;
            }
            if tool_task_tokens.is_some() {
                let Some(tool) = tool_router.get(name) else {
                    continue;
                };
                let mut tool = tool.clone();
                tool_profile.describe(&mut tool);
                let cost = serde_json::to_vec(&tool)?.len().div_ceil(4);
                if cost > remaining {
                    break;
                }
                remaining -= cost;
            }
            recent.push(ListedTool {
                name: name.to_owned(),
                credit: 0,
                discovered: false,
            });
        }
        recent.reverse();
    }
    let code = enable_code.then(std::sync::Arc::<crate::code::VectorCache>::default);
    let mut navigation = crate::code::NavigationSession::default();
    if let Some(cache) = &code {
        navigation = navigation.with_cache(cache.clone());
    }
    let feedback = if tool_feedback || tool_history.is_some() {
        Some(Mutex::new(feedback::Feedback::new(
            tool_router.list_all(),
            tool_history.as_deref(),
        )?))
    } else {
        None
    };
    let server = Server {
        workspaces,
        grants,
        listed: Mutex::new(ListedTools {
            permanent,
            recent,
            limit,
        }),
        service: Mutex::new(service),
        code,
        #[cfg(feature = "maxscore")]
        maxscore: {
            if enable_code && !maxscore {
                crate::code::CodeIndex::disable_maxscore();
            }
            (enable_code && maxscore).then(Default::default)
        },
        navigation: Mutex::new(navigation),
        evidence: Mutex::default(),
        actor,
        session_id,
        tool_router,
        search_index,
        feedback,
        profile: tool_profile,
        recall_only,
    };
    server
        .serve(rmcp::transport::stdio())
        .await?
        .waiting()
        .await?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_only_catalog_keeps_only_context_tools() {
        let mut router = Server::tool_router() + Server::graph_router();
        router
            .map
            .retain(|name, _| CONTEXT_ONLY_TOOLS.contains(&name.as_ref()));

        let mut names = router
            .map
            .keys()
            .map(|name| name.as_ref())
            .collect::<Vec<_>>();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "code.read",
                "code.task",
                "knowledge.recall",
                "memory.recall"
            ]
        );
    }

    #[test]
    fn discovery_refreshes_recency_without_changing_the_list() {
        let mut listed = ListedTools {
            permanent: ["a", "b", "c", "tool.search"]
                .map(|name| (name.to_owned(), false))
                .into(),
            recent: Default::default(),
            limit: 3,
        };
        assert!(listed.discover(["first", "second", "third"].into_iter()));
        assert!(!listed.discover(["a", "third"].into_iter()));
        assert!(!listed.discover(std::iter::empty()));
        assert!(listed.discover(["new"].into_iter()));
        assert_eq!(
            listed.names().collect::<Vec<_>>(),
            ["a", "b", "c", "tool.search", "first", "third", "new"]
        );
        assert!(listed.discover(["second", "new", "third"].into_iter()));
        assert!(!listed.discover(["second", "new", "third"].into_iter()));
        assert_eq!(listed.names().count(), 7);
        assert!(!listed.names().any(|name| name == "first"));
    }

    #[test]
    fn successful_use_expires_and_never_displaces_the_returned_page() {
        let mut listed = ListedTools {
            permanent: ["a", "b", "c", "tool.search"]
                .map(|name| (name.to_owned(), false))
                .into(),
            recent: Default::default(),
            limit: 2,
        };
        listed.discover(["memory.list", "handoff.get"].into_iter());
        listed.used("memory.list");
        listed.used("memory.list");
        listed.used("handoff.get");
        listed.used("hidden");
        // Repeated calls outweigh a single call in the current namespace.
        listed.discover(["handoff.accept"].into_iter());
        assert!(listed.names().any(|n| n == "memory.list"));
        assert!(!listed.names().any(|n| n == "hidden"));
        // After two windows of new tools even a repeated call is stale.
        for name in ["one", "two", "three", "four"] {
            listed.discover([name].into_iter());
        }
        assert!(!listed.names().any(|n| n == "memory.list"));
        listed.used("four");
        listed.discover(["memory.explain", "three"].into_iter());
        assert_eq!(
            listed.names().skip(4).collect::<Vec<_>>(),
            ["three", "memory.explain"]
        );
    }

    #[test]
    fn related_use_breaks_a_tie_before_recency() {
        let mut listed = ListedTools {
            permanent: ["a", "b", "c", "tool.search"]
                .map(|name| (name.to_owned(), false))
                .into(),
            recent: Default::default(),
            limit: 2,
        };
        listed.discover(["memory.list", "handoff.get"].into_iter());
        listed.used("memory.list");
        listed.used("handoff.get");
        listed.discover(["memory.explain"].into_iter());
        assert!(listed.names().any(|n| n == "memory.list"));
        assert!(!listed.names().any(|n| n == "handoff.get"));
    }
}
