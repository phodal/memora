//! Project records and their local recall test.
use super::format;
use super::theme::{self, Btn, Palette};
use super::{Studio, StudioEvent};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::slider::Slider;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, linear_color_stop, linear_gradient, px, rgba,
};
use serde_json::Value;

const KINDS: &[(&str, &str)] = &[
    ("preference", "用户偏好"),
    ("constraint", "项目约束"),
    ("decision", "技术决策"),
    ("procedural", "操作方法"),
    ("semantic", "知识事实"),
    ("episodic", "会话经历"),
    ("closed_negative", "已否决方案"),
];

const MORE_STATES: &[(&str, &str)] = &[
    ("", "全部状态"),
    ("rejected", "已拒绝"),
    ("revoked", "已撤回"),
    ("superseded", "已替代"),
    ("expired", "已过期"),
    ("stale", "来源失效"),
];

// The offline index treats unspaced Han text as a phrase. Show the
// exact example term to the user and run the standard, editable lab query.
fn preview_term(content: &str) -> String {
    if let Some(token) = content
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find(|s| (3..=20).contains(&s.len()) && s.chars().any(|c| c.is_ascii_alphabetic()))
    {
        return token.to_owned();
    }
    let first = content
        .split(|c: char| !c.is_alphanumeric())
        .find(|s| !s.is_empty())
        .unwrap_or_default();
    first.chars().take(8).collect()
}

