use super::*;
use core_model::Mode;

glyph!(DOWN, "M12 3v17m-7-7 7 7 7-7");
glyph!(UP, "M12 21V4m-7 7 7-7 7 7");

fn segment(name: &'static str, active: bool, t: Theme, f: impl Fn(&mut State) + 'static) -> El {
    let mut item = row()
        .key(name)
        .label(name)
        .role("button")
        .center()
        .h(24.)
        .px(9.)
        .radius(5.)
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            tx.instant();
            f(s);
        });
    if active {
        item = item.fill(t.card).border(1., t.card_border);
    }
    item.child(label(
        name,
        12.,
        if active { t.text } else { t.text_secondary },
    ))
}

fn plot(s: &State, t: Theme, dark: bool, compact: bool) -> El {
    let period = s.prefs.period;
    let colors = [
        oklch(if dark { 0.76 } else { 0.59 }, 0.183, 254.),
        oklch(if dark { 0.78 } else { 0.62 }, 0.14, 163.),
    ];
    let mut range = row().gap(2.).px(2.).py(2.).radius(7.).fill(t.bg);
    for (name, seconds) in [("15s", 15), ("30s", 30), ("60s", 60)] {
        range = range.child(segment(name, period == seconds, t, move |s| {
            settings::change(s, |p| p.period = seconds)
        }));
    }
    let samples: Vec<_> = s
        .history
        .back()
        .map(|(end, _)| {
            s.history
                .iter()
                .filter_map(|(at, v)| {
                    let age = end.duration_since(*at).as_secs_f32();
                    (age <= period as f32).then_some((age / period as f32, v.down, v.up))
                })
                .collect()
        })
        .unwrap_or_default();
    let peak = samples
        .iter()
        .map(|&(_, d, u)| d.max(u))
        .max()
        .unwrap_or_default();
    let data = s.snapshot.as_ref().map(|v| v.traffic);
    let mut rates = row().w_full().gap(10.);
    for (name, glyph, color, rate) in [
        ("下载", &DOWN, colors[0], data.map(|v| v.down)),
        ("上传", &UP, colors[1], data.map(|v| v.up)),
    ] {
        let value = bytes(rate.unwrap_or_default());
        let (number, unit) = value.split_once(' ').unwrap_or(("0", "B"));
        rates = rates.child(
            col()
                .w(0.)
                .grow(1.)
                .gap(4.)
                .child(
                    row()
                        .center_y()
                        .gap(5.)
                        .child(icon(glyph, 16.).color(color))
                        .child(label(name, 13., color)),
                )
                .child(
                    row()
                        .center_y()
                        .gap(6.)
                        .child(
                            text(number.to_string())
                                .font(ui_font(if compact { 21. } else { 26. }, 590.))
                                .color(t.text),
                        )
                        .child(label(format!("{unit}/s"), 13., t.text_secondary)),
                ),
        );
    }
    let mut title = row()
        .w_full()
        .center_y()
        .gap(8.)
        .child(heading("实时流量", t))
        .child(spacer());
    if !compact && peak > 0 {
        title = title.child(label(
            format!("峰值 {}/s", bytes(peak)),
            12.,
            t.text_secondary,
        ));
    }
    group(t)
        .py(11.)
        .gap(7.)
        .child(title.child(range))
        .child(rates)
        .child(
            rune::canvas_with(move |size, _| traffic::graph(size, &samples, colors, t.separator))
                .w_full()
                .h(if cfg!(target_os = "linux") {
                    106.
                } else {
                    130.
                }),
        )
}

fn tile(t: Theme) -> El {
    col()
        .px(14.)
        .py(14.)
        .gap(7.)
        .radius(10.)
        .fill(t.card)
        .border(1., t.card_border)
}
pub(super) fn overview(s: &State, t: Theme, dark: bool, compact: bool) -> El {
    let data = s.snapshot.as_ref().map(|v| &v.connections);
    let mut modes = row()
        .w_full()
        .center()
        .gap(2.)
        .px(2.)
        .py(2.)
        .radius(7.)
        .fill(t.bg);
    for (name, mode) in [
        ("规则", Mode::Rule),
        ("全局", Mode::Global),
        ("直连", Mode::Direct),
    ] {
        let item = if s.status.is_running() {
            segment(name, s.mode == Some(mode), t, move |s| {
                dispatch(s, "切换模式", &Command::Mode(mode))
            })
        } else {
            segment(name, s.prefs.mode == mode, t, move |s| {
                settings::change(s, |p| p.mode = mode)
            })
        };
        modes = modes.child(item.w(0.).grow(1.));
    }
    let controls = tile(t)
        .child(
            row()
                .center_y()
                .gap(7.)
                .child(icon(&GLOBE, 16.).color(blue()))
                .child(heading(
                    if s.status.is_running() {
                        "代理模式"
                    } else {
                        "启动模式"
                    },
                    t,
                )),
        )
        .child(modes)
        .child(divider(t))
        .child(link(
            "配置",
            "管理订阅",
            s.profile.as_deref().unwrap_or("内置直连"),
            Profiles,
            t,
        ))
        .child(divider(t))
        .child(link("节点测速", "查看测速", "", Speed, t));
    let info = tile(t)
        .child(
            row()
                .center_y()
                .gap(7.)
                .child(icon(&WAVE, 16.).color(blue()))
                .child(heading("运行状态", t)),
        )
        .child(link(
            "活动连接",
            "查看连接",
            &data
                .map(|v| v.connections.len().to_string())
                .unwrap_or_else(|| "0".into()),
            Connections,
            t,
        ))
        .child(divider(t))
        .child(
            setting(
                "内存占用",
                &data
                    .filter(|v| v.memory > 0)
                    .map(|v| bytes(v.memory))
                    .unwrap_or_else(|| "—".into()),
                t,
            )
            .h(28.),
        )
        .child(divider(t))
        .child(link(
            "代理与策略组",
            "查看代理",
            &if s.status.is_running() && !s.proxy_error {
                s.proxies.len().to_string()
            } else {
                "—".into()
            },
            Proxies,
            t,
        ));
    let bottom = if compact {
        col().child(controls.w_full()).child(info.w_full())
    } else {
        row()
            .child(controls.w(0.).grow(1.))
            .child(info.w(0.).grow(1.))
    };
    let mut dashboard = col().w_full().gap(12.);
    if cfg!(target_os = "linux") {
        let running = s.status.is_running();
        let mut controls = row().w_full().center_y().gap(12.);
        for (name, on, cmd) in [
            (
                "系统代理",
                s.system_proxy,
                Command::DesktopProxy(!s.system_proxy),
            ),
            ("TUN 模式", s.tun, Command::Tun(!s.tun)),
        ] {
            controls = controls.child(
                row()
                    .grow(1.)
                    .w(0.)
                    .center_y()
                    .gap(6.)
                    .child(label(
                        name,
                        13.,
                        if running || on {
                            t.text
                        } else {
                            t.text_secondary
                        },
                    ))
                    .child(spacer())
                    .child(switch(name, on, running || on, cmd, t)),
            );
        }
        dashboard = dashboard.child(group(t).py(10.).child(controls));
    }
    dashboard
        .child(plot(s, t, dark, compact))
        .child(bottom.w_full().gap(12.))
}
