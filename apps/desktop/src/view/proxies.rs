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
    if groups.is_empty() {
        return list.child(label("暂无策略组", 14., t.text_secondary));
    }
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
                .child(heading(&group.name, t).w(0.).grow(1.).elide_middle())
                .child(
                    label(group.now.as_deref().unwrap_or(""), 14., t.text_secondary)
                        .w(0.)
                        .grow(1.)
                        .elide_middle(),
                ),
        );
        if open {
            for member in &group.all {
                let selected = group.now.as_ref() == Some(member);
                let mut entry = row()
                    .w_full()
                    .min_w(0.)
                    .h(36.)
                    .center_y()
                    .gap(6.)
                    .child(label(if selected { "✓" } else { "" }, 16., blue()).w(18.))
                    .child(
                        label(member, 14., if selected { blue() } else { t.text })
                            .w(0.)
                            .grow(1.)
                            .elide_middle(),
                    );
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
    list
}
