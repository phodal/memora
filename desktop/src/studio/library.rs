//! The all-projects library. Copy follows `web/library.js`.
mod discovery;
use super::Studio;
use super::format;
use super::theme::{self, Btn, Palette};
pub(super) use discovery::Discovery;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, img, px,
};

const VIEWS: &[(&str, &str)] = &[
    ("highlights", "精选"),
    ("personal", "个人收藏"),
    ("pending", "待确认"),
    ("active", "已采纳"),
    ("records", "全部记录"),
];

impl Studio {
    pub(crate) fn library(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let welcome = self.projects.is_empty() || self.discovery.open;
        let narrow = self.content_width(window) < 720.;
        let term = self.folder_filter.read(cx).value().to_lowercase();
        let mut sidebar = theme::v(10.).w_full().flex_1().min_h(px(0.));
        if !welcome {
            sidebar = sidebar
                .child(
                    theme::h(6.)
                        .px(px(10.))
                        .child(theme::heading("项目目录", 21., p).flex_1().pl(px(28.)))
                        .child(
                            div()
                                .text_size(px(15.))
                                .text_color(p.accent())
                                .child(self.projects.len().to_string()),
                        ),
                )
                .child(theme::search_box(&self.folder_filter, "search", p))
                .child(
                    theme::h(6.)
                        .flex_wrap()
                        .child(
                            theme::button("write-note", "手动写一条", Btn::Secondary, p).on_click(
                                cx.listener(|this, _, _, cx| this.choose_directory(true, cx)),
                            ),
                        )
                        .child(
                            theme::icon_button(
                                "discover-sessions",
                                "clock",
                                "发现会话",
                                Btn::Secondary,
                                p,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.discover_sessions(cx))),
                        ),
                );
            let mut folders = theme::v(4.);
            for project in self.projects.clone() {
                let path = project["path"].as_str().unwrap_or("").to_string();
                if !term.is_empty() && !path.to_lowercase().contains(&term) {
                    continue;
                }
                let id = project["id"].as_i64().unwrap_or(0);
                let available = project["available"].as_bool().unwrap_or(false);
                let records = project["records"].as_i64().unwrap_or(0);
                let minutes = project["sync_minutes"].as_i64().unwrap_or(0);
                let label = format::project_label(&self.projects, id);
                let meta = if available {
                    let active = project["active"].as_i64().unwrap_or_default();
                    format!(
                        "{} 条原始资料 · {} 条已采纳",
                        format::comma(records),
                        format::comma(active)
                    )
                } else {
                    "目录离线".into()
                };
                let meta = if minutes > 0 {
                    format!("{meta} · 每 {minutes} 分钟同步")
                } else {
                    meta
                };
                let open_path = path.clone();
                folders = folders.child(
                    div()
                        .id(format!("folder-{id}"))
                        .role(gpui_kit::Role::Button)
                        .aria_label(format!("打开项目 {label}，{meta}"))
                        .tab_index(0)
                        .focus_visible(|s| s.border_2().border_color(p.accent()))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(theme::Radius::ROW))
                        .bg(p.glass())
                        .border_1()
                        .border_color(p.edge())
                        .cursor_pointer()
                        .hover(move |style| style.bg(p.hover()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if available {
                                this.open_path(open_path.clone(), cx);
                            } else {
                                this.open_project(id, None, cx);
                            }
                        }))
                        .child(theme::icon_slot("folder", p.accent_hex(), 16., 18.))
                        .child(
                            theme::v(2.)
                                .flex_1()
                                .min_w(px(0.))
                                .child(theme::heading(label, 14., p))
                                .child(theme::muted(meta, p)),
                        )
                        .child(theme::icon_slot("right", p.soft_hex(), 14., 18.)),
                );
            }
            sidebar = sidebar
                .child(
                    div()
                        .id("library-folders")
                        .flex_1()
                        .min_h(px(0.))
                        .overflow_y_scrollbar()
                        .child(folders),
                )
                .child(
                    theme::h(6.)
                        .px(px(10.))
                        .gap(px(10.))
                        .child(theme::icon_slot("lock", p.soft_hex(), 14., 18.))
                        .child(theme::muted("仅此设备", p)),
                );
        }
        let feed = if welcome {
            self.welcome(p, window, cx)
        } else {
            self.feed_view(p, cx)
        };
        div()
            .flex()
            .size_full()
            .gap(px(18.))
            .max_w(px(1230.))
            .mx_auto()
            .when(!welcome, |row| {
                row.when(narrow, |r| r.flex_col()).child(
                    theme::pane(false, p)
                        .when(narrow, |pane| pane.w_full().h(px(228.)))
                        .when(!narrow, |pane| pane.w(px(284.)))
                        .flex_shrink_0()
                        .min_h(px(0.))
                        .p(px(12.))
                        .child(sidebar),
                )
            })
            .child(div().flex_1().min_w(px(0.)).min_h(px(0.)).child(feed))
            .into_any_element()
    }

    fn welcome(
        &mut self,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        if self.discovery.open {
            return self.session_picker(p, window, cx);
        }
        let mut marks = theme::h(12.)
            .flex_wrap()
            .child(img(self.logo.clone()).size(px(46.)));
        for agent in ["claude", "codex", "cursor", "opencode", "pi", "qoder"] {
            marks = marks.child(theme::agent_mark(agent, 23.));
        }
        let wide = self.content_width(window) > 870.;
        let intro = theme::v(19.)
            .when(wide, |col| col.flex_1())
            .when(!wide, |col| col.w_full())
            .min_w(px(0.))
            .child(marks)
            .child(
                theme::v(2.)
                    .child(theme::heading("把编程对话", 34., p))
                    .child(theme::heading("变成项目记忆", 34., p).text_color(p.accent())),
            )
            .child(theme::muted(
                "选一个项目，找到值得留下的原话。编辑并采纳后，就能在对话中试用。",
                p,
            ))
            .child(
                theme::h(10.)
                    .flex_wrap()
                    .child(
                        theme::icon_button(
                            "welcome-recent",
                            "search",
                            "发现本机会话",
                            Btn::Primary,
                            p,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.discover_sessions(cx))),
                    )
                    .child(
                        theme::button("write-first", "手动写一条", Btn::Secondary, p).on_click(
                            cx.listener(|this, _, _, cx| this.choose_directory(true, cx)),
                        ),
                    ),
            )
            .child(
                theme::v(5.)
                    .child(theme::muted(
                        "发现时在本机建立来源索引，确认后才按目录导入。",
                        p,
                    ))
                    .child(theme::muted(
                        "手写或打开文件夹会打开项目并索引 Git 代码，不导入会话。",
                        p,
                    )),
            );
        let example = theme::v(18.)
            .when(wide, |col| col.flex_1())
            .when(!wide, |col| col.w_full())
            .min_w(px(0.))
            .p(px(24.))
            .rounded(px(22.))
            .bg(p.surface())
            .border_1()
            .border_color(p.edge())
            .child(
                theme::h(8.)
                    .child(theme::agent_mark("codex", 20.))
                    .child(theme::muted("示例  ·  Codex 会话里的原话", p)),
            )
            .child(theme::heading(
                "“以后都用 pnpm 吧，别再生成 npm 的锁文件。”",
                17.,
                p,
            ))
            .child(theme::muted("↓   编辑并采纳", p))
            .child(
                theme::v(10.)
                    .rounded(px(14.))
                    .p(px(18.))
                    .bg(p.success_bg())
                    .child(theme::heading("项目记忆  /  技术决策", 14., p).text_color(p.accent()))
                    .child(theme::heading(
                        "统一使用 pnpm 管理依赖，只提交 pnpm-lock.yaml。",
                        16.,
                        p,
                    )),
            )
            .child(theme::muted(
                "在对话中问「怎么安装依赖？」，试用这条记忆。",
                p,
            ));
        let content = theme::h(42.)
            .when(!wide, |r| r.flex_col().items_start())
            .w_full()
            .max_w(px(940.))
            .mx_auto()
            .child(intro)
            .child(example);
        theme::pane(false, p).size_full().p(px(28.)).child(
            div()
                .id("first-scroll")
                .size_full()
                .overflow_y_scrollbar()
                .child(theme::v(0.).min_h_full().justify_center().child(content)),
        )
    }

    fn feed_view(&mut self, p: Palette, cx: &mut Context<Self>) -> gpui_kit::Div {
        let search = self.find_all.read(cx).value().trim().to_string();
        let mut chips = theme::h(8.).flex_wrap().mt(px(8.));
        for (view, label) in VIEWS {
            let selected = *view == self.view;
            let next = *view;
            chips = chips.child(
                theme::view_tab(format!("view-{view}"), *label, selected, p).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.view = next;
                        this.page_offset = 0;
                        this.browse(cx);
                    },
                )),
            );
        }
        let body = if self.feed.is_empty() {
            let (symbol, title, hint) = if !search.is_empty() {
                (
                    "search",
                    "没有匹配的记忆",
                    "试试其他关键词或切换到全部记录。",
                )
            } else if self.view == "personal" {
                (
                    "star",
                    "还没有收藏",
                    "在项目知识库中收藏已采纳的规则，即可在这里跨项目查看。",
                )
            } else if self.view == "highlights" {
                (
                    "star",
                    "还没有提炼摘要",
                    "进入项目导入记录并整理，或直接浏览已导入的记录。",
                )
            } else {
                (
                    "inbox",
                    "没有符合条件的记录",
                    "打开项目可以导入或更新本机记录。",
                )
            };
            theme::v(12.)
                .child(theme::empty(symbol, title, hint, p))
                .when(self.view == "highlights" && search.is_empty(), |column| {
                    column.child(
                        theme::button("see-all", "查看全部记录", Btn::Secondary, p).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.view = "records";
                                this.page_offset = 0;
                                this.browse(cx);
                            }),
                        ),
                    )
                })
                .into_any_element()
        } else {
            let mut list = theme::v(6.);
            for (index, item) in self.feed.clone().into_iter().enumerate() {
                let id = item["id"].as_i64().unwrap_or(0);
                let project = item["project"].as_i64().unwrap_or(0);
                let state = item["state"].as_str().unwrap_or("").to_string();
                let title = item["title"].as_str().unwrap_or("").to_string();
                let content = item["content"].as_str().unwrap_or("").to_string();
                let peer = item["peer"].as_i64().is_some();
                let status = if state != "pending" {
                    format::state(&state).to_string()
                } else if peer {
                    "有分歧".into()
                } else if !title.is_empty() {
                    "待确认".into()
                } else {
                    "未采纳".into()
                };
                let label = format::project_label(&self.projects, project);
                let focus = serde_json::json!({
                    "id": id,
                    "state": state,
                    "summary": !title.is_empty(),
                    "conflict": peer,
                });
                list = list.child(
                    div()
                        .id(format!("entry-{index}"))
                        .role(gpui_kit::Role::Button)
                        .aria_label(format!(
                            "{label}，{status}，{}",
                            format::preview(&content, 60)
                        ))
                        .tab_index(0)
                        .focus_visible(|s| s.border_2().border_color(p.accent()))
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(14.))
                        .py(px(14.))
                        .rounded(px(theme::Radius::CARD))
                        .bg(p.surface())
                        .border_1()
                        .border_color(p.edge())
                        .cursor_pointer()
                        .hover(move |style| style.bg(p.wash()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_project(project, Some(focus.clone()), cx);
                        }))
                        .child(
                            theme::v(6.)
                                .flex_1()
                                .min_w(px(0.))
                                .child(
                                    theme::h(7.)
                                        .child(theme::icon("folder", p.accent_hex(), 15.))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(p.strong())
                                                .child(label),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(p.muted())
                                                .child("·"),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(if state == "active" {
                                                    p.success()
                                                } else {
                                                    p.muted()
                                                })
                                                .child(status),
                                        ),
                                )
                                .when(!title.is_empty(), |card| {
                                    card.child(theme::heading(title.clone(), 17., p))
                                })
                                .child(
                                    div()
                                        .text_size(px(15.))
                                        .text_color(p.text())
                                        .line_clamp(4)
                                        .child(content),
                                ),
                        )
                        .child(theme::icon("right", p.soft_hex(), 16.)),
                );
            }
            list.into_any_element()
        };
        let start = self.page_offset + 1;
        let end = self.page_offset + self.feed.len() as u32;
        let more = self.feed_more;
        let offset = self.page_offset;
        theme::pane(true, p)
            .flex_1()
            .child(
                div()
                    .px(px(28.))
                    .pt(px(24.))
                    .border_b(px(1.))
                    .border_color(p.line())
                    .child(
                        theme::h(12.)
                            .child(theme::heading("全局记忆", 25., p).flex_shrink_0())
                            .child(div().flex_1().max_w(px(330.)).child(theme::search_field(
                                &self.find_all,
                                "search",
                                p,
                            ))),
                    )
                    .child(chips),
            )
            .child(
                div()
                    .id("library-feed")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scrollbar()
                    .px(px(16.))
                    .py(px(10.))
                    .child(body),
            )
            .when(!self.feed.is_empty() || offset > 0, |pane| {
                pane.child(
                    theme::h(8.)
                        .justify_end()
                        .child(
                            theme::button("feed-prev", "上一页", Btn::Ghost, p)
                                .when(offset == 0, |button| button.opacity(0.4))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if offset == 0 {
                                        return;
                                    }
                                    this.page_offset = offset.saturating_sub(30);
                                    this.browse(cx);
                                })),
                        )
                        .child(theme::muted(
                            if self.feed.is_empty() {
                                String::new()
                            } else {
                                format!("{start} – {end}")
                            },
                            p,
                        ))
                        .child(
                            theme::button("feed-next", "下一页", Btn::Ghost, p)
                                .when(!more, |button| button.opacity(0.4))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !more {
                                        return;
                                    }
                                    this.page_offset = offset + 30;
                                    this.browse(cx);
                                })),
                        ),
                )
            })
    }
}
