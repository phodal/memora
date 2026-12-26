use super::*;
use gpui_kit::component::input::TextareaState;
use gpui_kit::{App, AppContext, Div, Entity, Focusable, Role};
use std::collections::BTreeMap;

struct Draft {
    text: Entity<TextareaState>,
    kind: &'static str,
    accepted: Option<(i64, String)>,
}
#[derive(Default)]
pub(super) struct Review {
    manual: bool,
    records: Vec<Value>,
    current: usize,
    drafts: BTreeMap<i64, Draft>,
    seq: u64,
    offset: u32,
    more: bool,
    loading: bool,
}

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

fn outcome(row: &Value) -> String {
    if let Some(e) = row["error"].as_str() {
        return e.into();
    }
    let mut parts = Vec::new();
    for (field, unit) in [
        ("messages", "条新增消息"),
        ("unchanged", "个来源未变"),
        ("skipped", "条消息跳过"),
        ("unfinished", "个来源未完成"),
        ("withdrawn", "个来源撤回"),
        ("errors", "个来源读取失败"),
    ] {
        if let Some(n) = row[field].as_i64().filter(|n| *n > 0) {
            parts.push(format!("{} {unit}", format::comma(n)));
        }
    }
    if parts.is_empty() {
        return "未新增消息".into();
    }
    if parts.len() == 1
        && row["unchanged"].as_u64().unwrap_or(0) > 0
        && row["appended"] == 0
        && row["snapshots"] == 0
    {
        parts.push("已是最新".into());
    }
    parts.join(" · ")
}
impl Discovery {
    pub(in crate::studio) fn draft_focused(&self, window: &Window, cx: &App) -> bool {
        self.review.as_ref().is_some_and(|r| {
            r.drafts
                .values()
                .any(|d| d.text.read(cx).focus_handle(cx).is_focused(window))
        })
    }
}
impl Studio {
    pub(in crate::studio) fn manual_memory(&mut self, path: String, cx: &mut Context<Self>) {
        if self.discovery.blocked() {
            return;
        }
        self.discovery.close();
        self.discovery.open = true;
        self.discovery.busy = true;
        self.discovery.note = "正在打开项目…".into();
        let serial = self.discovery.serial;
        self.call(
            json!({"op":"open_folder","path":path}),
            cx,
            move |this, res, cx| {
                if this.discovery.serial != serial {
                    return;
                }
                let d = &mut this.discovery;
                d.busy = false;
                match res {
                    Ok(data) => {
                        d.review = Some(Review {
                            manual: true,
                            records: vec![json!({"workspace":data["id"],"path":path})],
                            ..Default::default()
                        });
                        d.note.clear();
                        this.load_projects(false, cx);
                    }
                    Err(e) => d.note = e,
                }
                cx.notify();
            },
        );
        cx.notify();
    }
    pub(super) fn show_results(&mut self, cx: &mut Context<Self>) {
        self.discovery.confirm = None;
        self.discovery.review.get_or_insert_with(Review::default);
        self.fetch_records(0, cx);
    }
    pub(in crate::studio) fn search_records(&mut self, cx: &mut Context<Self>) {
        let d = &mut self.discovery;
        let Some(review) = &mut d.review else { return };
        if review.manual || d.busy {
            return;
        }
        review.seq += 1;
        let token = (d.serial, review.seq);
        self.later(180, cx, move |this, cx| {
            let d = &this.discovery;
            if d.review
                .as_ref()
                .is_some_and(|r| (d.serial, r.seq) == token)
            {
                this.fetch_records(0, cx);
            }
        });
    }
    fn fetch_records(&mut self, offset: u32, cx: &mut Context<Self>) {
        let d = &mut self.discovery;
        if d.busy {
            return;
        }
        let Some(review) = &mut d.review else { return };
        review.seq += 1;
        review.loading = true;
        let token = (d.serial, review.seq);
        let paths = d
            .recent
            .iter()
            .filter(|r| r["bound"] == true)
            .map(|r| &r["path"])
            .collect::<Vec<_>>();
        let req = json!({"op":"session_records","paths":paths,"search":self.quote_filter.read(cx).value().to_string(),"offset":offset});
        d.note.clear();
        self.call(req, cx, move |this, res, cx| {
            let d = &mut this.discovery;
            let Some(r) = &mut d.review else { return };
            if (d.serial, r.seq) != token {
                return;
            }
            r.loading = false;
            match res {
                Ok(data) => {
                    let previous = r
                        .records
                        .get(r.current)
                        .and_then(|v| v["occurrence"].as_i64());
                    r.records = data["items"].as_array().cloned().unwrap_or_default();
                    r.current = r
                        .records
                        .iter()
                        .position(|v| v["occurrence"].as_i64() == previous)
                        .unwrap_or(0);
                    r.more = data["more"] == true;
                    r.offset = offset;
                }
                Err(e) => d.note = e,
            }
            cx.notify();
        });
        cx.notify();
    }
    fn save_review(&mut self, cx: &mut Context<Self>) {
        let d = &mut self.discovery;
        let Some(r) = &d.review else { return };
        if d.busy || r.loading {
            return;
        }
        let Some(row) = r.records.get(r.current) else {
            return;
        };
        let key = row["occurrence"].as_i64().unwrap_or_default();
        let draft = &r.drafts[&key];
        if draft.accepted.is_some() {
            return;
        }
        let content = draft.text.read(cx).value().trim().to_owned();
        if content.is_empty() {
            d.note = "请先写下希望保留的项目记忆。".into();
            cx.notify();
            return;
        }
        let Some(id) = row["workspace"].as_i64() else {
            return;
        };
        let source = (!r.manual).then(|| json!([row["document"], row["occurrence"]]));
        let req =
            json!({"op":"save_project_memory","source":source,"content":content,"kind":draft.kind});
        let serial = d.serial;
        d.busy = true;
        d.note = "正在核对来源并保存…".into();
        self.call_in_project(id, req, cx, move |this, res, cx| {
            let d = &mut this.discovery;
            if d.serial != serial {
                return;
            }
            d.busy = false;
            match res {
                Ok(data) => {
                    if let Some(draft) = d.review.as_mut().and_then(|r| r.drafts.get_mut(&key))
                        && let Some(id) = data["id"].as_i64()
                    {
                        draft.accepted = Some((id, content));
                    }
                    d.note = "已采纳为项目记忆，可以查看依据或试试检索。".into();
                    this.load_projects(false, cx);
                }
                Err(e) => {
                    d.note = if e.contains("possible secret") {
                        "可能包含敏感信息，请移除后再试。".into()
                    } else {
                        e
                    }
                }
            }
            cx.notify();
        });
        cx.notify();
    }