impl Studio {
    pub(crate) fn inbox(
        &mut self,
        narrow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        if self.recall_open {
            return self.recall_test(narrow, cx);
        }
        let show_list = !narrow || !self.reading;
        let show_detail = !narrow || self.reading;
        let total = self.total;
        let multiple = self.multiple;
        let picked = self.picked.len();
        let state = self.inbox_state.clone();
        let mut list = theme::pane(false, p)
            .when(narrow, |r| r.w_full())
            .when(!narrow, |r| r.w(px(360.)))
            .min_w(px(0.))
            .min_h(px(0.))
            .p(px(12.))
            .gap(px(8.));
        list = list
            .child(
                theme::h(8.)
                    .child(theme::heading(format!("资料库  {total}"), 22., p).flex_1())
                    .when(state != "sessions", |row| {
                        row.child(
                            theme::button(
                                "multiple",
                                if multiple { "取消" } else { "多选" },
                                if multiple { Btn::Secondary } else { Btn::Ghost },
                                p,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.multiple = !this.multiple;
                                this.picked.clear();
                                this.load_inbox(this.selected, cx);
                            })),
                        )
                    })
                    .child(
                        theme::icon_button(
                            "filters",
                            "filter",
                            "筛选",
                            if self.filters {
                                Btn::Secondary
                            } else {
                                Btn::Ghost
                            },
                            p,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.filters = !this.filters;
                            cx.notify();
                        })),
                    ),
            )
            .child(theme::search_field(&self.search, "search", p));
        if self.filters {
            let kind_label = KINDS
                .iter()
                .find(|(kind, _)| *kind == self.kind_filter)
                .map(|(_, label)| *label)
                .unwrap_or("全部类型");
            let source_label = if self.source_filter.is_empty() {
                "全部来源".to_string()
            } else {
                format::agent(&self.source_filter)
            };
            let mut kind_options = vec![(String::new(), "全部类型".to_string())];
            kind_options.extend(
                KINDS
                    .iter()
                    .map(|(kind, label)| (kind.to_string(), label.to_string())),
            );
            let mut source_options = vec![(String::new(), "全部来源".to_string())];
            for source in &self.sources {
                let agent = source[0].as_str().unwrap_or("").to_string();
                if !agent.is_empty() {
                    source_options.push((agent.clone(), format::agent(&agent)));
                }
            }
            list = list.child(
                theme::h(8.)
                    .child(self.menu_select("source", source_label, source_options, p, cx))
                    .child(self.menu_select("kind", kind_label.to_string(), kind_options, p, cx)),
            );
        }
        let mut states = theme::h(4.).flex_wrap();
        for (value, label) in [
            ("source", "原始资料"),
            ("pending", "待审"),
            ("active", "已采纳"),
            ("sessions", "历史会话"),
        ] {
            let selected = state == value;
            let next = value.to_string();
            states = states.child(
                theme::chip(format!("state-{value}"), label, selected, p).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.menu = None;
                        if next == "sessions" {
                            this.multiple = false;
                            this.picked.clear();
                        }
                        this.inbox_state = next.clone();
                        this.offset = 0;
                        this.load_inbox(None, cx);
                    },
                )),
            );
        }
        let more_label = MORE_STATES
            .iter()
            .find(|(value, _)| *value == self.inbox_state)
            .map(|(_, label)| *label)
            .filter(|_| {
                !matches!(
                    self.inbox_state.as_str(),
                    "source" | "pending" | "active" | "sessions"
                )
            })
            .unwrap_or("更多状态");
        let more_options = MORE_STATES
            .iter()
            .map(|(value, label)| (value.to_string(), label.to_string()))
            .collect();
        states =
            states.child(self.menu_select("state", more_label.to_string(), more_options, p, cx));
        list = list.child(states);
        if multiple {
            let items = self.items.clone();
            list = list.child(
                theme::h(8.)
                    .child(
                        theme::button("clear-picked", "清空", Btn::Ghost, p).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.picked.clear();
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        theme::button("combine", format!("合并提炼 · {picked}"), Btn::Primary, p)
                            .when(picked == 0, |button| button.opacity(0.45))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let chosen: Vec<Value> = items
                                    .iter()
                                    .filter(|item| {
                                        this.picked.contains(&item["id"].as_i64().unwrap_or(0))
                                    })
                                    .cloned()
                                    .collect();
                                if !chosen.is_empty() {
                                    this.confirm("distill", chosen, window, cx);
                                }
                            })),
                    ),
            );
        }
        let rows = if self.items.is_empty() {
            self.empty_queue(p, cx)
        } else {
            let mut column = theme::v(4.);
            for item in self.items.clone() {
                column = column.child(self.queue_row(&item, p, cx));
            }
            column.into_any_element()
        };
        let offset = self.offset;
        let page_end = offset + self.items.len() as u32;
        let can_next = page_end < total as u32;
        list = list
            .child(
                div()
                    .id("inbox-queue")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scrollbar()
                    .child(rows),
            )
            .child(
                theme::h(8.)
                    .child(theme::icon("lock", p.soft_hex(), 14.))
                    .child(theme::muted("仅本机", p).flex_1())
                    .child(theme::muted(
                        if self.items.is_empty() {
                            String::new()
                        } else {
                            format!("{}–{page_end} / {total}", offset + 1)
                        },
                        p,
                    ))
                    .child(
                        theme::button("page-prev", "上一页", Btn::Ghost, p)
                            .when(offset == 0, |button| button.opacity(0.4))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if offset > 0 {
                                    this.offset = offset.saturating_sub(40);
                                    this.load_inbox(None, cx);
                                }
                            })),
                    )
                    .child(
                        theme::button("page-next", "下一页", Btn::Ghost, p)
                            .when(!can_next, |button| button.opacity(0.4))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if can_next {
                                    this.offset = offset + 40;
                                    this.load_inbox(None, cx);
                                }
                            })),
                    ),
            );
        let detail = self.detail_view(p, window, cx);
        div()
            .flex()
            .size_full()
            .gap(px(16.))
            .when(show_list, |row| row.child(list))
            .when(show_detail, |row| row.child(detail))
            .into_any_element()
    }

    fn menu_select(
        &mut self,
        id: &'static str,
        current: String,
        options: Vec<(String, String)>,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let open = self.menu == Some(id);
        let mut menu = theme::v(2.)
            .relative()
            .mt(px(4.))
            .p(px(6.))
            .rounded(px(theme::Radius::CARD))
            .child(theme::glass_fill(theme::Radius::CARD, true, p.dark));
        for (index, (value, label)) in options.into_iter().enumerate() {
            let menu_id = id;
            let chosen = value.clone();
            menu = menu.child(
                div()
                    .id(format!("{id}-{index}"))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .hover(move |style| style.bg(p.hover()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.menu = None;
                        match menu_id {
                            "kind" => this.kind_filter = chosen.clone(),
                            "source" => this.source_filter = chosen.clone(),
                            _ => this.inbox_state = chosen.clone(),
                        }
                        this.offset = 0;
                        this.load_inbox(None, cx);
                    }))
                    .child(label),
            );
        }
        theme::v(0.)
            .child(
                theme::button(
                    format!("menu-{id}"),
                    current,
                    if open { Btn::Secondary } else { Btn::Ghost },
                    p,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.menu = if this.menu == Some(id) {
                        None
                    } else {
                        Some(id)
                    };
                    cx.notify();
                })),
            )
            .when(open, |column| column.child(menu))
    }

    fn empty_queue(&mut self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let filtered = !self.search.read(cx).value().trim().is_empty()
            || !self.kind_filter.is_empty()
            || !self.source_filter.is_empty();
        if self.inbox_state == "sessions" {
            return theme::v(8.)
                .child(theme::empty(
                    "search",
                    "没有匹配的会话消息",
                    "请先导入项目会话，或换一个关键词。",
                    p,
                ))
                .into_any_element();
        }
        if filtered {
            return theme::v(8.)
                .child(theme::empty(
                    "search",
                    "没有匹配的记忆",
                    "试试其他关键词，或清除搜索和筛选。",
                    p,
                ))
                .child(
                    theme::button("clear-filters", "清除筛选", Btn::Secondary, p).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.kind_filter.clear();
                            this.source_filter.clear();
                            this.offset = 0;
                            this.load_inbox(None, cx);
                        }),
                    ),
                )
                .into_any_element();
        }
        if !self.inbox_state.is_empty() {
            let title = format!("暂无{}的记忆", format::state(&self.inbox_state));
            return theme::v(8.)
                .child(theme::empty("inbox", &title, "", p))
                .child(
                    theme::button("all-records", "查看全部记录", Btn::Secondary, p).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.inbox_state.clear();
                            this.offset = 0;
                            this.load_inbox(None, cx);
                        }),
                    ),
                )
                .into_any_element();
        }
        theme::v(8.)
            .child(theme::empty(
                "folder",
                "暂无记录",
                "在项目记忆中导入项目规则和会话。",
                p,
            ))
            .child(
                theme::button("go-brief", "前往项目记忆", Btn::Secondary, p)
                    .on_click(cx.listener(|this, _, _, cx| this.show_brief(cx))),
            )
            .into_any_element()
    }

    fn queue_row(&mut self, item: &Value, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let id = item["id"].as_i64().unwrap_or(0);
        let state = item["state"].as_str().unwrap_or("");
        let content = item["content"].as_str().unwrap_or("").to_string();
        let occurrence = item["occurrence"].as_i64();
        let key = occurrence.unwrap_or(id);
        let agent = item["agents"]
            .as_array()
            .and_then(|items| items.first())
            .and_then(|item| item.as_str())
            .or_else(|| item["agent"].as_str())
            .unwrap_or("local")
            .to_string();
        let selected_turn = self.detail["session"]["matched"]
            .as_u64()
            .and_then(|i| self.detail["session"]["messages"][i as usize]["occurrence"].as_i64());
        let current = self.selected == Some(id) && occurrence == selected_turn;
        let checkable = self.multiple
            && item["imported"].as_bool().unwrap_or(false)
            && matches!(state, "source" | "pending" | "active");
        let picked = self.picked.contains(&id);
        theme::h(8.)
            .id(format!("row-{key}"))
            .px(px(8.))
            .py(px(8.))
            .rounded(px(theme::Radius::ROW))
            .bg(if current {
                p.glass()
            } else {
                rgba(0x00000000).into()
            })
            .border_1()
            .border_color(if current {
                p.edge()
            } else {
                rgba(0x00000000).into()
            })
            .when(checkable, |row| {
                row.child(
                    div()
                        .id(format!("pick-{id}"))
                        .role(gpui_kit::Role::CheckBox)
                        .aria_label(format!("选择记忆 #{id}"))
                        .aria_toggled(if picked {
                            gpui_kit::Toggled::True
                        } else {
                            gpui_kit::Toggled::False
                        })
                        .tab_index(0)
                        .focus_visible(|s| s.border_2().border_color(p.accent()))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(index) = this.picked.iter().position(|item| *item == id) {
                                this.picked.remove(index);
                            } else {
                                this.picked.push(id);
                            }
                            cx.notify();
                        }))
                        .child(theme::check(picked, p)),
                )
            })
            .child(theme::agent_mark(&agent, 28.))
            .child(
                div()
                    .id(format!("open-{key}"))
                    .role(gpui_kit::Role::Button)
                    .aria_label(format!(
                        "查看记忆 #{id}，{}，{}",
                        format::state(state),
                        format::preview(&content, 60)
                    ))
                    .tab_index(0)
                    .focus_visible(|s| s.border_2().border_color(p.accent()))
                    .flex_1()
                    .min_w(px(0.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_occurrence(id, occurrence, true, cx)
                    }))
                    .child(
                        theme::h(6.)
                            .child(theme::badge(state, format::state(state), p))
                            .child(theme::muted(format!("#{id}"), p)),
                    )
                    .when(occurrence.is_some(), |row| {
                        row.child(
                            theme::muted(
                                format!(
                                    "{} · {}",
                                    format::role(item["role"].as_str().unwrap_or("")),
                                    item["session"].as_str().unwrap_or("")
                                ),
                                p,
                            )
                            .line_clamp(1),
                        )
                    })
                    .child(div().line_clamp(2).child(content)),
            )
    }

    fn detail_view(
        &mut self,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        if self.detail.is_null() || self.detail.get("memory").is_none() {
            return theme::pane(true, p).flex_1().child(theme::empty(
                "book",
                "记忆详情",
                "选择一条记录，查看来源与审核历史。",
                p,
            ));
        }
        let detail = self.detail.clone();
        let memory = detail["memory"].clone();
        let id = memory["id"].as_i64().unwrap_or(0);
        let state = memory["state"].as_str().unwrap_or("").to_string();
        let kind = memory["kind"].as_str().unwrap_or("");
        let content = memory["content"].as_str().unwrap_or("").to_string();
        let pending = state == "pending";
        let active = state == "active";
        let observations = detail["observations"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let summary = !observations.is_empty();
        let evidence = detail["evidence"].as_array().cloned().unwrap_or_default();
        let owner = detail["current_topic_owner"].as_i64();
        let replaces = memory["replaces"].as_i64();
        let conflict = pending && owner != replaces;
        let names: Vec<String> = evidence
            .iter()
            .filter_map(|item| item["agent"].as_str().map(str::to_owned))
            .collect();
        let first = detail["session"]["agent"]
            .as_str()
            .or_else(|| names.first().map(String::as_str))
            .unwrap_or("local");
        let mut related = Vec::new();
        for value in observations
            .iter()
            .chain(detail["successors"].as_array().into_iter().flatten())
        {
            if let Some(related_id) = value.as_i64()
                && related_id != id
                && !related.contains(&related_id)
            {
                related.push(related_id);
            }
        }
        for extra in [replaces, owner].into_iter().flatten() {
            if extra != id && !related.contains(&extra) {
                related.push(extra);
            }
        }
        let can_distill = (pending || active || state == "source")
            && !summary
            && evidence.iter().any(|item| item["path"] != "proposal");
        let memory_for_confirm = memory.clone();
        let copy = content.clone();
        let mut body = theme::v(12.)
            .child(
                div()
                    .relative()
                    .overflow_hidden()
                    .rounded(px(theme::Radius::CARD))
                    .p(px(16.))
                    .bg(linear_wash(p))
                    .child(
                        div()
                            .absolute()
                            .top(px(0.))
                            .right(px(0.))
                            .child(theme::orbit(id)),
                    )
                    .child(
                        theme::v(8.)
                            .child(theme::badge(&state, format::state(&state), p))
                            .child(theme::heading(format::kind(kind), 28., p))
                            .child(theme::muted(
                                format!(
                                    "{}{} · {} 收录",
                                    format::agent(first),
                                    if detail["session"].is_null() && names.len() > 1 {
                                        format!(" 等 {} 个来源", names.len())
                                    } else {
                                        String::new()
                                    },
                                    format::when(&memory["observed_at"], false)
                                ),
                                p,
                            )),
                    ),
            )
            .when(self.reading, |column| {
                column.child(
                    theme::button("detail-back", "返回列表", Btn::Ghost, p).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.reading = false;
                            cx.notify();
                        },
                    )),
                )
            })
            .child(
                theme::h(8.)
                    .flex_wrap()
                    .child(
                        theme::heading(
                            if summary {
                                "提炼摘要"
                            } else {
                                "记忆内容"
                            },
                            16.,
                            p,
                        )
                        .flex_1(),
                    )
                    .child(theme::muted(format!("#{id}"), p))
                    .when(active, |row| {
                        row.child(
                            theme::button(format!("ask-{id}"), "在对话中试用", Btn::Primary, p)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.reading = true;
                                    cx.emit(StudioEvent::Ask(id));
                                })),
                        )
                    })
                    .when(active || pending, |row| {
                        let term = preview_term(&content);
                        row.child(
                            theme::button("test-recall", "测试召回", Btn::Secondary, p).on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.inbox_seq += 1;
                                    this.detail_seq += 1;
                                    this.selected = Some(id);
                                    this.reading = true;
                                    this.recall_open = true;
                                    this.task.update(cx, |input, cx| {
                                        input.set_value(term.clone(), window, cx);
                                        input.focus(window, cx);
                                    });
                                    cx.notify();
                                }),
                            ),
                        )
                    })
                    .child(
                        theme::icon_button(format!("copy-{id}"), "copy", "复制", Btn::Ghost, p)
                            .on_click(cx.listener(move |this, _, _, cx| this.copy_text(&copy, cx))),
                    ),
            )
            .when(detail["session"].is_null(), |col| {
                col.child(div().child(content))
            });
        if let Some(messages) = detail["session"]["messages"].as_array() {
            let session = &detail["session"];
            body = body
                .child(theme::heading(
                    format!("会话上下文 · {} 条", session["total"]),
                    16.,
                    p,
                ))
                .child(theme::muted(
                    format!(
                        "{} · 历史消息，仅供核对",
                        session["session"].as_str().unwrap_or("")
                    ),
                    p,
                ));
            for (i, message) in messages
                .iter()
                .chain(session["closing"].as_array().into_iter().flatten())
                .enumerate()
            {
                let mid = message["id"].as_i64().unwrap_or_default();
                let turn = message["occurrence"].as_i64();
                let current = session["matched"].as_u64() == Some(i as u64);
                if i == messages.len() {
                    body = body.child(theme::heading("会话末尾", 16., p));
                }
                body = body.child(
                    theme::v(6.)
                        .p(px(10.))
                        .rounded(px(10.))
                        .bg(if current { p.wash() } else { p.surface() })
                        .child(
                            theme::h(6.)
                                .child(theme::muted(
                                    format!(
                                        "{} · 第 {} 条",
                                        format::role(message["role"].as_str().unwrap_or("")),
                                        message["number"]
                                    ),
                                    p,
                                ))
                                .when(current, |row| row.child(theme::heading("当前命中", 13., p)))
                                .when(!current, |row| {
                                    row.child(
                                        theme::button(
                                            format!("turn-{i}"),
                                            "定位此处",
                                            Btn::Quiet,
                                            p,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.open_occurrence(mid, turn, true, cx)
                                            }),
                                        ),
                                    )
                                }),
                        )
                        .child(message["content"].as_str().unwrap_or("").to_string()),
                );
            }
        }
        if let Some(topic) = memory["topic"].as_str() {
            body = body.child(theme::muted(format!("主题 · {topic}"), p));
        }
        if conflict {
            body = body.child(
                div()
                    .text_color(p.danger())
                    .child("当前版本有冲突，请核对关联记忆后再处理。"),
            );
        }
        if !related.is_empty() {
            let mut links = theme::h(6.).flex_wrap().child(theme::muted("关联记忆", p));
            for related_id in related {
                links = links.child(
                    theme::button(
                        format!("related-{related_id}"),
                        format!("#{related_id}"),
                        Btn::Quiet,
                        p,
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.open_detail(related_id, true, cx)),
                    ),
                );
            }
            body = body.child(links);
        }
        body = body.child(theme::heading(
            format!("来源追溯 · {}", evidence.len()),
            16.,
            p,
        ));
        for (index, item) in evidence.iter().enumerate() {
            let file = item["path"]
                .as_str()
                .unwrap_or("")
                .rsplit('/')
                .next()
                .unwrap_or("");
            let live = if item["live"].as_bool().unwrap_or(false) {
                "可用"
            } else {
                "已失效"
            };
            body = body.child(
                div()
                    .id(format!("evidence-{id}-{index}"))
                    .p(px(10.))
                    .rounded(px(12.))
                    .bg(p.surface())
                    .border_1()
                    .border_color(p.edge())
                    .child(theme::heading(
                        format::agent(item["agent"].as_str().unwrap_or("")),
                        14.,
                        p,
                    ))
                    .child(theme::muted(
                        format!(
                            "{} · {live} · {file} · {}",
                            format::role(item["role"].as_str().unwrap_or("")),
                            item["position"].as_str().unwrap_or("")
                        ),
                        p,
                    ))
                    .child(theme::muted(
                        format!(
                            "{}{}",
                            item["path"].as_str().unwrap_or(""),
                            item["hash"]
                                .as_str()
                                .map(|hash| format!(" · BLAKE3 · {hash}"))
                                .unwrap_or_default()
                        ),
                        p,
                    )),
            );
        }
        body = body.child(theme::heading("审核记录", 16., p));
        if let Some(audit) = detail["audit"].as_array() {
            for entry in audit {
                let at = entry.get(0).cloned().unwrap_or(Value::Null);
                let actor = entry.get(1).and_then(|item| item.as_str()).unwrap_or("");
                let action = entry.get(2).and_then(|item| item.as_str()).unwrap_or("");
                let label = match action {
                    "proposed" => "收录候选",
                    "active" => "采纳记忆",
                    "rejected" => "拒绝候选",
                    "revoked" => "撤回记忆",
                    "superseded" => "被新版本替代",
                    other => other,
                };
                body = body.child(theme::muted(
                    format!(
                        "{} · {label} · {}",
                        format::agent(actor),
                        format::when(&at, true)
                    ),
                    p,
                ));
            }
        }
        let actions =
            theme::h(8.)
                .flex_wrap()
                .when(pending || active, |row| {
                    let action = if pending { "reject" } else { "revoke" };
                    let label = if pending { "拒绝" } else { "撤回" };
                    let item = memory_for_confirm.clone();
                    row.child(theme::button("decline", label, Btn::Danger, p).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.confirm(action, vec![item.clone()], window, cx);
                        }),
                    ))
                })
                .when(can_distill, |row| {
                    let item = memory_for_confirm.clone();
                    row.child(theme::button("distill", "提炼", Btn::Primary, p).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.confirm("distill", vec![item.clone()], window, cx);
                        }),
                    ))
                })
                .when(pending, |row| {
                    let item = memory_for_confirm.clone();
                    row.child(
                        theme::button("approve", "采纳记忆", Btn::Primary, p)
                            .when(conflict, |button| button.opacity(0.45))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if !conflict {
                                    this.confirm("approve", vec![item.clone()], window, cx);
                                }
                            })),
                    )
                })
                .when(state == "source", |row| {
                    row.child(
                        theme::button("propose-source", "提议原文", Btn::Secondary, p).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.call(
                                    serde_json::json!({"op":"propose_source","id":id}),
                                    cx,
                                    move |this, r, cx| match r {
                                        Ok(_) => this.inspect(id, cx),
                                        Err(e) => this.fail(e, cx),
                                    },
                                );
                            }),
                        ),
                    )
                });
        let _ = window;
        theme::pane(true, p)
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .child(
                div()
                    .id("inbox-detail")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scrollbar()
                    .p(px(20.))
                    .child(body)
                    .child(div().mt(px(16.)).child(actions)),
            )
    }

    fn recall_test(&mut self, narrow: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let budget = self.budget(cx);
        let id = self.detail["memory"]["id"].as_i64().unwrap_or_default();
        let lab = self.lab.clone();
        let mut matches = theme::v(8.);
        let results = lab["results"].as_array().cloned().unwrap_or_default();
        if self.lab_running {
            matches = matches.child(theme::muted("正在测试召回…", p));
        } else if lab.is_null() {
            matches = matches.child(theme::muted(
                "可修改示例关键词，查看本项目会匹配哪些记忆。",
                p,
            ));
        } else if results.is_empty() {
            matches = matches.child(theme::empty(
                "search",
                "没有匹配项",
                "试试更短的关键词，多个关键词用空格分开。",
                p,
            ));
        } else {
            let preview = !self.trial.is_empty();
            let output = if preview {
                &lab["preview"]
            } else {
                &lab["actual"]
            };
            matches = matches.child(
                theme::h(8.)
                    .child(
                        theme::heading(
                            format!(
                                "{} · {}",
                                lab["metric"].as_str().unwrap_or(""),
                                results.len()
                            ),
                            16.,
                            p,
                        )
                        .flex_1(),
                    )
                    .when(preview, |row| {
                        row.child(
                            theme::button("clear-trial", "清除试算", Btn::Quiet, p).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.trial.clear();
                                    this.run_lab(cx);
                                }),
                            ),
                        )
                    })
                    .when(!preview, |row| row.child(theme::muted("待审核可试算", p))),
            );
            for row in &results {
                matches = matches.child(self.match_row(row, output, &lab, p, cx));
            }
        }
        let disabled = self.lab_running || self.task.read(cx).value().trim().is_empty();
        let form = theme::v(10.)
            .child(theme::muted("测试问题或关键词", p))
            .child(
                div()
                    .rounded(px(theme::Radius::ROW))
                    .border_1()
                    .border_color(p.line())
                    .bg(p.surface())
                    .p(px(8.))
                    .child(theme::text_box(&self.task, 70.)),
            )
            .child(
                theme::h(8.)
                    .flex_wrap()
                    .child(theme::muted("召回预算", p).flex_1())
                    .child(div().w(px(132.)).child(theme::search_box(
                        &self.budget_input,
                        "filter",
                        p,
                    )))
                    .child(theme::muted("B", p)),
            )
            .child(Slider::new(&self.budget_slider))
            .child(
                theme::button("run-recall", "运行测试", Btn::Primary, p)
                    .when(disabled, |button| button.tab_stop(false).opacity(0.45))
                    .when(!disabled, |button| {
                        button.on_click(cx.listener(|this, _, _, cx| this.run_lab(cx)))
                    }),
            );
        let left = form
            .when(narrow && !lab.is_null(), |column| {
                column.child(self.lab_result(p, budget, cx))
            })
            .child(matches);
        let body = div()
            .flex()
            .gap(px(14.))
            .flex_1()
            .min_h(px(0.))
            .child(
                div()
                    .id("recall-query")
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_y_scrollbar()
                    .child(left),
            )
            .when(!narrow, |row| {
                row.child(
                    div()
                        .id("recall-output")
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_y_scrollbar()
                        .child(self.lab_result(p, budget, cx)),
                )
            });
        theme::pane(false, p)
            .size_full()
            .p(px(18.))
            .gap(px(10.))
            .child(
                theme::h(8.)
                    .flex_wrap()
                    .child(theme::heading(format!("测试召回 · #{id}"), 21., p).flex_1())
                    .child(
                        theme::button("back-to-detail", "返回记忆详情", Btn::Secondary, p)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_recall(cx);
                                this.focus.focus(window, cx);
                            })),
                    ),
            )
            .child(theme::muted(
                "仅在本机预览。勾选待审记忆可试算采纳后的结果，不会改变审核状态或发送给 Agent。",
                p,
            ))
            .child(body)
            .into_any_element()
    }

    fn match_row(
        &mut self,
        row: &Value,
        output: &Value,
        lab: &Value,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let id = row["id"].as_i64().unwrap_or(0);
        let state = row["state"].as_str().unwrap_or("");
        let selected = output["selected"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item.as_i64() == Some(id)));
        let actual = lab["actual"]["selected"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item.as_i64() == Some(id)));
        let over = output["over_budget"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item.as_i64() == Some(id)));
        let status = if selected {
            if actual { "已选入" } else { "试算选入" }
        } else if over {
            "超出预算"
        } else if state == "active" {
            "排名限制"
        } else {
            format::state(state)
        };
        let agents = lab["agents"][id.to_string()]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str())
                    .map(format::agent)
                    .collect::<Vec<_>>()
                    .join(" · ")
            })
            .unwrap_or_default();
        let cost = lab["cost"][id.to_string()].as_i64().unwrap_or(0);
        let why = lab["trace"]
            .as_array()
            .and_then(|hits| hits.iter().find(|hit| hit["id"] == id))
            .map(|hit| &hit["signals"])
            .map(|signals| {
                if let Some(rank) = signals["lexical_rank"].as_u64() {
                    format!(" · 全文 #{rank}")
                } else if let Some(n) = signals["overlap"].as_u64().filter(|&n| n > 0) {
                    format!(" · {n} 个词项")
                } else {
                    String::new()
                }
            })
            .unwrap_or_default();
        let relevance = lab["relevance"].get(id.to_string());
        let similarity = lab["similarity"][id.to_string()].as_f64();
        let score = if let Some(value) = relevance.and_then(|item| item.as_f64()) {
            if value < 0. {
                " · 弱匹配".into()
            } else {
                " · 本机精选".into()
            }
        } else if let Some(value) = similarity {
            format!(" · 余弦 {value:.3}")
        } else {
            String::new()
        };
        let trial = self.trial.contains(&id);
        theme::v(4.)
            .p(px(10.))
            .rounded(px(theme::Radius::ROW))
            .child(
                theme::h(8.)
                    .flex_wrap()
                    .child(
                        theme::button(
                            format!("inspect-{id}"),
                            format!(
                                "#{id} · {}",
                                format::kind(row["kind"].as_str().unwrap_or(""))
                            ),
                            Btn::Quiet,
                            p,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.inspect(id, cx);
                        })),
                    )
                    .child(theme::muted(status, p).flex_1())
                    .when(state == "pending", |line| {
                        line.child(
                            div()
                                .id(format!("trial-{id}"))
                                .role(gpui_kit::Role::CheckBox)
                                .aria_label(format!("试算采纳记忆 #{id}"))
                                .aria_toggled(if trial {
                                    gpui_kit::Toggled::True
                                } else {
                                    gpui_kit::Toggled::False
                                })
                                .tab_index(0)
                                .focus_visible(|style| style.border_2().border_color(p.accent()))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(index) =
                                        this.trial.iter().position(|item| *item == id)
                                    {
                                        this.trial.remove(index);
                                    } else {
                                        this.trial.push(id);
                                    }
                                    this.run_lab(cx);
                                }))
                                .child(theme::h(4.).child(theme::check(trial, p)).child("试算")),
                        )
                    }),
            )
            .child(
                div()
                    .line_clamp(3)
                    .child(row["content"].as_str().unwrap_or("").to_string()),
            )
            .child(theme::muted(
                format!("{agents} · {} B{why}{score}", format::comma(cost)),
                p,
            ))
    }

    pub(super) fn close_recall(&mut self, cx: &mut Context<Self>) {
        if !self.recall_open {
            return;
        }
        self.recall_open = false;
        self.detail_seq += 1;
        self.lab_seq += 1;
        self.lab = Value::Null;
        self.trial.clear();
        self.lab_running = false;
        cx.notify();
    }

    fn lab_result(&self, p: Palette, budget: usize, cx: &mut Context<Self>) -> gpui_kit::Div {
        let column = theme::v(10.)
            .p(px(12.))
            .rounded(px(12.))
            .bg(p.surface())
            .child(theme::heading("召回预览", 18., p));
        if self.lab.is_null() {
            return column.child(theme::muted(
                "运行测试后，这里会列出匹配的记忆和预算使用情况。",
                p,
            ));
        }
        let preview = !self.trial.is_empty();
        let output = &self.lab[if preview { "preview" } else { "actual" }];
        let bytes = output["bytes"].as_i64().unwrap_or(0);
        let text = output["text"].as_str().unwrap_or("").to_string();
        let over = output["over_budget"].as_array().map_or(0, Vec::len);
        let selected = output["selected"].as_array().map_or(0, Vec::len);
        let id = &self.detail["memory"]["id"];
        let selected_here = output["selected"]
            .as_array()
            .is_some_and(|ids| ids.contains(id));
        let verdict = if selected_here {
            "已选入"
        } else {
            "未选入"
        };
        let mode = if preview {
            "假设采纳"
        } else {
            "已采纳记忆"
        };
        let copy = text.clone();
        column
            .child(
                theme::h(8.)
                    .flex_wrap()
                    .child(theme::badge(
                        if preview { "pending" } else { "active" },
                        mode,
                        p,
                    ))
                    .child(theme::heading(format!("#{id} {verdict}"), 16., p).flex_1())
                    .when(!text.is_empty(), |row| {
                        row.child(
                            theme::button("copy-result", "复制", Btn::Ghost, p).on_click(
                                cx.listener(move |this, _, _, cx| this.copy_text(&copy, cx)),
                            ),
                        )
                    }),
            )
            .child(theme::muted(
                format!(
                    "选入 {selected} 条 · 超出预算 {over} 条 · {} / {} B",
                    format::comma(bytes),
                    format::comma(budget as i64)
                ),
                p,
            ))
            .child(div().child(if text.is_empty() {
                if over > 0 {
                    "预算不足，请增加预算后重试。"
                } else {
                    "未选入记忆。可更换关键词，或勾选待审条目进行试算。"
                }
                .to_string()
            } else {
                text
            }))
            .when(preview, |column| {
                let actual = self.lab["actual"]["text"].as_str().unwrap_or("");
                column
                    .child(theme::heading("仅用已采纳记忆的结果", 15., p))
                    .child(
                        div().child(
                            if actual.is_empty() {
                                "未选入记忆。"
                            } else {
                                actual
                            }
                            .to_string(),
                        ),
                    )
            })
    }
}

fn linear_wash(p: Palette) -> gpui_kit::Background {
    linear_gradient(
        115.,
        linear_color_stop(rgba(0x00000000), 0.1),
        linear_color_stop(rgba(if p.dark { 0x115f6844 } else { 0x6ce6cd40 }), 1.),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_uses_literal_terms() {
        assert_eq!(preview_term("用 pnpm 安装依赖"), "pnpm");
        assert_eq!(preview_term("依赖管理，使用中文"), "依赖管理");
        assert_eq!(preview_term("。"), "");
    }
}
