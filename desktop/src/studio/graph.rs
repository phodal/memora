//! A single immutable Git revision backs all three views.
mod architecture;
mod canvas;
mod gaps;
mod lsp;
mod navigation;
pub(super) mod panels;
mod source;
use super::*;
use anyhow::Context as _;
use gpui_kit::component::{
    Selectable,
    button::{Button, ButtonVariants},
};
use gpui_kit::{AnyElement, StatefulInteractiveElement, component::scroll::ScrollableElement};
use memora_code::architecture::{self as analysis, Links, connect};
use memora_runtime::MemoraService;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use theme::{Btn, button, h, heading, muted, v};

#[derive(Default, Clone, Copy, PartialEq, Eq, Hash)]
enum View {
    #[default]
    Architecture,
    Explore,
    Impact,
}

#[derive(Default)]
pub(super) struct State {
    generation: u64,
    project: i64,
    loading: bool,
    view: View,
    data: Option<Arc<Graph>>,
    status: String,
    selected: Option<usize>,
    inspected: Option<usize>,
    scope: Option<String>,
    pub(super) limit: usize,
    detail: Detail,
    request: u64,
    navigation: navigation::Navigation,
    gaps: gaps::State,
    architecture_section: architecture::Section,
    impact_loading: bool,
    impact_error: Option<String>,
}

#[derive(Default)]
struct Detail {
    source: source::Preview,
    site: Option<String>,
    affected: Vec<(String, usize)>,
    via: HashMap<usize, usize>,
    note: String,
}

struct Symbol {
    name: String,
    short_name: String,
    path: String,
    start: usize,
    end: usize,
    test: bool,
    module: String,
}
impl Symbol {
    fn location(&self) -> String {
        format!("{}:{}", self.path, self.start)
    }
}
struct Graph {
    lsp: async_lock::Mutex<lsp::Session>,
    latest: std::sync::atomic::AtomicU64,
    service: Mutex<MemoraService>,
    root: String,
    rev: String,
    subject: String,
    symbols: Vec<Symbol>,
    calls: Vec<Links>,
    relationships: Vec<Links>,
    relation_sites: BTreeMap<(usize, usize), Vec<navigation::CallSite>>,
    modules: Vec<String>,
    dependencies: Vec<Links>,
    architecture_analysis: analysis::Architecture,
    symbol_hubs: Vec<usize>,
    import_files: Vec<String>,
    import_cycles: Vec<analysis::Cycle>,
    gap_index: Mutex<Option<gaps::Index>>,
    changes: OnceLock<Vec<(String, String, Option<usize>)>>,
    ids: HashMap<String, usize>,
}

use analysis::directory as module;
impl Graph {
    fn load(service: MemoraService) -> anyhow::Result<Self> {
        let mut timer = memora_code::IndexTimer::start();
        let root = service.project().to_owned();
        let repo = memora_code::GitRepo::open(&root)
            .context("请打开可读取的 Git 仓库或仓库内的源码目录。")?;
        let rev = repo
            .head()?
            .context("这个仓库还没有提交。首次提交源码后，请重新加载图谱。")?;
        let commit = repo.commit(&rev)?;
        timer.lap("studio.commit_metadata", 1);
        let mut graph = service
            .engine()
            .code_index()
            .load_studio_revision(&commit.id)?;
        timer.lap("studio.revision_graph", graph.relations.len());
        let architecture = service
            .engine()
            .code_index()
            .architecture_graph_for_studio(&graph, analysis::ArchitectureOptions::default())?;
        let modules = architecture.modules;
        let dependencies = architecture.dependencies;
        let architecture_analysis = architecture.analysis;
        let mut symbols = Vec::with_capacity(graph.symbols.len());
        let mut ids = HashMap::with_capacity(graph.symbols.len());
        let groups = graph.take_relation_groups();
        let source_count = graph.files.len();
        let mut files: std::collections::BTreeSet<_> = graph.files.into_keys().collect();
        for symbol in graph.symbols {
            files.insert(symbol.path.clone());
            ids.insert(symbol.id, symbols.len());
            symbols.push(Symbol {
                name: if symbol.qualified.is_empty() {
                    symbol.name.clone()
                } else {
                    symbol.qualified
                },
                short_name: symbol.name,
                module: module(&symbol.path).into(),
                path: symbol.path,
                start: symbol.start,
                end: symbol.end,
                test: symbol.is_test,
            });
        }
        let import_files: Vec<_> = files.into_iter().collect();
        let mut imports: Vec<_> = import_files.iter().map(|_| Links::default()).collect();
        let mut calls: Vec<_> = symbols.iter().map(|_| Links::default()).collect();
        let mut relationships: Vec<_> = symbols.iter().map(|_| Links::default()).collect();
        let mut relation_sites: BTreeMap<_, Vec<_>> = BTreeMap::new();
        if !groups.is_empty() && import_files.len() == source_count {
            for group in groups {
                for pair in group.imports {
                    analysis::connect_weighted(&mut imports, pair.from, pair.to, pair.count);
                }
                for pair in group.symbols {
                    let (a, b) = (pair.from, pair.to);
                    analysis::connect_weighted(&mut calls, a, b, pair.calls);
                    analysis::connect_weighted(&mut relationships, a, b, pair.sites.len());
                    let sites = relation_sites.entry((a, b)).or_default();
                    sites.reserve(pair.sites.len());
                    for site in pair.sites {
                        sites.push(navigation::CallSite::take_relation(
                            &mut graph.relations[group.offset + site],
                            &symbols[a].path,
                            &symbols[b].path,
                        ));
                    }
                }
            }
        } else {
            for relation in graph.relations {
                let from = &relation.from_id;
                let to = &relation.to_id;
                let call = relation.kind == "CALLS";
                let import = relation.kind == "IMPORTS";
                if import
                    && let (Some(a), Some(b)) =
                        (from.strip_prefix("file:"), to.strip_prefix("file:"))
                    && let (Ok(a), Ok(b)) = (
                        import_files.binary_search_by(|p| p.as_str().cmp(a)),
                        import_files.binary_search_by(|p| p.as_str().cmp(b)),
                    )
                {
                    connect(&mut imports, a, b);
                }
                if !matches!(relation.kind.as_str(), "DEFINES" | "CONTAINS")
                    && let (Some(&a), Some(&b)) = (ids.get(from), ids.get(to))
                {
                    if call {
                        connect(&mut calls, a, b);
                    }
                    connect(&mut relationships, a, b);
                    let site = navigation::CallSite::from_relation(
                        relation,
                        &symbols[a].path,
                        &symbols[b].path,
                    );
                    relation_sites
                        .entry((a, b))
                        .or_insert_with(|| Vec::with_capacity(1))
                        .push(site);
                }
            }
        }
        timer.lap("studio.project_relations", relation_sites.len());
        let symbol_hubs = analysis::ranked_hubs(&calls);
        let import_cycles = analysis::directed_cycles(&imports);
        timer.lap("studio.topology", modules.len());
        Ok(Self {
            root,
            lsp: Default::default(),
            latest: Default::default(),
            service: Mutex::new(service),
            rev: commit.id,
            subject: commit.subject,
            symbols,
            calls,
            relationships,
            relation_sites,
            modules,
            dependencies,
            architecture_analysis,
            symbol_hubs,
            import_files,
            import_cycles,
            gap_index: Default::default(),
            changes: Default::default(),
            ids,
        })
    }

