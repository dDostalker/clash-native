use super::*;

pub(super) fn render(s: &State, t: Theme, compact: bool) -> El {
    if !s.status.is_running() {
        return group(t)
            .py(16.)
            .child(label("内核未启动", 14., t.text_secondary));
    }
    let mut page = section();
    let mut dns = group(t).py(14.).gap(10.).child(heading("DNS 查询", t));
    let input = row()
        .w(0.)
        .grow(1.)
        .h(34.)
        .center_y()
        .px(8.)
        .fill(t.bg)
        .radius(7.)
        .child(
            rune::text_input(&s.settings.domain, ui_font(14., 400.))
                .key("dns-query")
                .label("域名")
                .placeholder("example.com", t.text_secondary)
                .w_full()
                .color(t.text)
                .on_edit(|s: &mut State| &mut s.settings.domain),
        );
    let mut query = row().w_full().gap(6.).center_y().child(input);
    for (name, ipv6) in [("A", false), ("AAAA", true)] {
        query = query.child(
            action(name, t, move |s| {
                dispatch(
                    s,
                    "查询 DNS",
                    &Command::Tool(Tool::Lookup {
                        domain: s.settings.domain.text.clone(),
                        ipv6,
                    }),
                )
            })
            .px(8.),
        );
    }
    dns = dns.child(query).child(
        row()
            .gap(6.)
            .child(button("清理 DNS", Command::Tool(Tool::FlushDns), t))
            .child(button("清理 Fake-IP", Command::Tool(Tool::FlushFakeIp), t)),
    );
    page = page.child(dns);
    let mut bar = row().gap(6.).w_full();
    for (name, tool) in [
        ("内核版本", Tool::Version),
        ("分流规则", Tool::Rules),
        ("提供者", Tool::Providers),
    ] {
        bar = bar.child(button(name, Command::Tool(tool), t).px(if compact { 5. } else { 12. }));
    }
    page = page.child(bar);
    let state = &s.settings;
    if let Some(msg) = &state.message {
        page = page.child(
            group(t)
                .py(12.)
                .child(label(msg, 14., t.text).w_full().wrap()),
        );
    }
    if let Some(items) = &state.providers {
        let mut panel = group(t)
            .py(14.)
            .gap(10.)
            .child(heading(&format!("提供者 · {}", items.len()), t));
        for (name, rules) in items {
            let mut line = row().gap(6.).w_full().center_y().child(
                label(
                    format!("{} · {name}", if *rules { "规则" } else { "节点" }),
                    14.,
                    t.text,
                )
                .w(0.)
                .grow(1.)
                .elide_middle(),
            );
            if !rules {
                line = line.child(
                    button("健康检查", Command::Tool(Tool::Health(name.clone())), t)
                        .px(6.)
                        .key(format!("check-{name}")),
                );
            }
            panel = panel.child(
                line.child(
                    button(
                        "更新",
                        Command::Tool(Tool::Update {
                            name: name.clone(),
                            rules: *rules,
                        }),
                        t,
                    )
                    .px(6.)
                    .key(format!("update-{rules}-{name}")),
                ),
            );
        }
        page = page.child(panel);
    }
    if let Some(rules) = &state.rules {
        let q = state.query.text.trim().to_lowercase();
        let mut panel = group(t).py(12.).gap(8.).child(
            row()
                .w_full()
                .center_y()
                .px(8.)
                .h(34.)
                .radius(6.)
                .fill(t.bg)
                .child(
                    rune::text_input(&state.query, ui_font(14., 400.))
                        .w_full()
                        .key("rule-filter")
                        .label("搜索规则")
                        .placeholder("类型、内容或策略", t.text_secondary)
                        .color(t.text)
                        .on_edit(|s: &mut State| {
                            s.settings.page = 0;
                            &mut s.settings.query
                        }),
                ),
        );
        let mut matched = 0;
        const SIZE: usize = 30;
        for (index, r) in rules.iter().enumerate() {
            if !q.is_empty()
                && ![&r.kind, &r.payload, &r.proxy]
                    .iter()
                    .any(|v| v.to_lowercase().contains(&q))
            {
                continue;
            }
            if matched / SIZE == state.page {
                panel = panel.child(divider(t)).child(
                    row()
                        .w_full()
                        .gap(6.)
                        .child(label(
                            format!("{}  {}", index + 1, r.kind),
                            14.,
                            t.text_secondary,
                        ))
                        .child(spacer())
                        .child(
                            label(&r.proxy, 14., t.text)
                                .max_w(if compact { 100. } else { 260. })
                                .elide_middle(),
                        ),
                );
                if !r.payload.is_empty() {
                    panel = panel.child(label(&r.payload, 14., t.text).w_full().wrap());
                }
            }
            matched += 1;
        }
        let mut nav = row()
            .w_full()
            .center_y()
            .gap(6.)
            .child(label(format!("{matched} 条"), 14., t.text_secondary))
            .child(spacer());
        if state.page > 0 {
            nav = nav.child(action("上一页", t, |s| {
                s.settings.page = s.settings.page.saturating_sub(1)
            }));
        }
        if (state.page + 1) * SIZE < matched {
            nav = nav.child(action("下一页", t, |s| s.settings.page += 1));
        }
        page = page.child(nav).child(panel);
    }
    page
}