    pub(super) fn review_panel(
        &mut self,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let d = &mut self.discovery;
        let home = d.catalog["home"].as_str().unwrap_or("");
        let display_path = |path: &str| {
            path.strip_prefix(home)
                .filter(|_| !home.is_empty())
                .filter(|p| p.starts_with('/') || p.starts_with('\\'))
                .map(|s| format!("~{s}"))
                .unwrap_or_else(|| path.into())
        };
        let review = d.review.as_mut().unwrap();
        let manual = review.manual;
        let errors = if manual {
            0
        } else {
            d.recent.iter().filter(|r| failed(r)).count()
        };
        let title = if manual {
            "写一条项目记忆".into()
        } else if errors > 0 {
            format!("{errors} 个目录需要处理")
        } else {
            "从原话提炼项目记忆".into()
        };
        let mut top = theme::h(10.).child(theme::heading(title, 22., p).flex_1());
        if !d.busy {
            if errors > 0 {
                top = top.child(
                    theme::button("retry", "只重试失败目录", Btn::Secondary, p).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.discovery.selected = this
                                .discovery
                                .recent
                                .iter()
                                .filter(|r| failed(r))
                                .filter_map(|r| r["path"].as_str().map(String::from))
                                .collect();
                            this.start_sessions(cx);
                        }),
                    ),
                );
            }
            if !manual {
                top = top.child(
                    theme::button("more-sessions", "继续导入", Btn::Secondary, p).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.discover_sessions(cx);
                            this.quote_filter
                                .update(cx, |s, cx| s.set_value("", window, cx));
                        }),
                    ),
                );
            }
            top = top.child(
                theme::button("return-library", "返回资料库", Btn::Ghost, p).on_click(cx.listener(
                    |this, _, window, cx| {
                        this.go_home(cx);
                        this.quote_filter
                            .update(cx, |s, cx| s.set_value("", window, cx));
                    },
                )),
            );
        }
        let mut panel = theme::pane(false, p)
            .size_full()
            .p(px(20.))
            .gap(px(14.))
            .child(top);
        let mut body = div().flex().gap(px(16.)).flex_1().min_h(px(0.));
        if !manual {
            let mut summary = theme::v(4.);
            let mut rows = d.recent.iter().collect::<Vec<_>>();
            rows.sort_by_key(|r| !failed(r));
            for row in rows {
                let path = row["path"].as_str().unwrap_or_default();
                summary = summary.child(
                    theme::h(8.)
                        .id(format!("outcome-{path}"))
                        .role(Role::Status)
                        .aria_label(format!("{}，{}", display_path(path), outcome(row)))
                        .child(theme::muted(display_path(path), p).flex_1().truncate())
                        .child(
                            theme::muted(outcome(row), p)
                                .when(failed(row), |t| t.text_color(p.danger())),
                        ),
                );
            }
            panel = panel.child(
                div()
                    .id("batch-summary")
                    .max_h(px(82.))
                    .overflow_y_scrollbar()
                    .child(summary),
            );
            let mut list = theme::v(6.);
            if review.records.is_empty() {
                list = list.child(theme::muted(
                    if review.loading {
                        "正在读取…"
                    } else {
                        "没有可用的用户原话。请检查搜索词、来源状态或继续导入。"
                    },
                    p,
                ));
            }
            for (i, row) in review.records.iter().enumerate() {
                let quote = format::preview(row["quote"].as_str().unwrap_or_default(), 80)
                    .replace('\n', " ");
                let path = row["path"].as_str().unwrap_or_default().to_owned();
                let agent = row["agent"].as_str().unwrap_or_default();
                list = list.child(
                    theme::v(6.)
                        .id(format!("quote-{i}"))
                        .role(Role::Button)
                        .aria_label(format!("{agent} {path} {quote}"))
                        .tab_index(0)
                        .focus_visible(|s| s.border_2().border_color(p.accent()))
                        .cursor_pointer()
                        .p(px(12.))
                        .rounded(px(12.))
                        .bg(if i == review.current {
                            p.success_bg()
                        } else {
                            p.glass()
                        })
                        .child(
                            theme::h(6.)
                                .child(theme::agent_mark(agent, 17.))
                                .child(theme::muted(display_path(&path), p).flex_1().truncate()),
                        )
                        .child(theme::heading(quote, 14., p).truncate())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.discovery.busy
                                && let Some(r) = &mut this.discovery.review
                            {
                                r.current = i;
                                this.discovery.note.clear();
                                cx.notify();
                            }
                        })),
                );
            }
            let offset = review.offset;
            let mut pager = theme::h(8.);
            for (enabled, next, label) in [
                (offset > 0, offset.saturating_sub(20), "上一页"),
                (review.more, offset + 20, "下一页"),
            ] {
                if enabled {
                    pager = pager.child(
                        theme::button(format!("page-{next}"), label, Btn::Ghost, p).on_click(
                            cx.listener(move |this, _, _, cx| this.fetch_records(next, cx)),
                        ),
                    );
                }
            }
            body = body.child(
                theme::v(10.)
                    .w(px(282.))
                    .min_h(px(0.))
                    .flex_shrink_0()
                    .child(theme::heading("所选目录 · 全部用户原话", 15., p))
                    .child(theme::search_box(&self.quote_filter, "search", p))
                    .child(
                        div()
                            .id(format!("quote-list-{offset}"))
                            .flex_1()
                            .min_h(px(0.))
                            .overflow_y_scrollbar()
                            .child(list),
                    )
                    .child(pager),
            );
        }
        if let Some(row) = review.records.get(review.current) {
            let key = row["occurrence"].as_i64().unwrap_or_default();
            let draft = review.drafts.entry(key).or_insert_with(|| Draft {
                text: cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .placeholder("写下以后做这个项目时，应该记得的事…")
                }),
                kind: "decision",
                accepted: None,
            });
            let mut editor = theme::v(14.)
                .p(px(18.))
                .bg(p.surface())
                .rounded(px(18.))
                .child(theme::muted(
                    format!(
                        "仅此项目目录  ·  {}",
                        display_path(row["path"].as_str().unwrap_or_default())
                    ),
                    p,
                ));
            if let Some((id, content)) = &draft.accepted {
                let project = row["workspace"].as_i64().unwrap();
                let text = preview_term(content);
                let action = if text.is_empty() {
                    "打开检索".to_owned()
                } else {
                    format!("检索「{text}」")
                };
                let id = *id;
                editor = editor
                    .child(
                        theme::heading(format!("已采纳  ·  {}", format::kind(draft.kind)), 19., p)
                            .text_color(p.accent()),
                    )
                    .child(theme::heading(content, 17., p))
                    .child(
                        theme::h(8.)
                            .flex_wrap()
                            .child(theme::button("recall", action, Btn::Primary, p).on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.open_project(project, None, cx);
                                    this.quote_filter
                                        .update(cx, |s, cx| s.set_value("", window, cx));
                                    this.task_preview = false;
                                    this.task
                                        .update(cx, |s, cx| s.set_value(text.clone(), window, cx));
                                    this.show_lab(cx);
                                }),
                            ))
                            .child(
                                theme::button(
                                    "inspect-memory",
                                    "查看记忆与来源",
                                    Btn::Secondary,
                                    p,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.open_project(project, None, cx);
                                        this.quote_filter
                                            .update(cx, |s, cx| s.set_value("", window, cx));
                                        this.inspect(id, cx);
                                    },
                                )),
                            ),
                    );
            } else {
                if !manual {
                    let quote = row["quote"].as_str().unwrap_or_default().to_owned();
                    editor = editor
                        .child(
                            theme::h(8.)
                                .child(theme::agent_mark(
                                    row["agent"].as_str().unwrap_or_default(),
                                    20.,
                                ))
                                .child(
                                    theme::muted(
                                        if row["truncated"] == true {
                                            "用户原话 · 节选"
                                        } else {
                                            "用户原话"
                                        },
                                        p,
                                    )
                                    .flex_1(),
                                )
                                .when(row["truncated"] != true, |r| {
                                    r.child(
                                        theme::button("use-quote", "以原话起草", Btn::Ghost, p)
                                            .on_click(cx.listener({
                                                let field = draft.text.clone();
                                                let content = quote.clone();
                                                move |this, _, window, cx| {
                                                    if !field.read(cx).value().trim().is_empty() {
                                                        this.toast(
                                                            "草稿已有内容，清空后可使用原话",
                                                            cx,
                                                        );
                                                        return;
                                                    }
                                                    field.update(cx, |s, cx| {
                                                        s.set_value(content.clone(), window, cx)
                                                    });
                                                }
                                            })),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .id(format!("evidence-{key}"))
                                .max_h(px(118.))
                                .overflow_y_scrollbar()
                                .child(theme::heading(quote, 15., p)),
                        );
                }
                let mut kinds = theme::h(6.).flex_wrap();
                for kind in ["decision", "constraint", "preference", "procedural"] {
                    kinds = kinds.child(
                        theme::button(
                            format!("kind-{kind}"),
                            format::kind(kind),
                            if draft.kind == kind {
                                Btn::Primary
                            } else {
                                Btn::Ghost
                            },
                            p,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.discovery.busy
                                && let Some(draft) = this
                                    .discovery
                                    .review
                                    .as_mut()
                                    .and_then(|r| r.drafts.get_mut(&key))
                            {
                                draft.kind = kind;
                                cx.notify();
                            }
                        })),
                    );
                }
                editor = editor
                    .child(kinds)
                    .child(
                        div()
                            .p(px(12.))
                            .border_1()
                            .border_color(p.edge())
                            .rounded(px(12.))
                            .bg(p.glass())
                            .child(theme::text_box(&draft.text, 92.)),
                    )
                    .child(
                        theme::h(8.)
                            .flex_wrap()
                            .child(theme::muted("采纳后可在此项目中检索。", p).flex_1())
                            .child(
                                theme::button("save-review", "采纳为项目记忆", Btn::Primary, p)
                                    .when(d.busy || review.loading, |b| {
                                        b.opacity(0.5).tab_stop(false)
                                    })
                                    .when(!d.busy && !review.loading, |b| {
                                        b.on_click(
                                            cx.listener(|this, _, _, cx| this.save_review(cx)),
                                        )
                                    }),
                            ),
                    );
            }
            body = body.child(
                div()
                    .id("review-scroll")
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_y_scrollbar()
                    .child(editor),
            );
        }
        panel
            .child(body)
            .when(!d.note.is_empty(), |r| r.child(status(d.note.clone(), p)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_writes_are_not_necessarily_current() {
        let mut row = json!({"messages":0,"unchanged":1,"appended":0,"snapshots":0});
        assert!(outcome(&row).contains("已是最新"));
        for key in [
            "skipped",
            "unfinished",
            "withdrawn",
            "errors",
            "snapshots",
            "appended",
        ] {
            row[key] = json!(1);
            assert!(!outcome(&row).contains("已是最新"), "{key}");
            row[key] = json!(0);
        }
    }
    #[test]
    fn preview_uses_literal_terms() {
        assert_eq!(preview_term("用 pnpm 安装依赖"), "pnpm");
        assert_eq!(preview_term("依赖管理，使用中文"), "依赖管理");
        assert_eq!(preview_term("。"), "");
    }
}
