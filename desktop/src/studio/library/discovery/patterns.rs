mod sharing;
use super::*;

impl Studio {
    fn pattern_context(&mut self, e: &Value, cx: &mut Context<Self>) {
        let d = &mut self.discovery;
        if d.busy {
            return;
        }
        let Some(id) = e["occurrence"].as_i64() else {
            return;
        };
        if d.context
            .as_ref()
            .is_some_and(|(current, _)| *current == id)
        {
            d.context = None;
            cx.notify();
            return;
        }
        let Some(project) = e["workspace"].as_i64() else {
            return;
        };
        let serial = d.serial;
        d.busy = true;
        self.call_in_project(
            project,
            json!({"op":"detail","id":e["document"],"occurrence":id}),
            cx,
            move |this, result, cx| {
                let d = &mut this.discovery;
                if serial != d.serial {
                    return;
                }
                d.busy = false;
                match result {
                    Ok(mut data) => d.context = Some((id, data["session"].take())),
                    Err(error) => d.note = error,
                }
                cx.notify();
            },
        );
    }

    pub(super) fn request_patterns(&mut self, request: Value, saved: bool, cx: &mut Context<Self>) {
        let d = &mut self.discovery;
        if d.busy {
            return;
        }
        let serial = d.serial;
        d.busy = true;
        d.context = None;
        d.saved = saved;
        d.note = "正在核对来源…".into();
        cx.notify();
        self.call(request, cx, move |this, result, cx| {
            let d = &mut this.discovery;
            if serial != d.serial {
                return;
            }
            d.busy = false;
            match result {
                Ok(data) => {
                    d.confirm = None;
                    d.note.clear();
                    d.patterns = Some(data);
                }
                Err(e) => {
                    d.note = e;
                    if !saved {
                        d.patterns = None;
                    }
                }
            }
            cx.notify();
        });
    }

