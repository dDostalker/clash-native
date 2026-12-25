use super::*;
use crate::{latency::Measurements, preferences::Probe};
use core_model::ProxyEntry;
use std::collections::HashSet;

#[derive(Default, Clone, Copy, PartialEq)]
enum Filter {
    #[default]
    All,
    Untried,
    Success,
    Failed,
}
#[derive(Default, Clone, Copy, PartialEq)]
enum Order {
    #[default]
    Name,
    Fast,
    Slow,
}

#[derive(Default)]
pub(crate) struct SpeedControls {
    pub custom: Option<String>,
    address: rune::TextEdit,
    search: rune::TextEdit,
    selected: HashSet<String>,
    filter: Filter,
    order: Order,
    editing_url: bool,
    choosing: Option<String>,
}

impl SpeedControls {
    pub fn reset_filter(&mut self) {
        self.filter = Filter::All;
    }
    pub fn reset_nodes(&mut self) {
        self.reset_filter();
        self.search = Default::default();
        self.selected.clear();
        self.choosing = None;
    }
}

fn eligible(p: &ProxyEntry) -> bool {
    p.all.is_empty() && !p.hidden && !matches!(p.name.as_str(), "REJECT" | "REJECT-DROP" | "PASS")
}

fn matching(s: &State) -> impl Iterator<Item = &ProxyEntry> {
    let q = s.speed.search.text.trim().to_lowercase();
    s.proxies.iter().filter(move |p| {
        eligible(p)
            && (q.is_empty()
                || p.name.to_lowercase().contains(&q)
                || p.kind.to_lowercase().contains(&q))
    })
}

fn status(s: &State, p: &ProxyEntry) -> Filter {
    match s.latency.results.get(&p.name) {
        Some(Some(_)) => Filter::Success,
        Some(_) => Filter::Failed,
        None => Filter::Untried,
    }
}

fn visible(s: &State) -> Vec<&ProxyEntry> {
    let mut nodes: Vec<_> = matching(s)
        .filter(|p| s.speed.filter == Filter::All || status(s, p) == s.speed.filter)
        .collect();
    if s.speed.order != Order::Name {
        nodes.sort_by_key(
            |p| match s.latency.results.get(&p.name).copied().flatten() {
                Some(ms) => (
                    false,
                    if s.speed.order == Order::Fast {
                        ms
                    } else {
                        u64::MAX - ms
                    },
                ),
                None => (true, 0),
            },
        );
    }
    nodes
}

fn batch(s: &State) -> Vec<String> {
    let nodes = visible(s);
    let any = nodes.iter().any(|p| s.speed.selected.contains(&p.name));
    nodes
        .into_iter()
        .filter(|p| !any || s.speed.selected.contains(&p.name))
        .map(|p| p.name.clone())
        .collect()
}

fn custom_url(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let uri = raw.parse::<hyper::Uri>().ok()?;
    if raw.len() > 2048
        || uri.scheme_str() != Some("https")
        || uri.host()?.is_empty()
        || uri.authority()?.as_str().contains('@')
        || raw.contains('#')
    {
        return None;
    }
    Some(raw.into())
}

fn apply_url(s: &mut State) {
    if s.pending.is_some() {
        return;
    }
    let Some(url) = custom_url(&s.speed.address.text) else {
        s.error = Some("请输入完整的 HTTPS 地址，不含用户凭据或 # 片段".into());
        return;
    };
    if s.speed.custom.as_ref() != Some(&url) {
        s.latency.reset();
        s.speed.reset_filter();
    }
    s.speed.custom = Some(url);
    s.speed.editing_url = false;
    s.error = None;
}

fn cycle_site(s: &mut State, forward: bool) {
    if s.pending.is_some() || !s.latency.pending.is_empty() {
        return;
    }
    if s.speed.custom.take().is_some() {
        s.latency.reset();
        s.speed.reset_filter();
        s.error = None;
        return;
    }
    let sites = Probe::ALL;
    let index = sites
        .iter()
        .position(|site| *site == s.prefs.probe)
        .unwrap_or_default();
    let step = if forward { 1 } else { sites.len() - 1 };
    settings::change(s, |p| p.probe = sites[(index + step) % sites.len()]);
}

