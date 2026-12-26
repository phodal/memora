mod patterns;
use super::*;
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Default)]
pub(in crate::studio) struct Discovery {
    pub(super) open: bool,
    serial: u64,
    catalog: Value,
    patterns: Option<Value>,
    context: Option<(i64, Value)>,
    saved: bool,
    selected: BTreeSet<String>,
    expanded: BTreeSet<String>,
    confirm: Option<String>,
    semantic: bool,
    channel: Option<&'static str>,
    target: Option<String>,
    busy: bool,
    note: String,
}
impl Discovery {
    pub(in crate::studio) fn close(&mut self) {
        *self = Self {
            serial: self.serial + 1,
            ..Default::default()
        };
    }
}

impl Studio {
    pub(super) fn discover_sessions(&mut self, cx: &mut Context<Self>) {
        if self.discovery.busy {
            return;
        }
        self.discovery.close();
        self.discovery.open = true;
        self.discovery.busy = true;
        self.discovery.note = "正在查找本机会话…".into();
        cx.notify();
        let serial = self.discovery.serial;
        self.call(
            json!({"op":"session_catalog"}),
            cx,
            move |this, result, cx| {
                if serial != this.discovery.serial {
                    return;
                }
                this.discovery.busy = false;
                match result {
                    Ok(data) => {
                        let batch = data["batch"].clone();
                        let mut issues = vec![];
                        if data["skipped"] != 0 {
                            issues.push(format!("{} 个来源无可用目录", data["skipped"]));
                        }
                        if data["errors"] != 0 {
                            issues.push(format!("{} 个读取错误", data["errors"]));
                        }
                        this.discovery.note = issues.join(" · ");
                        this.discovery.catalog = data;
                        if batch["running"] == true {
                            this.track_sessions(Ok(batch), cx)
                        }
                    }
                    Err(e) => this.discovery.note = e,
                }
                cx.notify();
            },
        );
    }

