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
        let title = format!("Agent 召回授权 · {}", grants.len());
        let mut card = theme::v(8.).child(theme::h(6.).child(
            theme::button(format!("grant-{i}"), title, Btn::Secondary, p).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.discovery.confirm = (!open).then(|| panel.clone());
                    this.discovery.target = None;
                    this.discovery.channel = None;
                    for field in [&this.grant_trigger, &this.grant_summary] {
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
            card = card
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
        card=card.child(theme::muted("选择目标项目。任务包含关键词且无项目记忆命中时，才会发送关键词和摘要。请移除项目名、路径和敏感信息。",p));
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
        card = card
            .child(row)
            .child(theme::search_box(&self.grant_trigger, "filter", p))
            .child(theme::search_box(&self.grant_summary, "book", p));
        if let Some(target) = d.target.clone() {
            card=card.child(theme::h(6.).child(theme::button(format!("allow-{i}"),"授权召回",Btn::Primary,p).on_click(cx.listener(move|this,_,_,cx|{
                let req=json!({"op":"grant_shared","grant":{"target":target,"key":key,"channel":channel,
                    "condition":this.grant_trigger.read(cx).value().to_string(),"summary":this.grant_summary.read(cx).value().to_string()}});
                this.request_patterns(req,true,cx)
            }))));
        }
        card
    }
}
