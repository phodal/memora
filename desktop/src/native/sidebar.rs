//! Memora owns the sidebar, while Pero owns the draft, ACP state and Markdown.
use super::*;
use crate::studio::{Glass, stroke_icon};
use gpui_kit::component::{
    Icon,
    menu::{DropdownMenu, PopupMenuItem},
};
use pero_chat_ui::{assets::UiIcon, stream};

impl Selection {
    fn label(&self) -> String {
        if let Some(id) = self.reference {
            return format!("引用记忆 #{id}");
        }
        match self.scope {
            Scope::Recall if self.retrieval.sources != ["approved_memory"] => {
                format!("项目检索 · {} 项", self.retrieval.sources.len())
            }
            Scope::Recall => "项目记忆".into(),
            Scope::Timeline => "时间线".into(),
            Scope::Personal => "个人收藏".into(),
            _ => "不附加".into(),
        }
    }
}

fn draft_title(text: &str) -> String {
    let summary = pero_contracts::session_history::prompt_title(text);
    if summary.is_empty() {
        "新对话".into()
    } else {
        format!("草稿 · {summary}")
    }
}

impl Dock {
    fn header(&self, glass: Glass, cx: &Context<Self>) -> impl IntoElement {
        let panel = self.panel.read(cx);
        let current = panel.active_chat;
        let history = panel
            .chats
            .iter()
            .enumerate()
            .map(|(i, chat)| {
                // The active draft lives in the composer until the user switches chats.
                let title = if !chat.messages.is_empty() {
                    chat.title.display().to_owned()
                } else if current == Some(i) {
                    draft_title(&panel.composer.read(cx).value())
                } else {
                    draft_title(chat.draft.text())
                };
                (chat.id.clone(), title)
            })
            .collect::<Vec<_>>();
        let target = self.panel.downgrade();
        let control = |id: &'static str, icon: UiIcon, label: &'static str| {
            theme::ghost_icon_button(id, theme::Chrome::from_app(cx), cx)
                .icon(Icon::default().path(icon.path()).size(px(17.)))
                .rounded_full()
                .tooltip(label)
                .accessibility_label(label)
        };
        let new_chat =
            control("new", UiIcon::Plus, "新对话").on_click(cx.listener(|this, _, window, cx| {
                this.panel.update(cx, |p, cx| {
                    p.new_chat(cx);
                    p.composer.update(cx, |input, cx| input.focus(window, cx));
                });
                this.selections.remove(&this.active(cx));
                this.advanced = false;
                this.invalidate(cx);
            }));
        // Match Pero's grouped session controls. Keep long prompts in the
        // history picker so a new message never displaces the header actions.
        let sessions =
            h_flex()
                .flex_shrink_0()
                .rounded_full()
                .border_1()
                .border_color(glass.line())
                .p(px(2.))
                .child(new_chat)
                .when(history.len() > 1, |group| {
                    group
                        .child(div().w(px(1.)).h(px(14.)).mx(px(2.)).bg(glass.line()))
                        .child(
                            control("history", UiIcon::Clock, "切换对话")
                                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                                    history.iter().enumerate().rev().fold(
                                        menu.min_w(px(220.))
                                            .max_w(px(320.))
                                            .max_h(px(320.))
                                            .scrollable(true),
                                        |menu, (i, (id, title))| {
                                            let target = target.clone();
                                            let id = id.clone();
                                            menu.item(
                                                PopupMenuItem::new(title.clone())
                                                    .checked(current == Some(i))
                                                    .on_click(move |_, _, cx| {
                                                        let _ = target.update(cx, |panel, cx| {
                                                            if let Some(index) = panel
                                                                .chats
                                                                .iter()
                                                                .position(|c| c.id == id)
                                                            {
                                                                panel.focus_chat(Some(index), cx);
                                                            }
                                                        });
                                                    }),
                                            )
                                        },
                                    )
                                }),
                        )
                });
        h_flex()
            .w_full()
            .flex_shrink_0()
            .h(px(56.))
            .pl(px(18.))
            .pr(px(12.))
            .gap(px(8.))
            .border_b_1()
            .border_color(glass.line())
            .child(
                Icon::default()
                    .path(UiIcon::MessageCircle.path())
                    .size(px(20.))
                    .text_color(glass.accent()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("对话"),
            )
            .child(
                div()
                    .text_color(glass.muted().opacity(0.42))
                    .text_size(px(14.))
                    .child("/"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .text_color(glass.muted())
                    .child(panel.workspace.clone()),
            )
            .child(sessions)
            .child(
                control("close", UiIcon::X, "收起对话")
                    .tooltip("收起对话  ⌘J")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Navigation::Close))),
            )
    }

    fn welcome(&self, choice: &Selection, glass: Glass, cx: &Context<Self>) -> impl IntoElement {
        let (heading, questions) = if choice.reference.is_some() {
            (
                "已引用一条记忆",
                ["这条记忆要求我怎么做？", "举一个应用这条约定的例子"],
            )
        } else {
            match choice.scope {
                Scope::Recall => (
                    "问问项目记忆",
                    ["这个项目有哪些开发约定？", "提交代码前需要做哪些检查？"],
                ),
                Scope::Timeline => (
                    "回顾项目进展",
                    ["最近有哪些重要变化？", "上次工作还有哪些待办？"],
                ),
                Scope::Personal => (
                    "问问个人收藏",
                    ["我的收藏里有哪些常用约定？", "按主题梳理我的收藏"],
                ),
                _ => (
                    "开始对话",
                    ["帮我整理下面的笔记", "帮我检查这段文字是否清晰"],
                ),
            }
        };
        v_flex()
            .items_start()
            .gap_2()
            .pt(px(32.))
            .w_full()
            .child(stroke_icon("star").size(px(24.)).text_color(glass.accent()))
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(heading),
            )
            .children(questions.into_iter().enumerate().map(|(i, question)| {
                Button::new(("starter", i))
                    .ghost()
                    .small()
                    .text_color(glass.muted())
                    .icon(stroke_icon("right"))
                    .label(question)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let input = this.panel.read(cx).composer.clone();
                        input.update(cx, |input, cx| {
                            input.set_value(question, window, cx);
                            input.focus(window, cx);
                        });
                    }))
            }))
    }

    fn actions(
        &self,
        turn: &Turn,
        index: usize,
        text: &str,
        glass: Glass,
        cx: &Context<Self>,
    ) -> AnyElement {
        let copy = text.to_string();
        let mut actions = h_flex()
            .flex_wrap()
            .gap_1()
            .text_color(glass.muted())
            .child(
                Button::new(("copy", index))
                    .ghost()
                    .small()
                    .icon(stroke_icon("copy"))
                    .tooltip("复制回答")
                    .accessibility_label("复制回答")
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
                    }),
            );
        let Some(a) = turn.receipt.as_ref().filter(|a| !a.text.is_empty()) else {
            return actions.into_any_element();
        };
        let show = self.reading == Some(index);
        let label = if show {
            "收起来源".to_owned()
        } else if a.ids.is_empty() {
            "查看资料".to_owned()
        } else {
            format!("{} 条来源", a.ids.len())
        };
        actions = actions.child(
            Button::new(("receipt", index))
                .ghost()
                .small()
                .icon(stroke_icon("book"))
                .label(label)
                .selected(show)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.reading = (!show).then_some(index);
                    cx.notify()
                })),
        );
        if self.project != 0 && !a.ids.is_empty() && turn.finished {
            let value = json!({"citations":a.ids,"answer":text});
            actions = actions.child(
                Button::new(("suggest", index))
                    .small()
                    .ghost()
                    .icon(stroke_icon("star"))
                    .label("提炼建议")
                    .on_click(
                        cx.listener(move |_, _, _, cx| cx.emit(Navigation::Propose(value.clone()))),
                    ),
            );
        }
        let mut group = v_flex().gap_1().child(actions);
        if show {
            let mut refs = h_flex()
                .flex_wrap()
                .gap_1()
                .text_xs()
                .text_color(glass.muted())
                .child("本轮已附加");
            if self.project != 0 {
                for &id in &a.ids {
                    refs = refs.child(
                        Button::new(SharedString::from(format!("cite-{index}-{id}")))
                            .ghost()
                            .small()
                            .label(format!("#{id}"))
                            .text_color(glass.accent())
                            .tooltip("查看记忆原文")
                            .on_click(
                                cx.listener(move |_, _, _, cx| cx.emit(Navigation::Inspect(id))),
                            ),
                    );
                }
            }
            group = group.child(
                v_flex()
                    .rounded_lg()
                    .bg(glass.wash())
                    .p_3()
                    .gap_2()
                    .text_sm()
                    .child(refs)
                    .child(a.text.clone()),
            );
        }
        group.into_any_element()
    }

    fn transcript(
        &self,
        choice: &Selection,
        glass: Glass,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let panel = self.panel.read(cx);
        let chat = panel.active_chat.and_then(|i| panel.chats.get(i));
        let thread = chat.and_then(|chat| self.threads.get(&chat.id));
        if stream::near_bottom(&panel.chat_scroll) {
            stream::scroll_after_layout(&panel.chat_scroll, window);
        }
        let mut list = v_flex().w_full().min_w_0().p_4().gap_4();
        if chat.is_none_or(|c| c.messages.is_empty() && !c.busy() && c.error.is_none())
            && panel.composer.read(cx).value().trim().is_empty()
        {
            list = list.child(self.welcome(choice, glass, cx));
        }
        if let Some(chat) = chat {
            let mut turns = thread.into_iter().flat_map(|t| t.turns.iter().enumerate());
            let mut current = None;
            for msg in &chat.messages {
                if msg.role == "user" {
                    current = turns.next();
                    list = list.child(
                        h_flex().justify_end().child(
                            div()
                                .min_w_0()
                                .max_w(relative(0.91))
                                .px_3()
                                .py_2()
                                .rounded(px(16.))
                                .bg(glass.wash())
                                .child(msg.view.clone()),
                        ),
                    );
                } else {
                    let mut reply = v_flex().w_full().min_w_0().gap_2().child(msg.view.clone());
                    if let Some((index, turn)) = current
                        && (turn.finished || !chat.busy())
                    {
                        reply = reply.child(self.actions(turn, index, &msg.text, glass, cx));
                    }
                    list = list.child(reply);
                }
            }
            if chat.busy() && chat.messages.last().is_none_or(|m| m.role == "user") {
                list = list.child(div().text_sm().text_color(glass.muted()).child("正在思考…"));
            }
        }
        if let Some(error) = chat
            .and_then(|c| c.error.clone())
            .or_else(|| panel.error.clone())
        {
            list = list.child(
                div()
                    .p_3()
                    .rounded_lg()
                    .bg(glass.warn_bg())
                    .text_color(glass.warn())
                    .text_sm()
                    .child(error),
            );
        }
        div()
            .id("messages")
            .flex_1()
            .w_full()
            .min_h_0()
            .track_scroll(&panel.chat_scroll)
            .overflow_y_scroll()
            .child(list)
    }

    fn settings(&self, choice: &Selection, glass: Glass, cx: &Context<Self>) -> impl IntoElement {
        let choices = if self.project == 0 {
            vec![(Scope::Off, "不附加"), (Scope::Personal, "个人收藏")]
        } else {
            vec![
                (Scope::Recall, "项目记忆"),
                (Scope::Timeline, "时间线"),
                (Scope::Off, "不附加"),
            ]
        };
        let mut scope = h_flex().gap_1().flex_wrap().child("范围");
        for (index, (key, name)) in choices.into_iter().enumerate() {
            scope = scope.child(
                Button::new(("scope", index))
                    .small()
                    .ghost()
                    .selected(choice.scope == key)
                    .label(name)
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.configure(cx, |s| s.scope = key)),
                    ),
            );
        }
        let mut view = v_flex()
            .p_2()
            .gap_1()
            .rounded_lg()
            .bg(glass.wash())
            .text_sm()
            .child(scope);
        if choice.options().is_some() {
            let opts = &choice.retrieval;
            let mut sources = h_flex().gap_1().flex_wrap().child("来源");
            for (key, name) in [
                ("approved_memory", "记忆"),
                ("code", "代码"),
                ("history", "提交"),
                ("knowledge", "知识"),
            ] {
                let selected = opts.sources.iter().any(|k| k == key);
                sources = sources.child(
                    Button::new(key)
                        .small()
                        .ghost()
                        .selected(selected)
                        .label(name)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.configure(cx, |s| {
                                let list = &mut s.retrieval.sources;
                                if !selected {
                                    list.push(key.into());
                                } else if list.len() > 1 {
                                    list.retain(|v| v != key);
                                }
                            })
                        })),
                );
            }
            let mut intent = h_flex().gap_1().flex_wrap().child("意图");
            for (key, name) in [
                ("auto", "自动"),
                ("what", "实现"),
                ("why", "原因"),
                ("should", "约定"),
            ] {
                intent = intent.child(
                    Button::new(key)
                        .small()
                        .ghost()
                        .selected(opts.intent == key)
                        .label(name)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.configure(cx, |s| s.retrieval.intent = key.into())
                        })),
                );
            }
            let mut budget = h_flex().gap_1().flex_wrap().child("字节");
            for n in [2048, 4096, 6000, 12000] {
                budget = budget.child(
                    Button::new(("budget", n))
                        .small()
                        .ghost()
                        .selected(opts.budget == n)
                        .label(format!("{n}"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.configure(cx, |s| s.retrieval.budget = n)
                        })),
                );
            }
            view = view
                .child(sources)
                .when(opts.sources != ["approved_memory"], |v| v.child(intent))
                .child(budget)
                .child(
                    div()
                        .text_xs()
                        .text_color(glass.muted())
                        .child("代码、提交和知识需要 Git 仓库。"),
                );
        }
        view
    }

    fn attachments(
        &self,
        choice: &Selection,
        glass: Glass,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let mut row = h_flex().gap_1().w_full().text_color(glass.muted());
        if choice.reference.is_some() {
            row = row.child(
                Button::new("reference")
                    .small()
                    .ghost()
                    .text_color(glass.accent())
                    .icon(stroke_icon("book"))
                    .label(format!("{}  ×", choice.label()))
                    .tooltip("取消本次引用")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.advanced = false;
                        this.configure(cx, |s| s.reference = None)
                    })),
            );
        } else {
            row = row.child(
                Button::new("scope-picker")
                    .small()
                    .ghost()
                    .selected(self.advanced)
                    .icon(stroke_icon("filter"))
                    .label(choice.label())
                    .tooltip("选择附加范围和来源")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.advanced = !this.advanced;
                        this.invalidate(cx)
                    })),
            );
        }
        if choice.reference.is_some() || choice.scope != Scope::Off {
            row = row.child(
                Button::new("preview")
                    .small()
                    .ghost()
                    .label(if self.preview_text.is_some() {
                        "收起预览"
                    } else {
                        "预览"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.preview_text.is_some() {
                            this.invalidate(cx)
                        } else {
                            this.advanced = false;
                            this.check(cx)
                        }
                    })),
            );
        }
        let mut area = v_flex().px_3().gap_1().w_full().flex_shrink_0();
        if self.advanced && choice.reference.is_none() {
            area = area.child(
                div()
                    .id("settings-scroll")
                    .max_h(px(205.))
                    .overflow_y_scrollbar()
                    .child(self.settings(choice, glass, cx)),
            );
        }
        if let Some(text) = self.preview_text.clone() {
            area = area.child(
                div()
                    .id("preview-scroll")
                    .max_h(px(150.))
                    .overflow_y_scrollbar()
                    .child(
                        div()
                            .text_sm()
                            .rounded_lg()
                            .bg(glass.wash())
                            .p_3()
                            .child(text),
                    ),
            );
        }
        area.child(row)
    }
}
impl Render for Dock {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let appearance = theme::UiAppearance::global(cx);
        let glass = Glass {
            dark: appearance.dark,
        };
        let surface = appearance.palette.surface;
        let composer = self.panel.update(cx, |panel, cx| {
            panel.composer_focused = panel.composer.read(cx).focus_handle(cx).is_focused(window);
            panel.apply_composer_context(window, cx);
            panel.composer_view(window, cx).into_any_element()
        });
        let key = self.active(cx);
        let choice = self.selection(&key).clone();
        v_flex()
            .size_full()
            .min_h_0()
            .min_w_0()
            .bg(surface)
            .text_color(glass.ink())
            .child(self.header(glass, cx))
            .child(self.transcript(&choice, glass, window, cx))
            .child(self.attachments(&choice, glass, cx))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .px_1()
                    .child(composer),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Retrieval, Scope, Selection, draft_title};

    #[test]
    fn history_shows_bounded_single_line_draft_titles() {
        assert_eq!(draft_title(" \n  "), "新对话");
        assert_eq!(draft_title("\n  检查   项目  \n第二行"), "草稿 · 检查 项目");
        assert_eq!(
            draft_title(&"长".repeat(500)),
            format!("草稿 · {}", "长".repeat(24))
        );
    }

    #[test]
    fn attachment_label_follows_the_next_prompt() {
        let mut selection = Selection {
            reference: Some(7),
            scope: Scope::Recall,
            retrieval: Retrieval::default(),
        };
        assert_eq!(selection.label(), "引用记忆 #7");
        assert!(selection.options().is_none());
        selection.reference = None;
        assert_eq!(selection.label(), "项目记忆");
        selection.retrieval.sources.push("code".into());
        assert_eq!(selection.label(), "项目检索 · 2 项");
        assert_eq!(
            selection.options().unwrap().sources,
            ["approved_memory", "code"]
        );
        selection.scope = Scope::Off;
        assert_eq!(selection.label(), "不附加");
        assert!(selection.options().is_none());
    }
}