fn controls(s: &State, t: Theme) -> El {
    let panel = group(t).py(10.);
    let mut line = row().w_full().center_y().gap(6.).h(36.);
    let busy = !s.latency.pending.is_empty();
    if s.speed.editing_url && !busy {
        let input = rune::text_input(&s.speed.address, ui_font(14., 400.))
            .key("custom-probe")
            .label("自定义测速地址")
            .placeholder("HTTPS 地址", t.text_secondary)
            .w(0.)
            .grow(1.)
            .min_w(0.)
            .color(t.text)
            .on_edit(|s: &mut State| &mut s.speed.address);
        return panel.child(
            line.child(input)
                .child(action("使用", t, apply_url).px(6.))
                .child(
                    action("取消", t, |s| {
                        s.speed.editing_url = false;
                        s.error = None;
                    })
                    .px(6.),
                ),
        );
    }
    let target = if let Some(url) = &s.speed.custom {
        url.parse::<hyper::Uri>()
            .ok()
            .and_then(|u| u.host().map(str::to_owned))
            .unwrap_or_else(|| "自定义".into())
    } else {
        format!("{:?}", s.prefs.probe)
    };
    line = line
        .child(icon(&GAUGE, 20.).color(blue()))
        .child(heading(&target, t).w(0.).min_w(0.).grow(1.).elide_middle());
    if !busy {
        for (symbol, name, forward) in [("‹", "上一站点", false), ("›", "下一站点", true)]
        {
            line = line.child(
                action(symbol, t, move |s| cycle_site(s, forward))
                    .label(name)
                    .help(name)
                    .w(32.)
                    .px(0.),
            );
        }
        line = line.child(action("自定义", t, |s| s.speed.editing_url = true).px(6.));
    }
    panel.child(line)
}

fn summary(s: &State, t: Theme, dark: bool, compact: bool) -> El {
    let mut counts = [0usize; 4];
    for p in matching(s) {
        counts[Filter::All as usize] += 1;
        counts[status(s, p) as usize] += 1;
    }
    let mut bar = row().w_full().gap(if compact { 4. } else { 8. });
    for (name, filter, hue) in [
        ("全部", Filter::All, 255.),
        ("未测", Filter::Untried, 300.),
        ("可用", Filter::Success, 155.),
        ("失败", Filter::Failed, 25.),
    ] {
        let value = counts[filter as usize].to_string();
        let color = oklch(if dark { 0.8 } else { 0.47 }, 0.13, hue);
        let active = s.speed.filter == filter;
        bar = bar.child(
            col()
                .w(0.)
                .grow(1.)
                .py(9.)
                .gap(3.)
                .center()
                .radius(8.)
                .key(name)
                .role("button")
                .label(format!("{name} {value}"))
                .on_press(move |s: &mut State| s.speed.filter = filter)
                .border(if active { 1.5 } else { 0. }, color)
                .fill(oklch(if dark { 0.33 } else { 0.957 }, 0.024, hue))
                .child(
                    text(value)
                        .font(ui_font(if compact { 17. } else { 21. }, 600.))
                        .color(color),
                )
                .child(label(name, 14., t.text_secondary)),
        );
    }
    bar
}

fn toolbar(s: &State, t: Theme, nodes: &[&ProxyEntry], compact: bool) -> El {
    let run = &s.latency;
    if !run.pending.is_empty() {
        let done = run.total - run.pending.len();
        let mut bar = row().w_full().h(5.).radius(3.).fill(t.bg);
        if done > 0 {
            bar = bar.child(
                row()
                    .w(0.)
                    .grow(done as f32)
                    .h_full()
                    .radius(3.)
                    .fill(blue()),
            );
        }
        return col()
            .w_full()
            .gap(8.)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .child(heading(&format!("测速中  {done} / {}", run.total), t))
                    .child(spacer())
                    .child(action("取消", t, |s| s.latency.stop())),
            )
            .child(bar.child(row().w(0.).grow(run.pending.len() as f32)));
    }
    let selected = nodes
        .iter()
        .filter(|p| s.speed.selected.contains(&p.name))
        .count();
    let all = selected > 0 && selected == nodes.len();
    let mut line = row().w_full().center_y().gap(6.);
    if !nodes.is_empty() {
        line = line.child(
            action(if all { "取消全选" } else { "全选" }, t, move |s| {
                let names: Vec<_> = visible(s).iter().map(|p| p.name.clone()).collect();
                for n in names {
                    if all {
                        s.speed.selected.remove(&n);
                    } else {
                        s.speed.selected.insert(n);
                    }
                }
            })
            .px(6.),
        );
    }
    if !run.results.is_empty() {
        line = line.child(
            action(if compact { "清空" } else { "清空结果" }, t, |s| {
                s.latency.reset();
                s.speed.reset_filter();
            })
            .px(6.),
        );
    }
    line = line.child(spacer());
    if !nodes.is_empty() {
        let verb = if selected > 0 {
            "测所选"
        } else if s.speed.filter == Filter::Failed {
            "重测失败"
        } else if s.speed.filter == Filter::All && s.speed.search.text.trim().is_empty() {
            "全部测速"
        } else {
            "测筛选项"
        };
        let name = format!(
            "{verb} · {}",
            if selected > 0 { selected } else { nodes.len() }
        );
        line = line.child(
            row()
                .key("run-probe")
                .role("button")
                .label(name.clone())
                .h(33.)
                .px(10.)
                .radius(6.)
                .center()
                .fill(oklch(0.53, 0.19, 256.))
                .child(label(name, 14., oklch(1., 0., 0.)))
                .on_press(|s: &mut State| {
                    let names = batch(s);
                    s.speed.reset_filter();
                    Measurements::start(s, names);
                }),
        );
    }
    line
}

