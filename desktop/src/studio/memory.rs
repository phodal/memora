//! Project memory. Copy follows `web/brief.js`.
use super::format;
use super::theme::{self, Btn, Palette};
use super::{Studio, StudioEvent};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px, rgba,
};
use serde_json::Value;

const SHELVES: &[(&str, &str, &str)] = &[
    ("today", "sun", "今日"),
    ("pending", "star", "整理建议"),
    ("conflict", "filter", "需要确认"),
    ("active", "book", "知识库"),
    ("timeline", "clock", "时间线"),
    ("archive", "inbox", "已归档"),
];

impl Studio {
    pub(crate) fn memory(
        &mut self,
        narrow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let groups = self.groups();
        let current = self.current().cloned().unwrap_or(Value::Null);
        let run = self.brief["run"].clone();
        let records = current["records"].as_i64().unwrap_or(0);
        let available = current["available"].as_bool().unwrap_or(false);
        let chat_ready = self.model_status["chat"]["model"]
            .as_str()
            .is_some_and(|name| !name.is_empty());
        let embed_ready = self.model_status["embedding"]["error"].as_str().is_none()
            && self.model_status.get("embedding").is_some();
        let chat_error = self.model_status["chat"]["error"]
            .as_str()
            .map(str::to_owned);
        let show_embed = run.is_object() || records > 0;
        let show_rescan = available && (run.is_object() || records > 0);
        let show_organize = run.is_object() && available;
        let label = format::project_label(&self.projects, self.project);
        let mut shelves = theme::v(4.);
        for (key, symbol, title) in SHELVES {
            if *key == "conflict" && groups.conflict.is_empty() {
                continue;
            }
            let count = match *key {
                "pending" => groups.pending.len(),
                "conflict" => groups.conflict.len(),
                "active" => groups.active.len(),
                "archive" => groups.archive.len(),
                _ => 0,
            };
            let count = if matches!(*key, "today" | "timeline") {
                None
            } else {
                Some(count.to_string())
            };
            let shelf = *key;
            shelves = shelves.child(
                theme::shelf_row(
                    format!("shelf-{key}"),
                    symbol,
                    *title,
                    count,
                    self.shelf == shelf,
                    p,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.shelf = shelf;
                    this.located = None;
                    cx.notify();
                })),
            );
        }
        let chat_blocked =
            self.busy || self.checking || chat_error.is_some() || self.model_status.is_null();
        let embed_blocked = self.busy || self.checking || !embed_ready;
        let sidebar = theme::v(12.)
            .w_full()
            .flex_1()
            .min_h(px(0.))
            .child(
                div()
                    .id("back-home")
                    .flex()
                    .items_center()
                    .gap(px(theme::Side::GAP))
                    .px(px(theme::Side::PAD))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| this.go_home(cx)))
                    .child(theme::icon_slot(
                        "folder",
                        p.accent_hex(),
                        22.,
                        theme::Side::SLOT,
                    ))
                    .child(theme::heading(label, 21., p).flex_1().line_clamp(1))
                    .child(theme::icon_slot(
                        "right",
                        p.soft_hex(),
                        14.,
                        theme::Side::SLOT,
                    )),
            )
            .child(shelves)
            .child(div().flex_1())
            .when(!self.code_status.is_empty(), |column| {
                column.child(
                    theme::muted(self.code_status.clone(), p)
                        .pl(px(theme::Side::LABEL))
                        .pr(px(4.))
                        .text_size(px(12.)),
                )
            })
            .child(self.stats_line(&run, p))
            .child(
                theme::side_button("connections", "clock", "同步与接入", Btn::Ghost, p)
                    .on_click(cx.listener(|this, _, _, cx| this.open_connect(cx))),
            )
            .child(
                theme::side_button("model-settings", "filter", "模型设置", Btn::Ghost, p)
                    .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx))),
            )
            .when(show_embed, |column| {
                column.child(
                    theme::side_button("embed", "search", "更新向量索引", Btn::Ghost, p)
                        .when(embed_blocked, |button| button.opacity(0.45))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !embed_blocked {
                                this.start_job("embed", cx);
                            }
                        })),
                )
            })
            .when(show_rescan, |column| {
                column.child(
                    theme::side_button("rescan", "inbox", "更新项目记录", Btn::Ghost, p)
                        .when(self.busy, |button| button.opacity(0.45))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if !this.busy {
                                this.start_job("scan", cx);
                            }
                        })),
                )
            })
            .when(show_organize, |column| {
                column.child(
                    theme::side_button("organize", "refresh", "重新整理", Btn::Secondary, p)
                        .when(chat_blocked, |button| button.opacity(0.45))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !chat_blocked {
                                this.start_job("consolidate", cx);
                            }
                        })),
                )
            })
            .child(
                theme::muted(self.model_line(), p)
                    .w_full()
                    .pl(px(theme::Side::LABEL))
                    .pr(px(4.))
                    .text_size(px(12.)),
            );
        let intro = self.brief["notes"]
            .as_array()
            .is_none_or(|notes| notes.is_empty())
            && self.events.is_empty()
            && !run.is_object()
            && self.shelf == "today";
        let pages = if intro {
            self.start_card(&current, records, chat_ready, p, cx)
        } else if self.shelf == "today" || self.shelf == "timeline" {
            self.overview(p, window, cx)
        } else {
            self.shelf_pages(&groups, p, window, cx)
        };
        let (head, accent, caption) = self.book_head(&groups, &run, records);
        let batch: Vec<i64> = if self.shelf == "pending" {
            groups
                .pending
                .iter()
                .filter(|note| note["ranked"].as_bool().unwrap_or(false))
                .filter_map(|note| note["memory"]["id"].as_i64())
                .collect()
        } else {
            Vec::new()
        };
        let marked = self.marked.len();
        let progress = self.progress.clone();
        div()
            .flex()
            .flex_col()
            .when(!narrow, |column| column.flex_row())
            .size_full()
            .gap(px(16.))
            .max_w(px(1200.))
            .mx_auto()
            .child(
                theme::pane(false, p)
                    .when(narrow, |pane| pane.w_full().h(px(166.)))
                    .when(!narrow, |pane| pane.w(px(256.)))
                    .flex_shrink_0()
                    .min_h(px(0.))
                    .p(px(12.))
                    .child(
                        div()
                            .id("memory-navigation")
                            .size_full()
                            .overflow_y_scrollbar()
                            .child(sidebar),
                    ),
            )
            .child(
                theme::pane(true, p)
                    .flex_1()
                    .min_w(px(0.))
                    .min_h(px(0.))
                    .when(!progress.is_empty(), |pane| {
                        pane.child(
                            div()
                                .px(px(24.))
                                .py(px(10.))
                                .bg(p.wash())
                                .text_size(px(13.))
                                .text_color(p.strong())
                                .child(progress),
                        )
                    })
                    .child(
                        div()
                            .px(px(28.))
                            .pt(px(22.))
                            .pb(px(16.))
                            .border_b(px(1.))
                            .border_color(p.line())
                            .child(theme::h(6.).child(theme::heading(head, 25., p)).when(
                                !accent.is_empty(),
                                |row| {
                                    row.child(
                                        div()
                                            .text_size(px(18.))
                                            .text_color(p.accent())
                                            .child(accent),
                                    )
                                },
                            ))
                            .child(theme::muted(caption, p).mt(px(4.))),
                    )
                    .child(
                        div()
                            .id("memory-pages")
                            .flex_1()
                            .min_h(px(0.))
                            .overflow_y_scrollbar()
                            .px(px(14.))
                            .py(px(8.))
                            .child(pages),
                    )
                    .when(!batch.is_empty(), |pane| {
                        let ids = batch.clone();
                        pane.child(
                            div()
                                .px(px(20.))
                                .py(px(14.))
                                .border_t(px(1.))
                                .border_color(p.line())
                                .bg(p.glass())
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .child(
                                    theme::button("pick-all", "全选建议", Btn::Ghost, p).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            if this.marked.len() == ids.len() {
                                                this.marked.clear();
                                            } else {
                                                this.marked = ids.clone();
                                            }
                                            cx.notify();
                                        }),
                                    ),
                                )
                                .child(div().flex_1())
                                .child(
                                    theme::icon_button(
                                        "adopt-selected",
                                        "check",
                                        format!(
                                            "采纳所选{}",
                                            if marked == 0 {
                                                String::new()
                                            } else {
                                                format!(" · {marked}")
                                            }
                                        ),
                                        Btn::Primary,
                                        p,
                                    )
                                    .when(marked == 0, |button| button.opacity(0.45))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if !this.marked.is_empty() {
                                                let ids = this.marked.clone();
                                                this.adopt(ids, cx);
                                            }
                                        },
                                    )),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    fn book_head(
        &self,
        groups: &super::data::Groups,
        run: &Value,
        records: i64,
    ) -> (String, String, String) {
        let now = format::now();
        match self.shelf {
            "today" => {
                let activity = self
                    .events
                    .iter()
                    .filter(|event| {
                        format::epoch(&event["at"]).is_some_and(|at| format::same_day(at, now))
                    })
                    .count();
                let recent = if run.is_object() {
                    format!(" · 最近整理于 {}", format::when(&run["at"], false))
                } else {
                    String::new()
                };
                (
                    "今日变化".into(),
                    format::when(&Value::from(now), true),
                    format!(
                        "已导入 {} 条记录 · 今天有 {activity} 条变动{recent}",
                        format::comma(records)
                    ),
                )
            }
            "timeline" => (
                "决策时间线".into(),
                String::new(),
                format!("最近 {} 条变动 · 点击查看证据与版本关系", self.events.len()),
            ),
            "pending" => (
                "整理建议".into(),
                groups.pending.len().to_string(),
                "手动提炼的摘要可逐条审核，模型建议可勾选后批量采纳。".into(),
            ),
            "conflict" => (
                "需要确认".into(),
                groups.conflict.len().to_string(),
                "同一件事出现了不同做法。采纳一条会归档另一条，也可以暂时保留分歧。".into(),
            ),
            "active" => (
                "知识库".into(),
                groups.active.len().to_string(),
                "在对话中试用已采纳的记忆，或打开记忆详情测试召回。".into(),
            ),
            _ => (
                "已归档".into(),
                groups.archive.len().to_string(),
                "已忽略、已撤回或来源失效的摘要不会进入上下文。".into(),
            ),
        }
    }

    fn model_line(&self) -> String {
        if self.model_status.is_null() {
            return "正在检测模型…".into();
        }
        format!(
            "对话 {} · 向量 {}",
            service_word(&self.model_status["chat"]),
            service_word(&self.model_status["embedding"])
        )
    }

    fn stats_line(&self, run: &Value, p: Palette) -> gpui_kit::Div {
        if !run.is_object() {
            return div();
        }
        let report = &run["report"];
        theme::muted(
            format!(
                "本机整理 · {}\n扫描 {} 条，过滤 {} 条，去重 {} 条。",
                format::when(&run["at"], true),
                format::comma(report["scanned"].as_i64().unwrap_or(0)),
                format::comma(report["skipped"].as_i64().unwrap_or(0)),
                format::comma(report["duplicates"].as_i64().unwrap_or(0))
            ),
            p,
        )
        .pl(px(theme::Side::LABEL))
        .pr(px(4.))
    }

    fn start_card(
        &mut self,
        current: &Value,
        records: i64,
        chat_ready: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let imported = records > 0;
        let last_scan = self.last_scan;
        let path = current["path"].as_str().unwrap_or("").to_string();
        let project_name = format::project_label(
            &self.projects,
            current["id"].as_i64().unwrap_or(self.project),
        );
        let title = if imported {
            if chat_ready {
                "整理项目记录".into()
            } else {
                "从资料库手动提炼".into()
            }
        } else if last_scan == Some(0) {
            "未找到可导入的记录".into()
        } else {
            project_name
        };
        let description = if imported {
            if chat_ready {
                "整理会合并重复经验，单独列出冲突。采纳后即可在对话中试用。"
            } else {
                "打开资料库，选择一条记录，点击「提炼」即可创建待审摘要。"
            }
        } else if last_scan == Some(0) {
            "检查项目目录中是否有 AGENTS.md、CLAUDE.md，或选择有本机会话的项目。"
        } else if chat_ready {
            "导入项目规则和本机会话。请确认下方服务在本机离线运行，再将记录交给它整理。"
        } else {
            "导入项目规则和本机会话，在资料库中查看和提炼原文。"
        };
        let chat = self.model_status["settings"]["chat"]
            .as_u64()
            .unwrap_or(memora::model::DEFAULT_CHAT_PORT as u64);
        let model = self.model_status["chat"]["model"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let endpoint = if model.is_empty() {
            "本机整理模型未连接".into()
        } else {
            format!("127.0.0.1:{chat} · {model}")
        };
        let blocked =
            self.busy || self.checking || self.model_status["chat"]["error"].as_str().is_some();
        div()
            .w_full()
            .max_w(px(520.))
            .mx_auto()
            .flex()
            .flex_col()
            .items_center()
            .text_center()
            .gap(px(12.))
            .child(theme::badge(
                "active",
                if imported {
                    "项目记忆"
                } else {
                    "本地项目"
                },
                p,
            ))
            .child(theme::heading(title, 28., p))
            .child(theme::muted(path, p))
            .child(div().child(description.to_string()))
            .child({
                let mut actions = theme::h(8.).flex_wrap().justify_center();
                if imported || (chat_ready && last_scan != Some(0)) {
                    if imported {
                        actions = actions.child(
                            theme::button(
                                "first-run",
                                "开始整理",
                                if chat_ready {
                                    Btn::Primary
                                } else {
                                    Btn::Secondary
                                },
                                p,
                            )
                            .when(blocked || !chat_ready, |button| button.opacity(0.45))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if chat_ready && !this.busy {
                                        this.start_job("consolidate", cx);
                                    }
                                },
                            )),
                        );
                    } else {
                        actions = actions.child(
                            theme::button("combined", "导入并整理", Btn::Primary, p)
                                .when(blocked, |button| button.opacity(0.45))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !blocked {
                                        this.start_job("scan_and_organize", cx);
                                    }
                                })),
                        );
                    }
                }
                if imported {
                    actions = actions.child(
                        theme::button(
                            "browse-imported",
                            "浏览资料库",
                            if chat_ready {
                                Btn::Secondary
                            } else {
                                Btn::Primary
                            },
                            p,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.show_inbox(cx))),
                    );
                } else {
                    let import_label = if last_scan == Some(0) {
                        "重新导入"
                    } else if chat_ready {
                        "仅导入"
                    } else {
                        "导入项目记录"
                    };
                    let primary = !chat_ready || last_scan == Some(0);
                    actions = actions.child(
                        theme::button(
                            "import",
                            import_label,
                            if primary {
                                Btn::Primary
                            } else {
                                Btn::Secondary
                            },
                            p,
                        )
                        .when(self.busy, |button| button.opacity(0.45))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if !this.busy {
                                this.start_job("scan", cx);
                            }
                        })),
                    );
                    actions = actions.child(
                        theme::button("change-project", "切换项目", Btn::Ghost, p)
                            .on_click(cx.listener(|this, _, _, cx| this.go_home(cx))),
                    );
                }
                actions
            })
            .when(!self.progress.is_empty(), |card| {
                card.child(theme::muted(self.progress.clone(), p))
            })
            .child(
                theme::h(8.)
                    .child(theme::icon("lock", p.soft_hex(), 14.))
                    .child(theme::muted(endpoint, p))
                    .child(
                        theme::button("probe-model", "重新检测", Btn::Ghost, p)
                            .on_click(cx.listener(|this, _, _, cx| this.check_models(None, cx))),
                    ),
            )
            .child(
                theme::button("manage-models", "管理本地模型", Btn::Quiet, p)
                    .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx))),
            )
    }

    fn overview(
        &mut self,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let groups = self.groups();
        let current = self.current().cloned().unwrap_or(Value::Null);
        let run = self.brief["run"].clone();
        let records = current["records"].as_i64().unwrap_or(0);
        let chat_ready = self.model_status["chat"]["model"]
            .as_str()
            .is_some_and(|name| !name.is_empty());
        let today = self.shelf == "today";
        let mut page = theme::v(14.);
        if today {
            let mut highlights = theme::h(12.);
            for (index, (key, symbol, label, count)) in [
                ("conflict", "filter", "需要确认", groups.conflict.len()),
                ("pending", "star", "整理建议", groups.pending.len()),
                ("active", "book", "已采纳", groups.active.len()),
            ]
            .into_iter()
            .enumerate()
            {
                let shelf = key;
                let color = match index {
                    0 => p.warn(),
                    2 => p.success(),
                    _ => p.strong(),
                };
                let icon_color = match index {
                    0 if p.dark => "#ffce86",
                    0 => "#895412",
                    2 if p.dark => "#83efc4",
                    2 => "#146844",
                    _ => p.accent_hex(),
                };
                let background = if index == 0 { p.warn_bg() } else { p.surface() };
                highlights = highlights.child(
                    div()
                        .id(format!("highlight-{key}"))
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(5.))
                        .p(px(16.))
                        .rounded(px(theme::Radius::CARD))
                        .bg(background)
                        .border_1()
                        .border_color(p.edge())
                        .cursor_pointer()
                        .when(count == 0, |card| card.opacity(0.45))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if count > 0 {
                                this.shelf = shelf;
                                cx.notify();
                            }
                        }))
                        .child(
                            theme::h(7.)
                                .text_color(color)
                                .child(theme::icon(symbol, icon_color, 16.))
                                .child(div().text_size(px(14.)).child(label)),
                        )
                        .child(
                            div()
                                .text_size(px(30.))
                                .font_weight(gpui_kit::FontWeight::BOLD)
                                .text_color(color)
                                .child(count.to_string()),
                        ),
                );
            }
            page = page.child(highlights);
            if let Some(pair) = groups.conflict.first() {
                let reason = pair
                    .first()
                    .and_then(|note| note["reason"].as_str())
                    .unwrap_or("")
                    .to_string();
                page = page.child(
                    div()
                        .id("priority")
                        .p(px(14.))
                        .rounded(px(theme::Radius::CARD))
                        .bg(p.warn_bg())
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.shelf = "conflict";
                            cx.notify();
                        }))
                        .child(theme::muted("待你决定", p))
                        .child(theme::heading(reason, 16., p)),
                );
            }
            if !groups.pending.is_empty() {
                page = page.child(theme::heading("优先审核", 16., p));
                for note in groups.pending.iter().take(3) {
                    page = page.child(self.note_card(note, false, p, window, cx));
                }
            }
            if groups.pending.is_empty()
                && groups.conflict.is_empty()
                && groups.active.is_empty()
                && run.is_object()
            {
                page = page.child(theme::muted(
                    "本轮没有待审建议，可以在资料库查看原文并手动提炼。",
                    p,
                ));
            }
            if run.is_object() {
                let report = &run["report"];
                let scanned = report["scanned"].as_i64().unwrap_or(0).max(1) as f32;
                let excerpts = report["excerpts"].as_i64().unwrap_or(0) as f32 / scanned;
                let duplicates = report["duplicates"].as_i64().unwrap_or(0) as f32 / scanned;
                page = page.child(
                    div()
                        .p(px(16.))
                        .rounded(px(theme::Radius::CARD))
                        .bg(p.surface())
                        .border_1()
                        .border_color(p.edge())
                        .child(
                            theme::h(8.)
                                .child(theme::heading("上次整理", 15., p).flex_1())
                                .child(theme::muted(
                                    format!(
                                        "{} 条原文被引用",
                                        format::comma(report["sources"].as_i64().unwrap_or(0))
                                    ),
                                    p,
                                )),
                        )
                        .child(
                            div()
                                .mt(px(12.))
                                .h(px(7.))
                                .rounded(px(9.))
                                .bg(p.line())
                                .flex()
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui_kit::relative(excerpts))
                                        .bg(p.accent()),
                                )
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui_kit::relative(duplicates))
                                        .bg(rgba(0xb4bcffff)),
                                ),
                        )
                        .child(
                            theme::muted(
                                format!(
                                    "扫描 {} · 阅读 {} · 去重 {} · 过滤 {} · 沿用 {} 组决定",
                                    format::comma(report["scanned"].as_i64().unwrap_or(0)),
                                    format::comma(report["excerpts"].as_i64().unwrap_or(0)),
                                    format::comma(report["duplicates"].as_i64().unwrap_or(0)),
                                    format::comma(report["skipped"].as_i64().unwrap_or(0)),
                                    report["retained"].as_i64().unwrap_or(0)
                                ),
                                p,
                            )
                            .mt(px(8.)),
                        ),
                );
            } else if current["available"].as_bool().unwrap_or(false) {
                page = page.child(self.start_card(&current, records, chat_ready, p, cx));
            }
            page = page.child(
                theme::h(8.)
                    .child(theme::heading("最近变化", 16., p).flex_1())
                    .child(
                        theme::button("all-changes", "查看全部", Btn::Ghost, p).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.shelf = "timeline";
                                cx.notify();
                            }),
                        ),
                    ),
            );
        }
        let events: Vec<Value> = if today {
            self.events.iter().take(6).cloned().collect()
        } else {
            self.events.clone()
        };
        if events.is_empty() {
            page = page.child(theme::muted("提炼和审核后的变化会显示在这里。", p));
        }
        for event in events {
            let id = event["id"].as_i64().unwrap_or(0);
            let action = event["action"].as_str().unwrap_or("");
            let label = match action {
                "proposed" => "整理建议",
                "pending" => "重新考虑",
                "active" => "已采纳",
                "rejected" => "已忽略",
                "revoked" => "已撤回",
                "superseded" => "已替代",
                other => other,
            };
            let title = event["title"]
                .as_str()
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| event["content"].as_str().unwrap_or(""))
                .to_string();
            page = page.child(
                div()
                    .id(format!("moment-{id}-{}", event["at"].as_i64().unwrap_or(0)))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .py(px(6.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.inspect(id, cx)))
                    .child(theme::muted(format::when(&event["at"], true), p))
                    .child(theme::badge(action, label, p))
                    .child(div().flex_1().line_clamp(1).child(title))
                    .child(theme::muted(format!("#{id}"), p)),
            );
        }
        page
    }

    fn shelf_pages(
        &mut self,
        groups: &super::data::Groups,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let mut page = theme::v(12.);
        if self.shelf == "conflict" {
            if groups.conflict.is_empty() {
                page = page.child(theme::empty("check", "没有待确认的分歧", "", p));
            }
            for (index, pair) in groups.conflict.iter().enumerate() {
                let reason = pair
                    .first()
                    .and_then(|note| note["reason"].as_str())
                    .unwrap_or("")
                    .to_string();
                let mut section = theme::v(8.)
                    .p(px(12.))
                    .rounded(px(theme::Radius::CARD))
                    .bg(p.surface())
                    .border_1()
                    .border_color(p.edge())
                    .child(theme::heading(reason, 16., p));
                for note in pair {
                    section = section.child(self.note_card(note, true, p, window, cx));
                }
                page = page.child(div().id(format!("contrast-{index}")).child(section));
            }
        } else {
            let notes: &[Value] = match self.shelf {
                "pending" => &groups.pending,
                "active" => &groups.active,
                _ => &groups.archive,
            };
            if notes.is_empty() {
                let (symbol, empty_title) = match self.shelf {
                    "pending" => ("check", "暂无待采纳的建议"),
                    "active" => ("check", "暂无已采纳的记忆"),
                    _ => ("check", "归档为空"),
                };
                page = page.child(theme::empty(symbol, empty_title, "", p)).child(
                    theme::button("browse-records", "浏览资料库", Btn::Secondary, p)
                        .on_click(cx.listener(|this, _, _, cx| this.show_inbox(cx))),
                );
            }
            for note in notes {
                page = page.child(self.note_card(note, false, p, window, cx));
            }
        }
        page
    }

    fn note_card(
        &mut self,
        note: &Value,
        pair: bool,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let memory = note["memory"].clone();
        let id = memory["id"].as_i64().unwrap_or(0);
        let state = memory["state"].as_str().unwrap_or("").to_string();
        let kind = memory["kind"].as_str().unwrap_or("");
        let title = note["title"].as_str().unwrap_or("").to_string();
        let content = memory["content"].as_str().unwrap_or("").to_string();
        let sources = note["sources"].as_array().cloned().unwrap_or_default();
        let ranked = note["ranked"].as_bool().unwrap_or(false);
        let pinned = note["pinned"].as_bool().unwrap_or(false);
        let feedback = note["feedback"].as_i64().unwrap_or(0);
        let replaces = memory["replaces"].as_i64();
        let heading = if !title.is_empty() {
            title
        } else if !sources.is_empty() {
            "手动提炼".into()
        } else {
            format::kind(kind).to_string()
        };
        let located = self.located == Some(id);
        let open = self.open_quotes.contains(&id);
        let check = self.shelf == "pending" && ranked && !pair;
        let marked = self.marked.contains(&id);
        let mut card = div()
            .id(format!("note-{id}"))
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(14.))
            .pt(px(16.))
            .pb(px(14.))
            .rounded(px(theme::Radius::CARD))
            .border_1()
            .border_color(p.edge())
            .bg(if located || marked {
                p.wash()
            } else {
                p.surface()
            })
            .child(
                theme::h(8.)
                    .when(check, |row| {
                        row.child(
                            div()
                                .id(format!("mark-{id}"))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(index) =
                                        this.marked.iter().position(|item| *item == id)
                                    {
                                        this.marked.remove(index);
                                    } else {
                                        this.marked.push(id);
                                    }
                                    cx.notify();
                                }))
                                .child(theme::check(marked, p)),
                        )
                    })
                    .child(
                        div()
                            .size(px(8.))
                            .rounded_full()
                            .bg(theme::kind_color(kind, p)),
                    )
                    .child(theme::heading(heading, 15., p).flex_1().line_clamp(2)),
            )
            .child(div().text_color(p.text()).child(content));
        let mut tools = theme::h(6.).flex_wrap();
        if state == "active" {
            tools = tools.child(
                theme::button(format!("ask-note-{id}"), "在对话中试用", Btn::Primary, p)
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(StudioEvent::Ask(id)))),
            );
        }
        if !sources.is_empty() && matches!(state.as_str(), "active" | "pending") {
            tools = tools.child(
                theme::button(format!("detail-note-{id}"), "记忆详情", Btn::Ghost, p)
                    .on_click(cx.listener(move |this, _, _, cx| this.inspect(id, cx))),
            );
        }
        if !sources.is_empty() {
            tools = tools.child(
                theme::icon_button(
                    format!("cite-{id}"),
                    "right",
                    format!("{} 条出处", sources.len()),
                    Btn::Ghost,
                    p,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_quotes(id, cx))),
            );
        } else {
            tools = tools.child(
                theme::icon_button(format!("jump-{id}"), "right", "记忆详情", Btn::Ghost, p)
                    .on_click(cx.listener(move |this, _, _, cx| this.inspect(id, cx))),
            );
        }
        if self.shelf == "today" && ranked && state == "pending" {
            tools = tools
                .child(
                    theme::button(format!("reject-{id}"), "忽略", Btn::Ghost, p).on_click(
                        cx.listener(move |this, _, _, cx| this.review_one(id, "reject", cx)),
                    ),
                )
                .child(
                    theme::button(format!("edit-{id}"), "修改后采纳", Btn::Ghost, p).on_click(
                        cx.listener(move |this, _, window, cx| this.edit_note(id, window, cx)),
                    ),
                )
                .child(
                    theme::icon_button(format!("approve-{id}"), "check", "采纳", Btn::Primary, p)
                        .on_click(cx.listener(move |this, _, _, cx| this.adopt(vec![id], cx))),
                );
        } else if pair && state == "pending" {
            let label = if replaces.is_some() {
                "替换现行规则"
            } else {
                "采纳这一条"
            };
            tools = tools.child(
                theme::button(format!("choose-{id}"), label, Btn::Primary, p).on_click(
                    cx.listener(move |this, _, _, cx| this.review_one(id, "approve", cx)),
                ),
            );
            if replaces.is_some() {
                tools = tools.child(
                    theme::button(format!("keep-{id}"), "保留原规则", Btn::Ghost, p).on_click(
                        cx.listener(move |this, _, _, cx| this.review_one(id, "reject", cx)),
                    ),
                );
            }
        } else if state == "pending" && !ranked {
            tools = tools.child(
                theme::button(format!("review-{id}"), "审核摘要", Btn::Secondary, p)
                    .on_click(cx.listener(move |this, _, _, cx| this.inspect(id, cx))),
            );
        } else if check {
            tools = tools
                .child(
                    theme::button(format!("edit2-{id}"), "修改后采纳", Btn::Ghost, p).on_click(
                        cx.listener(move |this, _, window, cx| this.edit_note(id, window, cx)),
                    ),
                )
                .child(
                    theme::button(format!("ignore-{id}"), "忽略", Btn::Ghost, p).on_click(
                        cx.listener(move |this, _, _, cx| this.review_one(id, "reject", cx)),
                    ),
                );
        } else if state == "active" {
            tools = tools
                .child(
                    theme::button(
                        format!("pin-{id}"),
                        if pinned { "已收藏" } else { "收藏" },
                        Btn::Ghost,
                        p,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.set_pin(id, !pinned, cx))),
                )
                .child(
                    theme::button(
                        format!("up-{id}"),
                        "有用",
                        if feedback == 1 {
                            Btn::Secondary
                        } else {
                            Btn::Ghost
                        },
                        p,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_feedback(id, if feedback == 1 { 0 } else { 1 }, cx)
                    })),
                )
                .child(
                    theme::button(
                        format!("down-{id}"),
                        "少推荐",
                        if feedback == -1 {
                            Btn::Secondary
                        } else {
                            Btn::Ghost
                        },
                        p,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_feedback(id, if feedback == -1 { 0 } else { -1 }, cx)
                    })),
                )
                .child(
                    theme::button(format!("revoke-{id}"), "撤回", Btn::Danger, p).on_click(
                        cx.listener(move |this, _, _, cx| this.review_one(id, "revoke", cx)),
                    ),
                );
        } else {
            tools = tools
                .child(theme::badge(&state, format::state(&state), p))
                .child(
                    theme::button(format!("reopen-{id}"), "重新考虑", Btn::Ghost, p).on_click(
                        cx.listener(move |this, _, _, cx| this.review_one(id, "reopen", cx)),
                    ),
                );
        }
        card = card.child(tools);
        if open {
            let quotes = self.quotes.get(&id).cloned();
            card = card.child(match quotes {
                None => theme::muted("读取本机记录…", p),
                Some(rows) => {
                    let mut list = theme::v(8.);
                    for row in rows {
                        let text = quote_text(row["memory"]["content"].as_str().unwrap_or(""));
                        let evidence = row["evidence"].as_array().and_then(|items| {
                            items
                                .iter()
                                .find(|item| item["live"].as_bool().unwrap_or(false))
                                .or_else(|| items.first())
                        });
                        let who = evidence
                            .map(|item| {
                                format!(
                                    "{} · {}",
                                    format::agent(item["agent"].as_str().unwrap_or("")),
                                    format::role(item["role"].as_str().unwrap_or(""))
                                )
                            })
                            .unwrap_or_default();
                        list = list.child(
                            div()
                                .p(px(10.))
                                .rounded(px(12.))
                                .bg(p.read())
                                .border_1()
                                .border_color(p.edge())
                                .child(theme::muted(who, p))
                                .child(div().mt(px(4.)).child(text)),
                        );
                    }
                    list
                }
            });
        }
        let _ = window;
        card
    }
}

fn service_word(service: &Value) -> String {
    if service["model"]
        .as_str()
        .is_some_and(|name| !name.is_empty())
    {
        return "可用".into();
    }
    match service["error"].as_str() {
        Some("无法连接模型服务") => "未连接".to_string(),
        Some(error) if !error.is_empty() => error.to_string(),
        _ => "未检测".to_string(),
    }
}

fn quote_text(content: &str) -> String {
    if let Some(start) = content.find("<user_query>") {
        let rest = &content[start + "<user_query>".len()..];
        if let Some(end) = rest.find("</user_query>") {
            return rest[..end].trim().to_string();
        }
    }
    content.trim().to_string()
}