    fn start_sessions(&mut self, cx: &mut Context<Self>) {
        if self.discovery.busy || self.discovery.selected.is_empty() {
            return;
        }
        self.discovery.busy = true;
        self.discovery.confirm = None;
        let serial = self.discovery.serial;
        self.call(
            json!({"op":"import_sessions","paths":self.discovery.selected}),
            cx,
            move |this, result, cx| {
                if serial == this.discovery.serial {
                    this.track_sessions(result, cx)
                }
            },
        );
        cx.notify();
    }
    fn track_sessions(&mut self, result: Result<Value, String>, cx: &mut Context<Self>) {
        let d = &mut self.discovery;
        d.busy = false;
        match result {
            Err(e) => d.note = e,
            Ok(v) => {
                let rows = v["results"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                if v["running"] == true {
                    d.busy = true;
                    d.note = format!(
                        "正在导入 · 目录 {}/{} · 当前来源 {}/{} · 新增 {} 条消息",
                        rows.len(),
                        v["total"],
                        v["processed"],
                        v["files"],
                        v["messages"]
                    );
                    let serial = d.serial;
                    self.later(
                        if v["processed"] == 0 { 100 } else { 250 },
                        cx,
                        move |this, cx| {
                            if serial != this.discovery.serial {
                                return;
                            }
                            this.call(
                                json!({"op":"session_progress"}),
                                cx,
                                move |this, result, cx| {
                                    if serial == this.discovery.serial {
                                        this.track_sessions(result, cx)
                                    }
                                },
                            );
                        },
                    );
                } else {
                    let messages = rows
                        .iter()
                        .filter_map(|r| r["messages"].as_i64())
                        .sum::<i64>();
                    let failed = rows
                        .iter()
                        .filter(|r| r["error"].is_string() || r["errors"].as_u64().unwrap_or(0) > 0)
                        .count();
                    d.note = format!("写入 {} 条消息", format::comma(messages));
                    if failed > 0 {
                        d.note.push_str(&format!(" · {failed} 个目录失败"));
                    }
                    if let Some(folders) = d.catalog["folders"].as_array_mut() {
                        for f in folders {
                            if rows
                                .iter()
                                .any(|r| r["path"] == f["path"] && r["error"].is_null())
                            {
                                f["imported"] = json!(true);
                            }
                        }
                    }
                    d.selected.retain(|path| {
                        rows.iter()
                            .any(|r| r["path"] == *path && r["error"].is_null() && r["errors"] == 0)
                    });
                    self.view = "records";
                    self.page_offset = 0;
                    self.load_projects(false, cx);
                }
            }
        }
        cx.notify();
    }

    fn detach_directory(&mut self, path: String, cx: &mut Context<Self>) {
        let d = &mut self.discovery;
        if d.busy {
            return;
        }
        if d.confirm.as_ref() != Some(&path) {
            d.confirm = Some(path);
            d.note = "再次点击确认撤回非归档会话证据。保留原文件和审核记录。".into();
            cx.notify();
            return;
        }
        d.busy = true;
        let serial = d.serial;
        self.call(
            json!({"op":"detach_sessions","path":path}),
            cx,
            move |this, result, cx| {
                if serial != this.discovery.serial {
                    return;
                }
                this.discovery.busy = false;
                this.discovery.confirm = None;
                match result {
                    Ok(_) => this.discover_sessions(cx),
                    Err(e) => this.discovery.note = e,
                }
                cx.notify();
            },
        );
    }

    pub(super) fn session_picker(&self, p: Palette, cx: &mut Context<Self>) -> gpui_kit::Div {
        let d = &self.discovery;
        if let Some(data) = &d.patterns {
            return self.pattern_cards(data, p, cx);
        }
        let mut marks = theme::h(10.);
        if let Some(agents) = d.catalog["agents"].as_object() {
            for (agent, n) in agents {
                marks = marks.child(theme::h(5.).child(theme::agent_mark(agent, 22.)).child(
                    theme::muted(
                        format!(
                            "{} {}",
                            format::agent(agent),
                            format::comma(n.as_i64().unwrap_or(0))
                        ),
                        p,
                    ),
                ));
            }
        }
        let mut listing = theme::v(5.);
        let folders = d.catalog["folders"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let chosen = folders
            .iter()
            .filter(|f| d.selected.contains(f["path"].as_str().unwrap_or_default()))
            .collect::<Vec<_>>();
        let can_extract = chosen.iter().all(|f| f["imported"] == true)
            && chosen
                .iter()
                .filter_map(|f| f["repository"].as_str())
                .collect::<BTreeSet<_>>()
                .len()
                >= 2;
        let home = d.catalog["home"].as_str().unwrap_or_default();
        let local_label = |path: &str| {
            path.strip_prefix(home)
                .filter(|s| s.starts_with('/'))
                .map(|suffix| format!("~{suffix}"))
                .unwrap_or_else(|| path.to_owned())
        };
        let mut groups = Vec::new();
        for f in folders {
            if !groups.contains(&&f["repository"]) {
                groups.push(&f["repository"]);
            }
        }
        if folders.is_empty() && !d.busy {
            listing = listing.child(theme::muted(
                "未找到可导入的会话，可以直接打开项目文件夹。",
                p,
            ));
        }
        for repo in &groups {
            let members = folders
                .iter()
                .enumerate()
                .filter(|(_, f)| &f["repository"] == *repo)
                .collect::<Vec<_>>();
            let key = repo.as_str().unwrap_or_default().to_owned();
            let expanded = d.expanded.contains(&key);
            if members.len() > 1 {
                let count = members
                    .iter()
                    .filter_map(|(_, f)| f["sessions"].as_i64())
                    .sum();
                let label = if expanded { "收起" } else { "展开" };
                let button = theme::button(
                    format!("group-{}", members[0].0),
                    format!("{label} {} 个目录", members.len()),
                    Btn::Ghost,
                    p,
                );
                listing = listing.child(
                    theme::h(8.)
                        .child(
                            theme::muted(
                                format!("{} · {} 个会话", local_label(&key), format::comma(count)),
                                p,
                            )
                            .flex_1()
                            .truncate(),
                        )
                        .child(button.on_click(cx.listener(move |this, _, _, cx| {
                            let d = &mut this.discovery;
                            if !d.expanded.remove(&key) {
                                d.expanded.insert(key.clone());
                            }
                            cx.notify();
                        }))),
                );
            }
            for (index, (i, f)) in members.into_iter().enumerate() {
                if index > 0
                    && !expanded
                    && !d.selected.contains(f["path"].as_str().unwrap_or_default())
                {
                    continue;
                }
                let path = f["path"].as_str().unwrap_or_default().to_owned();
                let selected = d.selected.contains(&path);
                let toggle = path.clone();
                let mut row = theme::h(12.)
                    .id(format!("dir-{i}"))
                    .flex_1()
                    .min_w(px(0.))
                    .p(px(10.))
                    .rounded(px(theme::Radius::ROW))
                    .cursor_pointer()
                    .bg(if selected { p.hover() } else { p.glass() })
                    .child(theme::check(selected, p))
                    .child(
                        theme::v(2.)
                            .flex_1()
                            .min_w(px(0.))
                            .child(theme::heading(
                                f["name"].as_str().unwrap_or_default(),
                                15.,
                                p,
                            ))
                            .child(theme::muted(local_label(&path), p).truncate()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let d = &mut this.discovery;
                        if d.busy {
                            return;
                        }
                        d.confirm = None;
                        if !d.selected.remove(&toggle) {
                            d.selected.insert(toggle.clone());
                        }
                        cx.notify();
                    }));
                if let Some(agents) = f["agents"].as_object() {
                    for agent in agents.keys() {
                        row = row.child(theme::agent_mark(agent, 20.));
                    }
                }
                row = row.child(theme::muted(format!("{} 个会话", f["sessions"]), p));
                let mut row = theme::h(6.).child(row);
                if f["imported"] == true {
                    let label = if d.confirm.as_ref() == Some(&path) {
                        "确认撤回"
                    } else {
                        "撤回"
                    };
                    row = row.child(
                        theme::button(format!("detach-{i}"), label, Btn::Danger, p).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.detach_directory(path.clone(), cx)
                            }),
                        ),
                    );
                }
                listing = listing.child(row);
            }
        }
        theme::pane(false, p)
            .size_full()
            .p(px(24.))
            .gap(px(14.))
            .child(
                theme::h(8.)
                    .child(
                        theme::heading(
                            format!(
                                "本机会话 · {} 个项目 · {} 个目录",
                                groups.len(),
                                folders.len()
                            ),
                            23.,
                            p,
                        )
                        .flex_1(),
                    )
                    .child(theme::button("saved-patterns","跨项目记忆",Btn::Secondary,p)
                        .on_click(cx.listener(|this,_,_,cx|this.request_patterns(json!({"op":"saved_patterns"}),true,cx))))
                    .child(
                        theme::icon_button(
                            "rescan-sessions",
                            "refresh",
                            "重新扫描",
                            Btn::Secondary,
                            p,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.discover_sessions(cx))),
                    )
                    .child(
                        theme::button("close-catalog", "返回", Btn::Ghost, p)
                            .on_click(cx.listener(|this, _, _, cx| this.go_home(cx))),
                    ),
            )
            .child(marks.child(theme::muted("按活跃度排序", p)).flex_wrap())
            .child(
                div()
                    .id("session-list")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scrollbar()
                    .child(listing),
            )
            .child(
                theme::h(10.)
                    .child(theme::muted(d.note.clone(), p).flex_1())
                    .when(can_extract, |row|row.child(theme::button("find-patterns","提炼共同经验",Btn::Secondary,p)
                        .on_click(cx.listener(|this,_,_,cx|this.request_patterns(json!({"op":"session_patterns","paths":this.discovery.selected}),false,cx)))))
                    .child(
                        theme::button(
                            "import-sessions",
                            format!("导入所选会话（{}）", d.selected.len()),
                            Btn::Primary,
                            p,
                        )
                        .when(d.busy || d.selected.is_empty(), |b| b.opacity(0.5))
                        .on_click(cx.listener(|this, _, _, cx| this.start_sessions(cx))),
                    ),
            )
    }
}