    pub(super) fn pattern_cards(
        &self,
        data: &Value,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let d = &self.discovery;
        let items = data["items"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut list = theme::v(12.);
        if items.is_empty() {
            list = list.child(theme::muted(
                if d.saved {
                    "暂无跨项目记忆。返回会话目录，勾选至少两个不同仓库的已导入目录，点击「提炼共同经验」。"
                } else {
                    "暂未发现共同经验。"
                },
                p,
            ));
        }
        for (i, item) in items.iter().enumerate() {
            let evidence = item["evidence"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            let active = item["state"] == "active";
            let lead = item["state"] == "lead";
            let status = if active {
                "已采纳"
            } else if lead {
                "待项目采纳"
            } else {
                "待审核"
            };
            let kind = match item["kind"].as_str() {
                Some("decision") => "决策",
                Some("constraint") => "约束",
                Some("preference") => "偏好",
                _ => "工作方法",
            };
            let mut card = theme::v(10.)
                .p(px(18.))
                .rounded(px(14.))
                .bg(p.glass())
                .child(theme::muted(
                    if d.saved {
                        if item["group"].is_null() {
                            format!("{kind} · 个人")
                        } else {
                            kind.to_owned()
                        }
                    } else {
                        format!("{kind} · {} 个项目 · {status}", evidence.len())
                    },
                    p,
                ))
                .child(theme::heading(
                    item["content"].as_str().unwrap_or_default(),
                    18.,
                    p,
                ));
            for (j, e) in evidence.iter().enumerate() {
                let agent = e["agent"].as_str().unwrap_or_default();
                let home = d.catalog["home"].as_str().unwrap_or_default();
                let dir = e["project"].as_str().unwrap_or_default();
                let short = dir
                    .strip_prefix(home)
                    .filter(|s| s.starts_with('/'))
                    .map(|suffix| format!("~{suffix}"))
                    .unwrap_or_else(|| dir.into());
                let file = e["path"]
                    .as_str()
                    .unwrap_or_default()
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or_default();
                let pos = e["position"].as_str().unwrap_or_default();
                let memory = e["memory"]
                    .as_i64()
                    .map(|id| format!(" · #{id}"))
                    .unwrap_or_default();
                let context = d.context.as_ref().filter(|(id, _)| e["occurrence"] == *id);
                let reference = e.clone();
                card = card.child(
                    theme::h(10.)
                        .child(theme::agent_mark(agent, 20.))
                        .child(
                            theme::v(3.)
                                .flex_1()
                                .min_w(px(0.))
                                .child(theme::muted(
                                    format!("{} · {short}{memory}", format::agent(agent)),
                                    p,
                                ))
                                .when(!d.saved || e["quote"] != item["content"], |row| {
                                    row.child(
                                        div().text_size(px(14.)).text_color(p.ink()).child(
                                            e["quote"].as_str().unwrap_or_default().to_owned(),
                                        ),
                                    )
                                }),
                        )
                        .child(
                            theme::button(
                                format!("context-{i}-{j}"),
                                if context.is_some() {
                                    "收起"
                                } else {
                                    "查看上下文"
                                },
                                Btn::Ghost,
                                p,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| this.pattern_context(&reference, cx),
                            )),
                        ),
                );
                if lead && e["memory"].is_null() {
                    let action = format!("local-{i}-{j}");
                    let label = if d.confirm.as_ref() == Some(&action) {
                        "确认采纳，允许本项目 Agent 召回"
                    } else {
                        "采纳为项目记忆"
                    };
                    let key = item["key"].clone();
                    let occurrence = e["occurrence"].clone();
                    card=card.child(theme::h(6.).justify_end().child(theme::button(action.clone(),label,Btn::Secondary,p)
                        .on_click(cx.listener(move|this,_,_,cx|{
                            let d=&mut this.discovery;
                            if d.busy{return}
                            if d.confirm.as_ref()!=Some(&action) {
                                d.confirm=Some(action.clone());
                                cx.notify();
                                return;
                            }
                            let req=json!({"op":"confirm_pattern_source","paths":d.selected,"key":key,"occurrence":occurrence});
                            this.request_patterns(req,false,cx);
                        }))));
                }
                if let Some((_, session)) = context {
                    let mut turns = theme::v(8.).p(px(14.)).bg(p.hover()).rounded(px(10.));
                    if let Some(messages) = session["messages"].as_array() {
                        for (n, m) in messages.iter().enumerate() {
                            let label = if m["role"] == "user" {
                                "用户"
                            } else {
                                "助手"
                            };
                            let text = m["content"].as_str().unwrap_or_default();
                            turns = turns.child(
                                div()
                                    .text_size(px(14.))
                                    .text_color(if session["matched"] == n {
                                        p.accent()
                                    } else {
                                        p.ink()
                                    })
                                    .child(format!("{label} · {text}")),
                            );
                        }
                    }
                    card = card
                        .child(turns.child(theme::muted(format!("{file} · {pos}"), p).truncate()));
                }
            }
            let mut actions = theme::h(8.).justify_end();
            if d.saved {
                if let Some(members) = item["group"]["members"].as_array() {
                    let label = format!("项目组 · {} 个项目", members.len());
                    let key = item["key"].clone();
                    let expanded = d.confirm.as_deref() == key.as_str();
                    let toggle = theme::button(format!("group-{i}"), label, Btn::Secondary, p);
                    actions = actions.child(toggle.on_click(cx.listener(move |this, _, _, cx| {
                        this.discovery.confirm = if expanded {
                            None
                        } else {
                            key.as_str().map(String::from)
                        };
                        cx.notify();
                    })));
                    if expanded {
                        let registered = data["projects"]
                            .as_array()
                            .map(Vec::as_slice)
                            .unwrap_or_default();
                        let paths = members
                            .iter()
                            .chain(registered)
                            .filter_map(Value::as_str)
                            .collect::<BTreeSet<_>>();
                        for (j, path) in paths.into_iter().enumerate() {
                            let member = members.iter().any(|m| m == path);
                            let label = if member { "移出" } else { "加入" };
                            let req = json!({"op":"pattern_member","key":item["key"],"revision":item["group"]["revision"],"project":path,"member":!member});
                            let button =
                                theme::button(format!("member-{i}-{j}"), label, Btn::Secondary, p);
                            card = card.child(
                                theme::h(8.).child(theme::muted(path, p).flex_1()).child(
                                    button.on_click(cx.listener(move |this, _, _, cx| {
                                        this.request_patterns(req.clone(), true, cx)
                                    })),
                                ),
                            );
                        }
                    }
                }
                card = card.child(self.share_card(item, data, i, p, cx));
                let key = item["key"].clone();
                actions = actions.child(
                    theme::button(format!("revoke-{i}"), "撤销采纳", Btn::Danger, p).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.request_patterns(
                                json!({"op":"revoke_pattern","key":key}),
                                true,
                                cx,
                            )
                        }),
                    ),
                );
            } else if !active {
                for (approve, grouped, label, kind) in [
                    (false, false, "忽略", Btn::Ghost),
                    (true, true, "采纳到来源项目组", Btn::Secondary),
                    (true, false, "采纳为个人记忆", Btn::Primary),
                ] {
                    if approve && lead {
                        continue;
                    }
                    let key = item["key"].clone();
                    let button =
                        theme::button(format!("review-{i}-{approve}-{grouped}"), label, kind, p);
                    actions=actions.child(button.on_click(cx.listener(move|this,_,_,cx|{
                        let req=json!({"op":"review_pattern","key":key,"paths":this.discovery.selected,"approve":approve,"grouped":grouped});
                        this.request_patterns(req,false,cx);
                    })));
                }
            }
            list = list.child(card.child(actions));
        }
        let title = if d.saved {
            "跨项目记忆"
        } else {
            "共同经验"
        };
        theme::pane(false, p)
            .size_full()
            .p(px(24.))
            .gap(px(14.))
            .child(
                theme::h(10.)
                    .child(theme::heading(format!("{title} · {} 条", items.len()), 23., p).flex_1())
                    .child(
                        theme::button("back-picker", "返回会话目录", Btn::Secondary, p).on_click(
                            cx.listener(|this, _, _, cx| {
                                let d = &mut this.discovery;
                                if d.busy {
                                    return;
                                }
                                d.patterns = None;
                                d.confirm = None;
                                d.note.clear();
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .child(
                div()
                    .id("pattern-list")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scrollbar()
                    .child(list),
            )
            .when(!d.note.is_empty(), |panel| {
                panel.child(theme::muted(d.note.clone(), p))
            })
    }
}
