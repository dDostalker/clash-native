use super::*;

pub(super) fn render(s: &State, t: Theme) -> El {
    let mut list = section().child(
        row()
            .w_full()
            .center_y()
            .child(heading("策略组与节点", t))
            .child(spacer())
            .child(button("刷新", Command::Refresh, t)),
    );
    if s.proxy_error {
        return list.child(label("读取失败，请刷新", 14., t.text_secondary));
    }
    let groups: Vec<_> = s.proxies.iter().filter(|p| !p.all.is_empty()).collect();
    let expanded = s
        .group
        .as_deref()
        .unwrap_or_else(|| groups.first().map_or("", |g| &g.name));
    for group in groups {
        let name = group.name.clone();
        let open = expanded == name;
        let mut block = col().w_full().gap(6.).child(divider(t)).child(
            row()
                .w_full()
                .h(38.)
                .center_y()
                .gap(8.)
                .key(format!("group-{name}"))
                .role("button")
                .label(name.clone())
                .on_press(move |s: &mut State| {
                    s.group = Some(if open { String::new() } else { name.clone() })
                })
                .child(label(if open { "−" } else { "+" }, 18., t.text_secondary))
                .child(heading(&group.name, t))
                .child(spacer())
                .child(label(
                    group.now.as_deref().unwrap_or(""),
                    14.,
                    t.text_secondary,
                )),
        );
        if open {
            for member in &group.all {
                let selected = group.now.as_ref() == Some(member);
                let mut entry = row()
                    .grow(1.)
                    .h(36.)
                    .center_y()
                    .gap(6.)
                    .child(label(if selected { "✓" } else { "" }, 16., blue()).w(18.))
                    .child(label(member, 14., if selected { blue() } else { t.text }));
                if group.kind.eq_ignore_ascii_case("selector") && !selected {
                    let command = Command::Select(group.name.clone(), member.clone());
                    entry = entry
                        .key(format!("select-{}-{member}", group.name))
                        .role("button")
                        .label(member.clone())
                        .on_press(move |s: &mut State| dispatch(s, "切换节点", &command));
                }
                block = block.child(row().center_y().w_full().child(entry));
            }
        }
        list = list.child(block);
    }
    list = list.child(divider(t)).child(heading("节点延迟", t));
    for p in s.proxies.iter().filter(|p| {
        p.all.is_empty() && !matches!(p.name.as_str(), "REJECT" | "REJECT-DROP" | "PASS")
    }) {
        let cmd = Command::Delay(p.name.clone());
        let value = s
            .delays
            .get(&p.name)
            .cloned()
            .or_else(|| p.last_delay().filter(|n| *n > 0).map(|n| format!("{n} ms")))
            .unwrap_or_default();
        list = list.child(
            row()
                .center_y()
                .w_full()
                .gap(10.)
                .child(label(&p.name, 14., t.text))
                .child(spacer())
                .child(label(value, 14., t.text_secondary))
                .child(
                    action("测速", t, move |s| dispatch(s, "测速", &cmd))
                        .key(format!("delay-{}", p.name)),
                ),
        );
    }
    list
}
