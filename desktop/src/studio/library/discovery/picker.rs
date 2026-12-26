use super::*;
use gpui_kit::{Div, Role, Toggled};

fn path(row: &Value) -> &str {
    row["path"].as_str().unwrap_or_default()
}
fn total(rows: &[&Value]) -> i64 {
    rows.iter().filter_map(|r| r["sessions"].as_i64()).sum()
}
fn matches(row: &Value, term: &str) -> bool {
    term.is_empty()
        || path(row).to_lowercase().contains(term)
        || row["repository"]
            .as_str()
            .unwrap_or_default()
            .to_lowercase()
            .contains(term)
        || row["agents"].as_object().is_some_and(|a| {
            a.keys()
                .any(|key| format::agent(key).to_lowercase().contains(term))
        })
}

impl Studio {
    fn folder_row(
        &self,
        rows: &[&Value],
        index: usize,
        expanded: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let d = &self.discovery;
        let first = rows[0];
        let grouped = rows.len() > 1;
        let key = if grouped {
            first["repository"].as_str().unwrap_or_default()
        } else {
            path(first)
        }
        .to_owned();
        let label = std::path::Path::new(&key)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let paths = rows.iter().map(|f| path(f).to_owned()).collect::<Vec<_>>();
        let n = paths.iter().filter(|s| d.selected.contains(*s)).count();
        let all = n == paths.len();
        let partial = n > 0 && !all;
        let imported = rows.iter().filter(|r| r["imported"] == true).count();
        let amount = format!("{} 个会话", format::comma(total(rows)));
        let mut line = theme::h(10.)
            .id(format!("select-{grouped}-{index}"))
            .role(Role::CheckBox)
            .aria_label(format!(
                "{}，已选 {n}/{} 个目录，{amount}",
                d.short(&key),
                rows.len()
            ))
            .aria_toggled(if all {
                Toggled::True
            } else if partial {
                Toggled::Mixed
            } else {
                Toggled::False
            })
            .tab_index(0)
            .tab_stop(!d.busy)
            .focus_visible(|s| s.border_2().border_color(p.accent()))
            .flex_1()
            .min_w(px(0.))
            .p(px(10.))
            .rounded(px(theme::Radius::ROW))
            .cursor_pointer()
            .bg(if n > 0 { p.success_bg() } else { p.glass() })
            .hover(move |s| s.bg(p.hover()))
            .child(theme::check(all, p).when(partial, |c| {
                c.flex()
                    .items_center()
                    .justify_center()
                    .child(div().w(px(8.)).h(px(2.)).bg(p.accent()))
            }))
            .child(
                theme::v(2.)
                    .flex_1()
                    .min_w(px(0.))
                    .child(theme::heading(label, 15., p).truncate())
                    .child(theme::muted(d.short(&key), p).truncate()),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                let d = &mut this.discovery;
                if d.busy {
                    return;
                }
                d.confirm = None;
                for path in &paths {
                    if all {
                        d.selected.remove(path);
                    } else {
                        d.selected.insert(path.clone());
                    }
                }
                cx.notify();
            }));
        if imported > 0 {
            line = line.child(
                theme::muted(
                    if grouped {
                        format!("{imported} 个目录已导入")
                    } else {
                        "已导入".into()
                    },
                    p,
                )
                .text_color(p.accent()),
            );
        }
        let agents = rows
            .iter()
            .filter_map(|f| f["agents"].as_object())
            .flat_map(|a| a.keys())
            .collect::<BTreeSet<_>>();
        for agent in agents {
            line = line.child(theme::agent_mark(agent, 18.));
        }
        let updated = rows
            .iter()
            .filter_map(|f| f["modified"].as_i64())
            .max()
            .unwrap_or_default();
        let meta = if grouped {
            format!("已选 {n}/{} 个目录", rows.len())
        } else if updated > 0 {
            format::when(&json!(updated), true)
        } else {
            "来源离线".into()
        };
        let mut row = theme::h(6.).child(
            line.child(
                theme::v(2.)
                    .items_end()
                    .child(theme::muted(amount, p))
                    .child(theme::muted(meta, p)),
            ),
        );
        if grouped {
            let label = if expanded {
                "收起目录"
            } else {
                "选目录"
            };
            return row.child(
                theme::button(format!("expand-{index}"), label, Btn::Ghost, p)
                    .aria_expanded(expanded)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let d = &mut this.discovery;
                        d.confirm = None;
                        if !d.expanded.remove(&key) {
                            d.expanded.insert(key.clone());
                        }
                        cx.notify();
                    })),
            );
        }
        if imported == 0 {
            return row;
        }
        let synced = d.catalog["scheduled"]
            .as_array()
            .is_some_and(|a| a.contains(&first["path"]));
        if synced {
            return row.child(theme::muted("需先关闭定时同步才能撤回", p));
        }
        let confirm = d.confirm.as_ref() == Some(&key);
        let impact =
            "撤回此目录所有批次的非归档会话证据，相关记忆可能失去依据。保留原文件和审核记录。";
        let button = theme::button(
            format!("detach-{index}"),
            if confirm { "确认撤回" } else { "撤回" },
            if confirm { Btn::Danger } else { Btn::Ghost },
            p,
        )
        .aria_label(if confirm {
            format!("确认撤回 {}。{impact}", d.short(&key))
        } else {
            format!("撤回 {}", d.short(&key))
        })
        .on_click(cx.listener(move |this, _, _, cx| this.detach_directory(key.clone(), cx)));
        if !confirm {
            return row.child(button);
        }
        row = row.child(
            theme::button(format!("cancel-{index}"), "取消", Btn::Secondary, p).on_click(
                cx.listener(|this, _, _, cx| {
                    this.discovery.confirm = None;
                    cx.notify();
                }),
            ),
        );
        theme::v(4.).child(row).child(
            theme::h(10.)
                .p(px(10.))
                .bg(p.warn_bg())
                .rounded(px(12.))
                .child(theme::muted(impact, p).flex_1())
                .child(button),
        )
    }

    pub(in crate::studio::library) fn session_picker(
        &mut self,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.discovery.review.is_some() {
            return self.review_panel(p, window, cx);
        }
        let d = &self.discovery;
        if let Some(data) = &d.patterns {
            return self.pattern_cards(data, p, cx);
        }
        let term = self.session_filter.read(cx).value().trim().to_lowercase();
        let mut listing = theme::v(5.);
        let folders = d.folders();
        let chosen = folders
            .iter()
            .filter(|r| d.selected.contains(path(r)))
            .collect::<Vec<_>>();
        let repos = chosen
            .iter()
            .filter(|r| r["imported"] == true)
            .filter_map(|r| r["repository"].as_str())
            .collect::<BTreeSet<_>>()
            .len();
        let ready = repos >= 2 && chosen.iter().all(|r| r["imported"] == true);
        let groups = folders.chunk_by(|a, b| a["repository"] == b["repository"]);
        let mut found = 0;
        let mut count = 0;
        let mut index = 0;
        for group in groups {
            count += 1;
            let key = group[0]["repository"].as_str().unwrap_or_default();
            let expanded = d.expanded.contains(key);
            let rows = group.iter().collect::<Vec<_>>();
            let grouped = rows.len() > 1;
            if grouped && term.is_empty() {
                listing = listing.child(self.folder_row(&rows, index, expanded, p, cx));
            }
            for f in group {
                index += 1;
                if !matches(f, &term) {
                    continue;
                }
                found += 1;
                if !grouped || expanded || !term.is_empty() {
                    let row = self.folder_row(&[f], index, false, p, cx);
                    listing =
                        listing.child(row.when(grouped && term.is_empty(), |r| r.ml(px(30.))));
                }
            }
        }
        if found == 0 && !d.busy {
            let hint = if d.catalog.is_null() || d.catalog["errors"] != 0 {
                "未能完整读取会话，请检查目录权限并重新扫描。"
            } else if folders.is_empty() {
                "没有定位到可用的会话目录。仅使用 Cursor 时，先打开项目目录再重新扫描。"
            } else {
                "没有匹配的目录，请调整搜索词。"
            };
            listing = listing.child(theme::muted(hint, p).p(px(16.))).child(
                theme::h(8.).child(
                    theme::button("manual-note", "手动写一条", Btn::Secondary, p)
                        .on_click(cx.listener(|this, _, _, cx| this.choose_directory(true, cx))),
                ),
            );
        }
        let mut marks = theme::h(10.).flex_wrap().child(theme::muted("全部来源", p));
        if let Some(agents) = d.catalog["agents"].as_object() {
            for (agent, n) in agents {
                marks = marks.child(theme::h(4.).child(theme::agent_mark(agent, 19.)).child(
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
        let selected = format!(
            "已选 {} 个目录 · {} 个会话",
            chosen.len(),
            format::comma(total(&chosen))
        );
        let enabled = !d.busy && !chosen.is_empty();
        let mut actions = theme::h(8.)
            .flex_wrap()
            .child(theme::heading("选择要导入的项目", 22., p).flex_1());
        if !d.recent.is_empty() && !d.busy {
            actions = actions.child(
                theme::button("recent-batch", "最近结果", Btn::Secondary, p)
                    .on_click(cx.listener(|this, _, _, cx| this.show_results(cx))),
            );
        }
        actions = actions
            .child(
                theme::button("saved-patterns", "跨项目记忆", Btn::Secondary, p).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.request_patterns(json!({"op":"saved_patterns"}), true, cx)
                    }),
                ),
            )
            .child(
                theme::icon_button("rescan-sessions", "refresh", "重新扫描", Btn::Secondary, p)
                    .on_click(cx.listener(|this, _, _, cx| this.discover_sessions(cx))),
            )
            .when(!d.busy, |r| {
                r.child(
                    theme::button("close-catalog", "返回", Btn::Ghost, p)
                        .on_click(cx.listener(|this, _, _, cx| this.go_home(cx))),
                )
            });
        let note = if d.note.is_empty() {
            "按目录导入所有工具的会话，包括已有会话的最新消息。搜索只筛选目录，采纳前不会成为项目记忆。".into()
        } else {
            d.note.clone()
        };
        let scope = format!(
            "{count} 个项目 · 匹配 {found}/{} 个目录 · 按近期活跃度排序",
            folders.len()
        );
        let extract = theme::button("find-patterns", "提炼共同经验", Btn::Secondary, p).on_click(
            cx.listener(move |this, _, _, cx| {
                if ready {
                    this.request_patterns(
                        json!({"op":"session_patterns","paths":this.discovery.selected}),
                        false,
                        cx,
                    );
                } else if !this.discovery.busy {
                    this.discovery.note = format!(
                        "请只勾选已导入的目录，至少来自两个不同仓库。当前满足 {repos} 个仓库。"
                    );
                    cx.notify();
                }
            }),
        );
        let import = theme::button(
            "import-sessions",
            if d.busy {
                "处理中…"
            } else {
                "导入并查看原话"
            },
            Btn::Primary,
            p,
        )
        .aria_label(format!("导入并查看原话，{selected}"))
        .when(!enabled, |b| {
            b.opacity(0.48).tab_stop(false).cursor_default()
        })
        .when(enabled, |b| {
            b.on_click(cx.listener(|this, _, _, cx| this.start_sessions(cx)))
        });
        theme::pane(false, p)
            .size_full()
            .p(px(20.))
            .gap(px(12.))
            .child(actions)
            .child(
                theme::h(14.)
                    .child(theme::search_box(&self.session_filter, "search", p).flex_1())
                    .child(theme::muted(scope, p)),
            )
            .child(marks)
            .child(
                div()
                    .id(format!("session-list-{}", !term.is_empty()))
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scrollbar()
                    .child(listing),
            )
            .child(status(note, p))
            .child(
                theme::h(10.)
                    .child(theme::heading(selected, 15., p).flex_1())
                    .child(extract)
                    .child(import),
            )
    }
}
