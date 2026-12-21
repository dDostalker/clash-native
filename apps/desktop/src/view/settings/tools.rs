use super::*;

pub(super) fn render(s: &State, t: Theme, compact: bool) -> El {
    if !s.status.is_running() {
        return group(t)
            .py(16.)
            .child(label("内核未启动", 14., t.text_secondary));
    }
    let mut controls = group(t).py(14.).gap(8.);
    let clear = [
        ("清理 DNS", Tool::FlushDns),
        ("清理 Fake-IP", Tool::FlushFakeIp),
    ];
    let inspect = [
        ("内核版本", Tool::Version),
        ("分流规则", Tool::Rules),
        ("提供者", Tool::Providers),
    ];
    for items in [clear.as_slice(), inspect.as_slice()] {
        let mut bar = row().w_full().gap(8.);
        for (name, tool) in items {
            bar = bar.child(
                button(name, Command::Tool(tool.clone()), t)
                    .px(2.)
                    .w(0.)
                    .grow(1.),
            );
        }
        controls = controls.child(bar);
    }
    let mut page = section().child(controls);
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
        page = page.child(panel.child(nav));
    }
    page
}