pub(super) fn render(s: &State, t: Theme, dark: bool, compact: bool) -> El {
    let mut page = section().child(controls(s, t));
    if !s.status.is_running() {
        return page.child(
            group(t)
                .py(18.)
                .child(label("内核未启动", 14., t.text_secondary)),
        );
    }
    if s.proxy_error {
        return page.child(button("重新读取节点", Command::Refresh, t));
    }
    page = page.child(summary(s, t, dark, compact));
    let nodes = visible(s);
    let busy = !s.latency.pending.is_empty();
    let mut panel = group(t).py(12.).gap(10.);
    let mut search = row()
        .w(0.)
        .grow(1.)
        .h(34.)
        .center_y()
        .px(8.)
        .radius(6.)
        .fill(t.bg)
        .child(
            rune::text_input(&s.speed.search, ui_font(14., 400.))
                .key("node-search")
                .label("搜索节点")
                .placeholder("名称或协议", t.text_secondary)
                .color(t.text)
                .w(0.)
                .grow(1.)
                .min_w(0.)
                .on_edit(|s: &mut State| &mut s.speed.search),
        );
    if !s.speed.search.text.is_empty() {
        search = search.child(
            action("×", t, |s| s.speed.search = Default::default())
                .label("清空搜索")
                .px(6.)
                .h(26.),
        );
    }
    let mut tools = row().center_y().w_full().gap(6.).child(search).child(
        action(
            match s.speed.order {
                Order::Name => "名称 ↑",
                Order::Fast => "延迟 ↑",
                Order::Slow => "延迟 ↓",
            },
            t,
            |s| {
                s.speed.order = match s.speed.order {
                    Order::Name => Order::Fast,
                    Order::Fast => Order::Slow,
                    Order::Slow => Order::Name,
                };
            },
        )
        .px(8.),
    );
    if !busy {
        tools = tools.child(button("刷新", Command::Refresh, t).px(7.));
    }
    panel = panel.child(tools).child(toolbar(s, t, &nodes, compact));
    if nodes.is_empty() {
        return page.child(panel.child(label("没有匹配的节点", 14., t.text_secondary)));
    }
    let mut rows = col().w_full();
    for p in nodes {
        let pending = s.latency.pending.contains(&p.name);
        let reading = s.latency.results.get(&p.name);
        let (value, ink) = if pending {
            ("…".into(), blue())
        } else {
            let light = if dark { 0.8 } else { 0.48 };
            match reading.copied() {
                Some(Some(ms)) => (
                    format!("{ms} ms"),
                    oklch(
                        light,
                        0.13,
                        if ms < 150 {
                            155.
                        } else if ms < 350 {
                            70.
                        } else {
                            25.
                        },
                    ),
                ),
                Some(None) => ("失败".into(), oklch(light, 0.17, 25.)),
                None => (String::new(), t.text_secondary),
            }
        };
        let name = p.name.clone();
        let checked = s.speed.selected.contains(&name);
        let mut node = row()
            .w(0.)
            .min_w(0.)
            .grow(1.)
            .h_full()
            .center_y()
            .gap(8.)
            .child(
                row()
                    .w(17.)
                    .h(17.)
                    .center()
                    .radius(5.)
                    .border(1., if checked { blue() } else { t.text_secondary })
                    .child(label(if checked { "✓" } else { "" }, 14., blue())),
            )
            .child(
                col()
                    .w(0.)
                    .grow(1.)
                    .min_w(0.)
                    .clip_rounded(0.)
                    .help(name.clone())
                    .gap(2.)
                    .child(label(&name, 14., t.text).w_full().truncate_fade())
                    .child(
                        label(&p.kind, 14., t.text_secondary)
                            .w_full()
                            .truncate_fade(),
                    ),
            );
        node = node
            .key(format!("mark-{name}"))
            .role("button")
            .label(format!("选择 {name}"))
            .on_press(move |s: &mut State| {
                if !s.speed.selected.remove(&name) {
                    s.speed.selected.insert(name.clone());
                }
            });
        let result = col().center().child(label(value, 14., ink));
        let mut line = row().w_full().h(56.).center_y().gap(8.).child(node);
        if !compact
            && !pending
            && let Some(ms) = reading.copied().flatten()
        {
            let width = (ms as f32 / 500.).clamp(0.03, 1.) * 60.;
            line = line.child(row().w(6.));
            line = line.child(
                row()
                    .w(60.)
                    .h(6.)
                    .radius(3.)
                    .fill(t.bg)
                    .child(row().w(width).h_full().radius(3.).fill(ink)),
            );
        }
        if pending || reading.is_some() {
            line = line.child(result.w(72.));
        }
        if !busy {
            let name = p.name.clone();
            line = line.child(
                action("测速", t, move |s| {
                    Measurements::start(s, vec![name.clone()])
                })
                .px(7.)
                .key(format!("delay-{}", p.name)),
            );
        }
        let mut choices = None;
        if !busy && matches!(reading, Some(Some(_))) {
            let groups: Vec<_> = s.proxies.iter().filter(|g| {
                g.kind.eq_ignore_ascii_case("selector") && g.all.contains(&p.name)
            }).collect();
            let select = |g: &ProxyEntry| {
                if g.now.as_ref() == Some(&p.name) {
                    return label("使用中", 14., blue());
                }
                let command = Command::Select(g.name.clone(), p.name.clone());
                action("使用", t, move |s| {
                    s.speed.choosing = None;
                    dispatch(s, "切换节点", &command);
                }).key(format!("use-{}-{}", g.name, p.name)).help(g.name.clone()).px(7.)
            };
            match groups.as_slice() {
                [] => {}
                [g] => line = line.child(select(g)),
                _ => {
                    let open = s.speed.choosing.as_ref() == Some(&p.name);
                    let name = p.name.clone();
                    line = line.child(action(if open { "收起" } else { "使用" }, t, move |s| {
                        s.speed.choosing = (!open).then(|| name.clone());
                    }).key(format!("pick-{}", p.name)).px(7.));
                    if open {
                        let mut list = col().w_full().gap(6.);
                        for g in groups {
                            list = list.child(row().w_full().center_y().gap(8.)
                                .child(bounded_name(&g.name, label(&g.name, 14., t.text)))
                                .child(select(g)));
                        }
                        choices = Some(list);
                    }
                }
            }
        }
        rows = rows.child(divider(t)).child(line);
        if let Some(list) = choices {
            rows = rows.child(list);
        }
    }
    page.child(panel.child(rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_arrows_wrap_and_return_from_custom_url() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut s = State {
            commands: Some(tx),
            ..Default::default()
        };
        s.speed.custom = Some("https://example.org".into());
        cycle_site(&mut s, true);
        assert!(s.speed.custom.is_none());
        cycle_site(&mut s, false);
        let Command::Preferences(p) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(p.probe, Probe::Bilibili);
        s.prefs = p;
        s.pending = None;
        cycle_site(&mut s, true);
        let Command::Preferences(p) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(p.probe, Probe::Google);
    }

    #[test]
    fn targets_and_custom_address() {
        for site in Probe::ALL {
            assert_eq!(custom_url(site.url()).as_deref(), Some(site.url()));
        }
        for raw in [
            "http://example.org",
            "https://a:b@example.org/",
            "https://example.org/#frag",
            "https://",
            "bad",
        ] {
            assert!(custom_url(raw).is_none());
        }
        let mut s = State::default();
        s.latency.results.insert("A".into(), Some(70));
        s.speed.address = rune::TextEdit::new(" https://example.org/a ");
        apply_url(&mut s);
        assert_eq!(s.speed.custom.as_deref(), Some("https://example.org/a"));
        assert!(s.latency.results.is_empty());
        assert!(
            !serde_json::to_string(&s.prefs)
                .unwrap()
                .contains("example.org")
        );
    }

    #[test]
    fn filtered_batch_and_order() {
        let mut s = State::default();
        for (name, kind) in [
            ("A", "Trojan"),
            ("B", "Trojan"),
            ("C", "VMess"),
            ("REJECT", "Reject"),
        ] {
            s.proxies.push(
                serde_json::from_value(serde_json::json!({"name":name,"type":kind})).unwrap(),
            );
        }
        for (name, delay) in [("A", Some(200)), ("B", Some(45)), ("C", None)] {
            s.latency.results.insert(name.into(), delay);
        }
        s.speed.order = Order::Fast;
        assert_eq!(batch(&s), ["B", "A", "C"]);
        s.speed.order = Order::Slow;
        assert_eq!(batch(&s), ["A", "B", "C"]);
        s.speed.search = rune::TextEdit::new("trOJ");
        assert_eq!(batch(&s), ["A", "B"]);
        s.speed.selected.insert("A".into());
        assert_eq!(batch(&s), ["A"]);
        s.speed.search = Default::default();
        s.speed.filter = Filter::Failed;
        assert_eq!(batch(&s), ["C"]);
    }
}