    fn empty(&self) -> bool {
        self.modules.is_empty() && self.symbols.is_empty()
    }

    fn changes(&self) -> &[(String, String, Option<usize>)] {
        self.changes.get().map(Vec::as_slice).unwrap_or_default()
    }

    /// Impact is expensive for initial commits or large changesets. Compute it
    /// only when requested, against the same pinned revision as the canvas.
    fn load_changes(&self) -> anyhow::Result<()> {
        if self.changes.get().is_some() {
            return Ok(());
        }
        let service = self
            .service
            .lock()
            .map_err(|_| anyhow::anyhow!("索引不可用"))?;
        if self.changes.get().is_some() {
            return Ok(());
        }
        let mut timer = memora_code::IndexTimer::start();
        let (_, diff) = service.code_commit(&self.rev)?;
        timer.lap("studio.commit_diff", diff.files.len());
        let mut changes = Vec::new();
        for file in diff.files {
            for change in file.changes {
                let target = change
                    .stable_id
                    .as_ref()
                    .and_then(|id| self.ids.get(id))
                    .copied();
                changes.push((
                    change.name,
                    format!("{} · {}", change.kind, file.path),
                    target,
                ));
            }
        }
        let _ = self.changes.set(changes);
        Ok(())
    }

    fn detail(&self, index: usize, impact: bool) -> anyhow::Result<Detail> {
        let s = &self.symbols[index];
        let mut result = Detail {
            source: self.preview(&s.path, s.start, s.end)?,
            ..Default::default()
        };
        if impact {
            let service = self
                .service
                .lock()
                .map_err(|_| anyhow::anyhow!("索引不可用"))?;
            let report = service.code_impact_head(&self.rev, &s.name, Some(&s.path), 3)?;
            if report.definitions.len() != 1 {
                result.note = "无法唯一定位符号，未计算影响".into();
                return Ok(result);
            }
            let mut seen = HashSet::new();
            let mut add = |id: &str, label: String| {
                if let Some(&n) = self.ids.get(id)
                    && seen.insert(n)
                {
                    result.affected.push((label, n))
                }
            };
            for test in report.tests {
                add(&test.id, "关联测试".into())
            }
            for item in report
                .callers
                .into_iter()
                .chain(report.type_consumers)
                .chain(report.implementors)
                .chain(report.field_readers)
                .chain(report.field_writers)
            {
                if let Some(&n) = self.ids.get(&item.symbol.id)
                    && let Some(parent) = item.via_id.as_ref().and_then(|id| self.ids.get(id))
                {
                    result.via.entry(n).or_insert(*parent);
                }
                add(
                    &item.symbol.id,
                    format!("{} · {} 跳", item.relation, item.depth),
                )
            }
            result.note = format!(
                "静态分析 · 最多 3 跳 · {} 个关联符号",
                result.affected.len()
            );
        }
        Ok(result)
    }

    fn preview(&self, path: &str, start: usize, end: usize) -> anyhow::Result<source::Preview> {
        let repo = memora_code::GitRepo::open(&self.root)?;
        Ok(match repo.blob(&self.rev, path)? {
            Some(text) => source::Preview::new(path, &text, start, end),
            None => source::Preview::message("无法读取此版本的源码"),
        })
    }
}

impl Studio {
    pub fn show_graph(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.project == 0 {
            return;
        }
        self.close_recall(cx);
        self.page = Page::Graph;
        self.emit_page(cx);
        if self.graph.project != self.project {
            self.graph_search
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.reload_graph(cx);
        }
        cx.notify();
    }

