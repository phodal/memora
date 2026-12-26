use super::*;

impl Studio {
    pub(super) fn share_card(
        &self,
        item: &Value,
        data: &Value,
        i: usize,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let d = &self.discovery;
        let key = item["key"].clone();
        let panel = format!("grant:{key}");
        let open = d.confirm.as_ref() == Some(&panel);
        let grants = data["grants"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|g| g["key"] == key)
            .collect::<Vec<_>>();
        let status = if grants.iter().any(|g| g["conflict"] == true) {
            " · 有冲突待处理"
        } else if grants.iter().any(|g| g["overridden"] == true) {
            " · 项目组约定优先"
        } else {
            ""
        };
        let title = format!("Agent 召回授权 · {}{status}", grants.len());
        let mut card = theme::v(8.).child(theme::h(6.).child(
            theme::button(format!("grant-{i}"), title, Btn::Secondary, p).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.discovery.confirm = (!open).then(|| panel.clone());
                    this.discovery.target = None;
                    this.discovery.channel = None;
                    this.discovery.semantic = false;
                    for field in [&this.grant_trigger, &this.grant_topic, &this.grant_summary] {
                        field.update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    cx.notify()
                },
            )),
        ));
        if !open {
            return card;
        }
        for (j, g) in grants.iter().enumerate() {
            let req = json!({"op":"ungrant_shared","reference":g["reference"]});
            let info = format!(
                "{} · {} · 已送达 {} 次",
                g["channel"].as_str().unwrap_or_default().to_uppercase(),
                g["target"].as_str().unwrap_or_default(),
                g["deliveries"]
            );
            let mode = if g["semantic"] == true {
                "关键词及语义"
            } else {
                "仅关键词"
            };
            let warning = if let Some(other) = g["conflicting_summary"].as_str() {
                format!(
                    " · 另一条约定要求“{other}”。同级授权存在分歧，已暂停此主题。请核对并撤销不适用的授权。"
                )
            } else if g["overridden"] == true {
                " · 同一主题已有项目组约定，暂停此个人授权。".into()
            } else {
                String::new()
            };
            card = card
                .child(theme::muted(
                    format!(
                        "{} · 决策主题 · {}{}",
                        mode,
                        g["topic"].as_str().unwrap_or_default(),
                        warning
                    ),
                    p,
                ))
                .child(theme::h(8.).child(theme::muted(info, p).flex_1()).child(
                    theme::button(format!("ungrant-{i}-{j}"), "撤销授权", Btn::Danger, p).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.request_patterns(req.clone(), true, cx)
                        }),
                    ),
                ))
                .child(theme::muted(
                    format!(
                        "{} → {}",
                        g["condition"].as_str().unwrap_or_default(),
                        g["summary"].as_str().unwrap_or_default()
                    ),
                    p,
                ));
        }
        card=card.child(theme::muted("项目记忆优先。互斥建议请填相同主题，项目组约定优先，同级分歧暂缓发送。Agent 会收到关键词与摘要，请移除来源细节。",p));
        for (j, t) in data["projects"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            if item["group"]["members"]
                .as_array()
                .is_some_and(|members| !members.contains(t))
            {
                continue;
            }
            let Some(path) = t.as_str() else { continue };
            let selected = d.target.as_deref() == Some(path);
            let target = path.to_owned();
            let btn = theme::button(
                format!("target-{i}-{j}"),
                if selected { "已选" } else { "选择" },
                if selected {
                    Btn::Primary
                } else {
                    Btn::Secondary
                },
                p,
            );
            card = card.child(theme::h(6.).child(theme::muted(path, p).flex_1()).child(
                btn.on_click(cx.listener(move |this, _, _, cx| {
                    this.discovery.target = Some(target.clone());
                    cx.notify()
                })),
            ));
        }
        let channel = d.channel.unwrap_or("mcp");
        let mut row = theme::h(6.);
        for name in ["mcp", "cli", "hook"] {
            row = row.child(
                theme::button(
                    format!("channel-{i}-{name}"),
                    name.to_uppercase(),
                    if channel == name {
                        Btn::Primary
                    } else {
                        Btn::Secondary
                    },
                    p,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.discovery.channel = Some(name);
                    cx.notify()
                })),
            );
        }
        let semantic = d.semantic;
        let toggle = theme::button(
            format!("semantic-{i}"),
            if semantic {
                "关键词及语义 ✓"
            } else {
                "仅关键词"
            },
            Btn::Secondary,
            p,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.discovery.semantic = !semantic;
            cx.notify()
        }));
        card = card
            .child(row.child(toggle))
            .child(theme::muted("点击匹配方式切换。语义匹配将任务、关键词和摘要发送给本机向量服务，离线时仅匹配关键词。",p))
            .child(theme::search_box(&self.grant_topic,"book",p))
            .child(theme::search_box(&self.grant_trigger, "filter", p))
            .child(theme::search_box(&self.grant_summary, "book", p));
        if let Some(target) = d.target.clone() {
            card=card.child(theme::h(6.).child(theme::button(format!("allow-{i}"),"授权召回",Btn::Primary,p).on_click(cx.listener(move|this,_,_,cx|{
                let req=json!({"op":"grant_shared","grant":{"target":target,"key":key,"channel":channel,
                    "semantic":semantic,"topic":this.grant_topic.read(cx).value().to_string(),
                    "condition":this.grant_trigger.read(cx).value().to_string(),"summary":this.grant_summary.read(cx).value().to_string()}});
                this.request_patterns(req,true,cx)
            }))));
        }
        card
    }
}