    fn reload_graph(&mut self, cx: &mut Context<Self>) {
        if self.project == 0 || self.current().is_none() {
            return;
        }
        if self.graph.loading && self.graph.project == self.project {
            return;
        }
        let generation = self.graph.generation + 1;
        let project = self.project;
        let view = if self.graph.project == project {
            self.graph.view
        } else {
            View::Architecture
        };
        let host = self.host.clone();
        self.graph = State {
            view,
            generation,
            project,
            loading: true,
            status: "正在读取 Git HEAD 和代码关系…".into(),
            limit: 40,
            ..Default::default()
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut timer = memora_code::IndexTimer::start();
                    let service = host.project_service(project)?;
                    timer.lap("studio.open_shared_index", 1);
                    let graph = Graph::load(service)?;
                    // Only the last deletion can leave impact data without any
                    // current nodes. Don't advertise an empty impact view.
                    if graph.empty() {
                        let _ = graph.load_changes();
                    }
                    Ok::<_, anyhow::Error>(graph)
                })
                .await;
            this.update(cx, |this, cx| {
                if this.graph.generation != generation {
                    return;
                }
                this.graph.loading = false;
                match result {
                    Ok(data) => {
                        this.graph.data = Some(Arc::new(data));
                        this.graph.status.clear();
                        this.select_first_graph_node(cx);
                    }
                    Err(e) => this.graph.status = e.to_string(),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_impact_changes(&mut self, cx: &mut Context<Self>) {
        let g = &mut self.graph;
        let Some(data) = g.data.clone() else { return };
        if g.impact_loading || data.changes.get().is_some() {
            return;
        }
        g.impact_loading = true;
        g.impact_error = None;
        let generation = g.generation;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let worker = data.clone();
            let result = cx
                .background_executor()
                .spawn(async move { worker.load_changes() })
                .await;
            this.update(cx, |this, cx| {
                let g = &mut this.graph;
                if g.generation != generation
                    || !g.data.as_ref().is_some_and(|d| Arc::ptr_eq(d, &data))
                {
                    return;
                }
                g.impact_loading = false;
                match result {
                    Ok(()) if g.view == View::Impact => this.select_first_graph_node(cx),
                    Ok(()) => {}
                    Err(error) => g.impact_error = Some(error.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn select_graph(&mut self, view: View, i: usize, cx: &mut Context<Self>) {
        let g = &mut self.graph;
        let Some(data) = g.data.clone() else { return };
        let same_overview = g.view == View::Architecture && g.selected.is_some();
        if view != View::Explore || g.view != View::Explore {
            g.navigation.clear();
        }
        g.view = view;
        if view == View::Architecture {
            g.architecture_section = architecture::Section::Community;
        }
        g.selected = Some(i);
        g.inspected = None;
        g.request += 1;
        g.detail = Detail::default();
        g.gaps = gaps::State::Idle;
        cx.notify();
        match view {
            View::Architecture if same_overview => self.network.update(cx, |net, cx| {
                net.expand_group(&data.architecture_group(i), cx);
                net.select_node(Some(&i.to_string()), false, cx)
            }),
            View::Architecture => self.draw_network(data.architecture(), i, cx),
            View::Explore => {
                self.draw_explore_selection(i, cx);
                self.read_graph_detail(i, cx);
            }
            View::Impact => {
                if let Some(index) = data.changes().get(i).and_then(|change| change.2) {
                    self.draw_network(data.impact_map(index, &Detail::default()), index, cx);
                    self.read_graph_detail(index, cx);
                } else {
                    g.detail.note = "当前版本中没有对应定义，无法追踪影响。".into();
                    self.network.update(cx, |net, cx| net.clear(cx));
                }
            }
        }
    }

    fn read_graph_detail(&mut self, index: usize, cx: &mut Context<Self>) {
        self.read_graph_detail_at(index, None, cx);
    }

    fn read_graph_detail_at(
        &mut self,
        index: usize,
        site: Option<(String, usize)>,
        cx: &mut Context<Self>,
    ) {
        let g = &mut self.graph;
        let Some(data) = g.data.clone() else { return };
        let view = g.view;
        g.request += 1;
        g.detail = Detail::default();
        g.gaps = gaps::State::Idle;
        g.detail.source = source::Preview::message("正在读取…");
        g.detail.site = site.as_ref().map(|(path, line)| format!("{path}:{line}"));
        let key = (g.generation, g.request);
        data.latest
            .store(key.1, std::sync::atomic::Ordering::Release);
        let worker = data.clone();
        let path = site
            .as_ref()
            .map(|(path, _)| path.clone())
            .unwrap_or_else(|| data.symbols[index].path.clone());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if let Some((path, line)) = site {
                        Ok(Detail {
                            source: worker.preview(
                                &path,
                                line.saturating_sub(5).max(1),
                                line.saturating_add(8),
                            )?,
                            site: Some(format!("{path}:{line}")),
                            ..Default::default()
                        })
                    } else {
                        worker.detail(index, view == View::Impact)
                    }
                })
                .await;
            let mut preview = result.as_ref().ok().map(|d| d.source.clone());
            this.update(cx, |this, cx| {
                let g = &mut this.graph;
                if (g.generation, g.request) == key
                    && g.data.as_ref().is_some_and(|d| Arc::ptr_eq(d, &data))
                {
                    g.detail = result.unwrap_or_else(|e| Detail {
                        source: source::Preview::message(&e.to_string()),
                        note: e.to_string(),
                        site: g.detail.site.clone(),
                        ..Default::default()
                    });
                    if view == View::Impact
                        && let Some(d) = &g.data
                    {
                        let map = d.impact_map(index, &g.detail);
                        this.draw_network(map, index, cx);
                    }
                    cx.notify();
                } else {
                    preview = None;
                }
            })
            .ok();
            let Some(mut preview) = preview else { return };
            let identity = data.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut session = data.lsp.lock().await;
                    if data.latest.load(std::sync::atomic::Ordering::Acquire) != key.1 {
                        return None;
                    }
                    preview.apply(session.query(&data.root, &data.rev, &path).await);
                    Some(preview)
                })
                .await;
            if let Some(source) = result {
                this.update(cx, |this, cx| {
                    let g = &mut this.graph;
                    if (g.generation, g.request) == key
                        && g.data.as_ref().is_some_and(|d| Arc::ptr_eq(d, &identity))
                    {
                        g.detail.source = source;
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    fn show_graph_site(&mut self, index: usize, path: String, line: usize, cx: &mut Context<Self>) {
        let g = &mut self.graph;
        if g.view != View::Explore || g.data.as_ref().is_none_or(|d| index >= d.symbols.len()) {
            return;
        }
        g.scope = None;
        g.selected = Some(index);
        self.draw_explore_selection(index, cx);
        self.read_graph_detail_at(index, Some((path, line)), cx);
        cx.notify();
    }

    fn switch_graph(
        &mut self,
        view: View,
        scope: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.graph_search
            .update(cx, |s, cx| s.set_value("", window, cx));
        let g = &mut self.graph;
        g.scope = scope;
        g.limit = 40;
        g.view = view;
        self.select_first_graph_node(cx);
    }

    fn select_first_graph_node(&mut self, cx: &mut Context<Self>) {
        let g = &mut self.graph;
        let view = g.view;
        g.selected = None;
        g.navigation.clear();
        g.gaps = gaps::State::Idle;
        g.request += 1;
        self.network.update(cx, |net, cx| net.clear(cx));
        if let Some(data) = &g.data {
            let first = match view {
                View::Architecture => data
                    .architecture_analysis
                    .hubs
                    .first()
                    .copied()
                    .or_else(|| (!data.modules.is_empty()).then_some(0)),
                View::Explore => data
                    .symbols
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| g.scope.as_ref().is_none_or(|m| m == &s.module))
                    .max_by_key(|(i, _)| {
                        let l = &data.calls[*i];
                        (
                            l.incoming.len().min(l.outgoing.len()).min(4),
                            std::cmp::Reverse((l.incoming.len() + l.outgoing.len()).abs_diff(12)),
                        )
                    })
                    .map(|(i, _)| i),
                View::Impact => {
                    if data.changes.get().is_none() {
                        self.load_impact_changes(cx);
                        return;
                    }
                    (!data.changes().is_empty()).then_some(0)
                }
            };
            if let Some(i) = first {
                self.select_graph(view, i, cx)
            }
        }
        cx.notify();
    }

    fn graph_recovery(&self, title: &str, hint: &str, cx: &Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let mut body = v(0.)
            .items_center()
            .max_w(px(430.))
            .w_full()
            .child(theme::empty("branch", title, hint, p))
            .child(
                h(10.)
                    .flex_wrap()
                    .justify_center()
                    .child(
                        theme::icon_button(
                            "graph-folder",
                            "folder",
                            "打开代码目录",
                            Btn::Primary,
                            p,
                        )
                        .on_click(cx.listener(|this, _, w, cx| this.pick_folder(w, cx))),
                    )
                    .child(
                        theme::icon_button(
                            "graph-reload",
                            "refresh",
                            "重新加载",
                            Btn::Secondary,
                            p,
                        )
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.graph_search.update(cx, |s, cx| s.set_value("", w, cx));
                            this.reload_graph(cx)
                        })),
                    ),
            );
        // An empty HEAD may have deleted the last symbol. Keep impact analysis available.
        if self
            .graph
            .data
            .as_ref()
            .is_some_and(|d| !d.changes().is_empty())
        {
            body = body.child(
                button("graph-recent", "查看最近提交的影响", Btn::Ghost, p)
                    .mt(px(12.))
                    .on_click(
                        cx.listener(|this, _, w, cx| this.switch_graph(View::Impact, None, w, cx)),
                    ),
            );
        }
        v(0.)
            .size_full()
            .items_center()
            .justify_center()
            .p(px(18.))
            .child(body)
    }

    pub(super) fn graph_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let g = &self.graph;
        let p = self.palette();
        let frame = v(0.)
            .size_full()
            .rounded(px(18.))
            .bg(p.sheet())
            .border_1()
            .border_color(p.line())
            .overflow_hidden();
        let Some(data) = &g.data else {
            if g.loading {
                return frame
                    .items_center()
                    .justify_center()
                    .child(theme::empty("branch", "正在生成代码图谱", &g.status, p))
                    .into_any_element();
            }
            return frame
                .child(self.graph_recovery("无法读取代码图谱", &g.status, cx))
                .into_any_element();
        };
        let d = data.as_ref();
        if d.empty() && (g.view != View::Impact || d.changes().is_empty()) {
            let name = format::project_label(&self.projects, self.project);
            let hint = format!(
                "在 {name} 的最近一次 Git 提交中没有找到支持的源码。请打开包含源码的目录，或提交代码后重新加载。"
            );
            return frame
                .child(self.graph_recovery("还没有可分析的源码", &hint, cx))
                .into_any_element();
        }
        let mut tabs = h(2.).bg(p.line()).rounded(px(10.)).p(px(3.));
        for (idx, (view, title)) in [
            (View::Architecture, "架构"),
            (View::Explore, "探索"),
            (View::Impact, "影响"),
        ]
        .into_iter()
        .enumerate()
        {
            let active = g.view == view;
            tabs = tabs.child(
                div()
                    .id(("graph-tab", idx))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .px(px(15.))
                    .py(px(5.))
                    .bg(if active { p.surface() } else { rgba(0).into() })
                    .text_color(if active { p.strong() } else { p.muted() })
                    .text_size(px(13.))
                    .hover(move |s| s.text_color(p.ink()))
                    .child(title)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.switch_graph(view, None, window, cx)
                    })),
            );
        }
        let focus = self.graph_panels.focus;
        let compact = self.graph_panels.compact();
        let mut header = h(12.).child(tabs);
        if !focus && !compact {
            header = header
                .child(theme::icon("branch", p.soft_hex(), 15.))
                .child(muted(format!("HEAD  {}", &d.rev[..8]), p))
                .child(muted(
                    format!("{} 目录  ·  {} 符号", d.modules.len(), d.symbols.len()),
                    p,
                ));
        }
        let page = frame.child(
            header
                .px(px(14.))
                .py(px(10.))
                .bg(p.glass())
                .border_b_1()
                .border_color(p.line())
                .child(div().flex_1())
                .children((!focus).then(|| {
                    Button::new("graph-refresh")
                        .ghost()
                        .icon(theme::stroke_icon("refresh"))
                        .tooltip(g.data.as_ref().map_or_else(
                            || "刷新 HEAD".into(),
                            |d| format!("刷新 HEAD · {}", d.subject),
                        ))
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.graph_search.update(cx, |s, cx| s.set_value("", w, cx));
                            this.reload_graph(cx)
                        }))
                }))
                .children((focus || g.selected.is_some()).then(|| self.layout_buttons(cx))),
        );
        if g.view == View::Impact && d.changes.get().is_none() {
            let body = match &g.impact_error {
                Some(error) => v(10.)
                    .child(muted(format!("无法加载本次提交的影响：{error}"), p))
                    .child(
                        button("graph-impact-retry", "重试影响分析", Btn::Secondary, p)
                            .on_click(cx.listener(|this, _, _, cx| this.load_impact_changes(cx))),
                    ),
                None => v(10.).child(muted("正在计算本次提交的符号变更…", p)),
            };
            return page.child(body.p(px(16.))).into_any_element();
        }
        let Some(i) = g.selected else {
            let (title, hint, target, label) = match g.view {
                View::Architecture => (
                    "没有可展示的目录",
                    "可以按函数或类型查找代码。",
                    View::Explore,
                    "探索符号",
                ),
                View::Explore if g.scope.is_some() => (
                    "这个目录下没有符号",
                    "扩大范围，查看整个项目中的函数和类型。",
                    View::Explore,
                    "查看全部符号",
                ),
                View::Explore => (
                    "没有找到代码符号",
                    "可以先查看项目的目录结构和依赖。",
                    View::Architecture,
                    "查看架构",
                ),
                View::Impact => (
                    "本次提交没有符号变更",
                    "没有检测到可分析的函数或类型变更。",
                    View::Architecture,
                    "查看架构",
                ),
            };
            return page
                .child(
                    v(0.)
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .child(theme::empty("branch", title, hint, p))
                        .child(
                            button("graph-alternative", label, Btn::Secondary, p).on_click(
                                cx.listener(move |this, _, w, cx| {
                                    this.switch_graph(target, None, w, cx)
                                }),
                            ),
                        ),
                )
                .into_any_element();
        };
        let (modules, symbols, changes) = (&d.modules, &d.symbols, d.changes());
        let query = self.graph_search.read(cx).value().trim().to_lowercase();
        let mut list = v(2.);
        let mut total = 0;
        let count = match g.view {
            View::Architecture => modules.len(),
            View::Explore => symbols.len(),
            View::Impact => changes.len(),
        };
        let view = g.view;
        for i in 0..count {
            let (title, subtitle) = match view {
                View::Architecture => (
                    &modules[i],
                    format!(
                        "{} · {} 依赖  ·  {} 被依赖",
                        d.architecture_group_label(i),
                        d.dependencies[i].outgoing.len(),
                        d.dependencies[i].incoming.len()
                    ),
                ),
                View::Explore => {
                    let s = &symbols[i];
                    if g.scope.as_ref().is_some_and(|m| m != &s.module) {
                        continue;
                    }
                    if query.is_empty() && total >= g.limit {
                        total += 1;
                        continue;
                    }
                    (&s.name, s.location())
                }
                View::Impact => (&changes[i].0, changes[i].1.clone()),
            };
            if !query.is_empty()
                && !title.to_lowercase().contains(&query)
                && !subtitle.to_lowercase().contains(&query)
            {
                continue;
            }
            total += 1;
            if total > g.limit {
                continue;
            }
            let selected = g.selected == Some(i);
            let mut row = v(2.)
                .id(("graph-index", i))
                .rounded(px(7.))
                .px(px(8.))
                .py(px(7.))
                .cursor_pointer()
                .bg(if selected { p.wash() } else { rgba(0).into() })
                .hover(move |s| s.bg(p.line()));
            let label = div()
                .text_size(px(13.))
                .text_color(if selected { p.strong() } else { p.text() })
                .truncate()
                .child(title.clone());
            if view == View::Architecture {
                let links = &d.dependencies[i];
                row = row.child(
                    h(7.)
                        .child(theme::icon(
                            "folder",
                            if selected {
                                p.accent_hex()
                            } else {
                                p.soft_hex()
                            },
                            14.,
                        ))
                        .child(label.flex_1().min_w(px(0.)))
                        .child(
                            muted(analysis::degree(links, i, |_| true).0.to_string(), p)
                                .text_size(px(11.)),
                        ),
                );
            } else {
                row = row
                    .child(label)
                    .child(muted(subtitle, p).text_size(px(11.)).truncate());
            }
            list = list.child(
                row.on_click(cx.listener(move |this, _, _, cx| this.select_graph(view, i, cx))),
            );
        }
        if total == 0 {
            list = list.child(muted("没有匹配项", p)).child(
                button("graph-clear-search", "清除搜索", Btn::Ghost, p).on_click(cx.listener(
                    |this, _, w, cx| this.graph_search.update(cx, |s, cx| s.set_value("", w, cx)),
                )),
            );
        }
        if total > g.limit {
            list = list.child(
                button(
                    "graph-more",
                    format!("显示更多 · 共 {total} 项"),
                    Btn::Secondary,
                    p,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.graph.limit += 40;
                    cx.notify()
                })),
            )
        }
        let mut left = v(10.)
            .pl(px(10.))
            .pt(px(12.))
            .size_full()
            .min_h(px(0.))
            .child(theme::search_box(&self.graph_search, "filter", p));
        left = left.child(
            h(4.)
                .px(px(7.))
                .child(
                    muted(
                        match view {
                            View::Architecture => "目录",
                            View::Explore => "符号",
                            View::Impact => "变更",
                        },
                        p,
                    )
                    .flex_1(),
                )
                .child(muted(total.to_string(), p)),
        );
        if let Some(scope) = &g.scope {
            left = left.child(
                button("graph-scope", format!("×  {scope}"), Btn::Secondary, p)
                    .truncate()
                    .on_click(
                        cx.listener(|this, _, w, cx| this.switch_graph(View::Explore, None, w, cx)),
                    ),
            );
        }
        if view == View::Impact {
            left = left.child(muted("最近提交 · 相对第一父提交", p))
        }
        left = left.child(
            div()
                .id("graph-list")
                .min_h(px(0.))
                .flex_1()
                .overflow_y_scrollbar()
                .child(list),
        );

        let mut info = v(10.).pr(px(14.)).pl(px(4.)).py(px(16.));
        match view {
            View::Architecture => {
                info = self.architecture_inspector(d, i, p, cx);
            }
            View::Explore => {
                let s = &d.symbols[i];
                info = info
                    .child(muted("符号详情", p))
                    .child(heading(&s.name, 16., p))
                    .child(muted(s.location(), p))
                    .child(muted(
                        format!(
                            "{} 调用者 · {} 被调用者",
                            d.calls[i].incoming.len(),
                            d.calls[i].outgoing.len()
                        ),
                        p,
                    ));
                if let Some(site) = &g.detail.site {
                    info = info
                        .child(heading("证据源码", 14., p))
                        .child(muted(site, p))
                        .child(g.detail.source.render(p));
                }
                if !g.navigation.has_route()
                    && d.calls[i].incoming.len().max(d.calls[i].outgoing.len())
                        > canvas::NEIGHBOR_LIMIT
                {
                    info = info.child(muted(
                        format!(
                            "画布每个方向显示前 {} 个调用邻居，路径查询使用完整关系。",
                            canvas::NEIGHBOR_LIMIT
                        ),
                        p,
                    ));
                }
                info = info
                    .children((!g.navigation.has_route()).then(|| {
                        button("graph-expand", "展开邻居", Btn::Secondary, p).on_click(cx.listener(
                            move |this, _, _, cx| {
                                if let Some(d) = &this.graph.data {
                                    this.network.update(cx, |net, cx| {
                                        net.merge(d.neighborhood(i), Some(&i.to_string()), cx)
                                    });
                                    cx.notify();
                                }
                            },
                        ))
                    }))
                    .child(self.navigation_panel(d, i, p, cx))
                    .child(self.gaps_panel(d, i, p, cx));
            }
            View::Impact => {
                info = info
                    .child(muted("变更影响", p))
                    .child(heading(&changes[i].0, 16., p))
                    .child(muted(&changes[i].1, p))
                    .child(muted(&g.detail.note, p));
                if let Some(n) = g.inspected
                    && Some(n) != changes[i].2
                {
                    info = info
                        .child(heading(&d.symbols[n].name, 14., p))
                        .child(muted(d.symbols[n].location(), p))
                        .child(
                            button("inspect-impact", "探索该符号 →", Btn::Secondary, p).on_click(
                                cx.listener(move |this, _, w, cx| {
                                    this.graph_search.update(cx, |s, cx| s.set_value("", w, cx));
                                    this.select_graph(View::Explore, n, cx);
                                }),
                            ),
                        );
                }
            }
        }
        if view != View::Architecture && g.detail.site.is_none() && !g.detail.source.text.is_empty()
        {
            info = info
                .child(heading(
                    if view == View::Impact {
                        "变更源码"
                    } else {
                        "源码"
                    },
                    14.,
                    p,
                ))
                .child(g.detail.source.render(p));
        }
        let inspector = div()
            .id(("graph-body", g.request as usize))
            .size_full()
            .min_h(px(0.))
            .overflow_y_scrollbar()
            .child(info);
        let layout = self.graph_split(left, inspector, cx);
        page.child(layout).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::hash::{DefaultHasher, Hash, Hasher};

    fn graph_fingerprint(graph: &Graph) -> u64 {
        let mut hasher = DefaultHasher::new();
        graph.import_files.hash(&mut hasher);
        graph.modules.hash(&mut hasher);
        let mut ids: Vec<_> = graph.ids.iter().collect();
        ids.sort_by_key(|(id, _)| id.as_str());
        for (id, &index) in ids {
            let symbol = &graph.symbols[index];
            (
                id,
                &symbol.name,
                &symbol.path,
                symbol.start,
                symbol.end,
                symbol.test,
            )
                .hash(&mut hasher);
        }
        for (pair, sites) in &graph.relation_sites {
            pair.hash(&mut hasher);
            for site in sites {
                (
                    &site.kind,
                    site.line,
                    &site.evidence_path,
                    &site.resolution,
                    site.confidence.map(f64::to_bits),
                    &site.provenance,
                )
                    .hash(&mut hasher);
            }
        }
        graph.architecture_analysis.community_of.hash(&mut hasher);
        graph.symbol_hubs.hash(&mut hasher);
        for (idx, links) in graph.dependencies.iter().enumerate() {
            idx.hash(&mut hasher);
            links.outgoing.hash(&mut hasher);
        }
        for cycle in &graph.import_cycles {
            cycle.members.hash(&mut hasher);
            cycle.path.hash(&mut hasher);
        }
        hasher.finish()
    }

    #[test]
    fn missing_repository_and_first_commit_have_distinct_recovery() -> anyhow::Result<()> {
        let repo = tempfile::tempdir()?;
        let root = repo.path();
        let load = || Graph::load(MemoraService::open(":memory:", root)?);
        let error = load().err().expect("no Git repository");
        assert!(error.to_string().contains("Git 仓库"));
        assert!(
            std::process::Command::new("git")
                .current_dir(root)
                .args(["init", "-q"])
                .status()?
                .success()
        );
        let error = load().err().expect("no HEAD yet");
        assert!(error.to_string().contains("首次提交"));
        Ok(())
    }

    #[test]
    fn committed_graph_connects_directories_symbols_changes_and_tests() -> anyhow::Result<()> {
        let repo = tempfile::tempdir()?;
        let root = repo.path();
        let git = |args: &[&str]| {
            assert!(
                std::process::Command::new("git")
                    .current_dir(root)
                    .args([
                        "-c",
                        "user.name=Test",
                        "-c",
                        "user.email=test@example.org",
                        "-c",
                        "commit.gpgsign=false"
                    ])
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&["init", "-q"]);
        std::fs::create_dir(root.join("src"))?;
        std::fs::create_dir(root.join("tests"))?;
        std::fs::write(root.join("src/lib.py"), "def target():\n    return 1\n")?;
        std::fs::write(
            root.join("tests/test_check.py"),
            "from src.lib import target\ndef caller():\n    target()\n    external_endpoint()\ndef test_check():\n    caller()\n",
        )?;
        std::fs::write(
            root.join("src/ring.py"),
            "from tests.loop import beta\ndef alpha():\n    return beta()\n",
        )?;
        std::fs::write(
            root.join("tests/loop.py"),
            "from src.ring import alpha\ndef beta():\n    return alpha()\n",
        )?;
        std::fs::write(root.join("lib.py"), "def unrelated():\n    return 99\n")?;
        git(&["add", "."]);
        git(&["commit", "-qm", "first"]);
        std::fs::write(root.join("src/lib.py"), "def target():\n    return 2\n")?;
        git(&["commit", "-qam", "second"]);
        std::fs::write(root.join("src/lib.py"), "uncommitted")?;
        // An empty subdirectory still resolves the parent HEAD. Its graph
        // must not inherit the parent's source nodes or present empty tools.
        std::fs::create_dir(root.join("empty"))?;
        let empty = Graph::load(MemoraService::open(":memory:", root.join("empty"))?)?;
        assert!(empty.empty());
        empty.load_changes()?;
        assert!(empty.changes().is_empty());
        let nested = Graph::load(MemoraService::open(":memory:", root.join("src"))?)?;
        assert!(!nested.empty());
        let nested_target = nested
            .symbols
            .iter()
            .position(|s| s.name == "target")
            .expect("nested target");
        assert!(
            nested
                .detail(nested_target, false)?
                .source
                .text
                .contains("return 2")
        );
        let alpha = nested
            .symbols
            .iter()
            .position(|s| s.name == "alpha")
            .expect("nested alpha");
        assert_eq!(nested.call_gaps(alpha)?.outgoing.total, 1);
        let storage = tempfile::tempdir()?;
        let db = storage.path().join("code.sqlite");
        let service = MemoraService::open(&db, root)?;
        service.engine().code_index().refresh()?;
        let d = Graph::load(service)?;
        assert!(
            d.changes.get().is_none(),
            "architecture loading must not compute the commit diff"
        );
        let warm = Graph::load(MemoraService::open(&db, root)?)?;
        assert_eq!(graph_fingerprint(&d), graph_fingerprint(&warm));
        assert!(warm.changes.get().is_none());
        assert_eq!(d.modules, [".", "src", "tests"]);
        let (src, tests) = (1, 2);
        assert!(d.dependencies[tests].outgoing.contains_key(&src));
        d.load_changes()?;
        let target = d.changes()[0].2.expect("target");
        assert_eq!(d.symbols[target].name, "target");
        assert_eq!(d.calls[target].incoming.len(), 1);
        let detail = d.detail(target, true)?;
        assert!(detail.source.text.contains("return 2"));
        let overview = d.architecture();
        assert_eq!(overview.nodes.len(), 3);
        assert!(
            overview
                .edges
                .iter()
                .any(|edge| edge.source == tests.to_string() && edge.target == src.to_string())
        );
        let calls = d.neighborhood(target);
        assert_eq!(calls.nodes.len(), 2);
        assert_eq!(calls.edges.len(), 1);
        let impact = d.impact_map(target, &detail);
        assert_eq!(impact.nodes.len(), 3);
        let caller = calls.edges[0].source.clone();
        let caller_index: usize = caller.parse()?;
        let test = d
            .symbols
            .iter()
            .position(|s| s.name == "test_check")
            .expect("test");
        let route = analysis::shortest_path(&d.calls, test, target, true, 12).expect("call chain");
        assert_eq!(route, [test, caller_index, target]);
        let map = d.route_map(&route, true);
        assert_eq!(map.nodes.len(), 3);
        assert_eq!(map.edges.len(), 2);
        assert!(
            d.relation_sites[&(caller_index, target)]
                .iter()
                .any(|site| site.is_call() && site.line == Some(3))
        );
        assert!(analysis::shortest_path(&d.calls, target, test, true, 12).is_none());
        let reverse = analysis::shortest_path(&d.relationships, target, test, false, 12)
            .expect("semantic path");
        let reverse_map = d.route_map(&reverse, false);
        assert_eq!(reverse_map.nodes.len(), reverse.len());
        assert!(reverse_map.edges.iter().all(|edge| {
            let a = edge.source.parse::<usize>().unwrap();
            let b = edge.target.parse::<usize>().unwrap();
            d.relationships[a].outgoing.contains_key(&b)
        }));
        let gaps = d.call_gaps(caller_index)?;
        assert_eq!(gaps.outgoing.total, 1);
        assert_eq!(gaps.incoming.total, 0);
        assert_eq!(d.call_gaps(caller_index)?.outgoing.total, 1);
        assert_eq!(d.architecture_analysis.community_of.len(), d.modules.len());
        assert_eq!(d.architecture_analysis.communities.len(), 2);
        assert!(d.isolated(0));
        assert_ne!(d.architecture_group(0), d.architecture_group(src));
        assert_eq!(d.architecture_analysis.cycles.len(), 1);
        assert_eq!(d.import_cycles.len(), 1);
        let cycle = &d.import_cycles[0].path;
        assert_eq!(cycle.first(), cycle.last());
        assert_eq!(cycle.len(), 3);
        let paths: HashSet<_> = cycle.iter().map(|&i| d.import_files[i].as_str()).collect();
        assert_eq!(paths, HashSet::from(["src/ring.py", "tests/loop.py"]));
        assert!(
            impact.edges.iter().any(|edge| edge.target == caller),
            "indirect test should lead to its caller"
        );
        assert!(impact.nodes.iter().any(|node| node.category == "关联测试"));
        assert!(
            detail
                .affected
                .iter()
                .any(|(label, n)| label == "关联测试" && d.symbols[*n].name == "test_check"),
            "{:?}",
            detail.affected
        );
        Ok(())
    }

    #[test]
    #[ignore = "loads a real checkout; set MEMORA_GRAPH_REPO and optional MEMORA_GRAPH_FROM / MEMORA_GRAPH_TO (path#symbol)"]
    fn inspect_checkout() -> anyhow::Result<()> {
        let root = std::env::var("MEMORA_GRAPH_REPO")
            .unwrap_or(std::fs::canonicalize("..")?.display().to_string());
        let db = std::env::var("MEMORA_GRAPH_DB").unwrap_or(":memory:".into());
        let start = std::time::Instant::now();
        let service = MemoraService::open(&db, &root)?;
        let opened_ms = start.elapsed().as_millis();
        if std::env::var("MEMORA_GRAPH_PREINDEX_ONLY").as_deref() == Ok("1") {
            anyhow::ensure!(
                db != ":memory:",
                "preindex requires a persistent MEMORA_GRAPH_DB"
            );
            let index_start = std::time::Instant::now();
            let report = service.engine().code_index().refresh()?;
            eprintln!(
                "preindex {} · {} symbols · {} parsed · {} blob hits · {} ms",
                root,
                report.symbols,
                report.parsed,
                report.blob_hits,
                index_start.elapsed().as_millis()
            );
            return Ok(());
        }
        let d = Graph::load(service)?;
        let load_ms = start.elapsed().as_millis();
        eprintln!(
            "{} HEAD {} · {} files · {} modules · {} symbols · {} call pairs · {} semantic pairs · {} ms (open {} ms)",
            d.root,
            d.rev,
            d.import_files.len(),
            d.modules.len(),
            d.symbols.len(),
            d.calls.iter().map(|c| c.outgoing.len()).sum::<usize>(),
            d.relationships
                .iter()
                .map(|c| c.outgoing.len())
                .sum::<usize>(),
            load_ms,
            opened_ms
        );
        assert!(d.changes.get().is_none());
        eprintln!("graph fingerprint {:016x}", graph_fingerprint(&d));
        eprintln!(
            "communities={} directory_cycle_groups={} import_cycle_groups={}",
            d.architecture_analysis.communities.len(),
            d.architecture_analysis.cycles.len(),
            d.import_cycles.len()
        );
        for &hub in d.architecture_analysis.hubs.iter().take(3) {
            eprintln!(
                "directory hub {} · {} neighbors · {}",
                d.modules[hub],
                analysis::degree(&d.dependencies[hub], hub, |_| true).0,
                d.community_label(hub)
            );
        }
        for &hub in d.symbol_hubs.iter().take(3) {
            eprintln!(
                "symbol hub {} · {} · {} neighbors",
                d.symbols[hub].name,
                d.symbols[hub].location(),
                analysis::degree(&d.calls[hub], hub, |_| true).0
            );
            assert!(d.neighborhood(hub).nodes.len() <= 1 + 2 * canvas::NEIGHBOR_LIMIT);
        }
        for cycle in d.architecture_analysis.cycles.iter().take(2) {
            assert!(
                cycle
                    .path
                    .windows(2)
                    .all(|edge| d.dependencies[edge[0]].outgoing.contains_key(&edge[1]))
            );
            eprintln!(
                "directory cycle: {}",
                cycle
                    .path
                    .iter()
                    .map(|&i| d.modules[i].as_str())
                    .collect::<Vec<_>>()
                    .join(" → ")
            );
        }
        for cycle in d.import_cycles.iter().take(2) {
            eprintln!(
                "import cycle: {}",
                cycle
                    .path
                    .iter()
                    .map(|&i| d.import_files[i].as_str())
                    .collect::<Vec<_>>()
                    .join(" → ")
            );
        }
        assert!(d.dependencies.iter().any(|l| !l.outgoing.is_empty()));
        assert_eq!(d.architecture_analysis.community_of.len(), d.modules.len());
        assert_eq!(d.architecture().nodes.len(), d.modules.len());
        if let (Ok(from), Ok(to)) = (
            std::env::var("MEMORA_GRAPH_FROM"),
            std::env::var("MEMORA_GRAPH_TO"),
        ) {
            let find = |value: &str| {
                let (path, name) = value.split_once('#').expect("path#symbol");
                let matches: Vec<_> = d
                    .symbols
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.path == path && s.short_name == name)
                    .map(|(i, _)| i)
                    .collect();
                assert_eq!(matches.len(), 1, "unique symbol {value}");
                matches[0]
            };
            let a = find(&from);
            let b = find(&to);
            let route =
                analysis::shortest_path(&d.calls, a, b, true, 12).expect("resolved call chain");
            assert_eq!(d.route_map(&route, true).edges.len(), route.len() - 1);
            eprintln!(
                "call chain: {}",
                route
                    .iter()
                    .map(|&i| d.symbols[i].name.as_str())
                    .collect::<Vec<_>>()
                    .join(" → ")
            );
            for step in route.windows(2) {
                let site = d.relation_sites[&(step[0], step[1])]
                    .iter()
                    .find(|site| site.is_call())
                    .expect("call site");
                eprintln!(
                    "  {}:{} · {} · {:?}",
                    d.symbols[step[0]].path,
                    site.line.unwrap_or_default(),
                    site.provenance,
                    site.confidence
                );
                assert!(site.line.is_some());
            }
            if std::env::var("MEMORA_GRAPH_LOAD_ONLY").as_deref() != Ok("1") {
                let start = std::time::Instant::now();
                let report = d.call_gaps(a)?;
                eprintln!(
                    "AST call-gap review of {} · {} same-name candidates · {} outgoing candidates · {} ms",
                    d.symbols[a].name,
                    report.incoming.total,
                    report.outgoing.total,
                    start.elapsed().as_millis()
                );
            }
        }
        if std::env::var("MEMORA_GRAPH_LOAD_ONLY").as_deref() != Ok("1") {
            let start = std::time::Instant::now();
            d.load_changes()?;
            eprintln!(
                "deferred impact · {} changes · {} mapped · {} ms",
                d.changes().len(),
                d.changes().iter().filter(|c| c.2.is_some()).count(),
                start.elapsed().as_millis()
            );
            if let Some(i) = d.changes().iter().find_map(|c| c.2) {
                eprintln!("{} {}", d.symbols[i].name, d.detail(i, true)?.note);
            }
        }
        Ok(())
    }
}
