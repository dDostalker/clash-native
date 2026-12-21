mod logs;
mod traffic;
use super::{Command, State};
use rune::{
    Color, Cx, El, Icon, ScrollSpec, TextStyle, col, icon, oklch, row, text,
    tok::{self, Theme},
};

#[derive(Default, Clone, Copy, PartialEq)]
pub enum Page {
    #[default]
    Overview,
    Proxies,
    Speed,
    Profiles,
    Connections,
    Logs,
    Settings,
}
use Page::*;

macro_rules! glyph {
    ($name:ident,$d:literal) => {
        static $name: Icon = Icon {name:stringify!($name),view:24.0,body:concat!("<path fill='none' stroke='currentColor' stroke-width='1.8' stroke-linecap='round' stroke-linejoin='round' d='",$d,"'/>")};
    }
}
glyph!(
    GRID,
    "M3 3h7v7H3z M14 3h7v7h-7z M3 14h7v7H3z M14 14h7v7h-7z"
);
glyph!(ROUTE, "M3 6h18l-4-4 M21 18H3l4 4 M3 12h18");
glyph!(FILE, "M5 3h9l5 5v13H5z M14 3v6h5 M9 13h6 M9 17h4");
glyph!(WAVE, "M2 12h5l3-9 4 18 3-9h5");
glyph!(LOG, "M3 5h18v14H3z M7 9l3 3-3 3 M13 15h4");
glyph!(
    SLIDERS,
    "M3 7h5m4 0h9 M3 17h9m4 0h5 M8 4h4v6H8z M12 14h4v6h-4z"
);
mod dashboard;
mod importer;
mod proxies;
mod settings;
pub(crate) use settings::SettingsState;
mod speed;
pub(crate) use speed::SpeedControls;
glyph!(
    GAUGE,
    "M4 19a10 10 0 1 1 16 0H4z M12 14l5-6 M6 12h1 M12 6v1 M17 12h1"
);
const PAGES: [(Page, &str, &Icon); 7] = [
    (Overview, "仪表盘", &GRID),
    (Proxies, "代理", &ROUTE),
    (Speed, "节点测速", &GAUGE),
    (Profiles, "订阅", &FILE),
    (Connections, "连接", &WAVE),
    (Logs, "日志", &LOG),
    (Settings, "设置", &SLIDERS),
];

fn ui_font(size: f32, weight: f32) -> TextStyle {
    let face = if cfg!(target_os = "macos") {
        "PingFang SC"
    } else if cfg!(windows) {
        "Microsoft YaHei UI"
    } else {
        "Noto Sans CJK SC"
    };
    TextStyle::new(size, weight).family(tok::Family::intern(face))
}
fn label(value: impl Into<String>, size: f32, color: Color) -> El {
    text(value.into())
        .font(ui_font(size.max(14.), 400.0))
        .color(color)
}
fn spacer() -> El {
    row().grow(1.0)
}
fn section() -> El {
    col().w_full().gap(14.)
}
fn divider(t: Theme) -> El {
    row().w_full().h(1.).fill(t.separator)
}
fn line(key: impl Into<String>, value: impl Into<String>, t: Theme) -> El {
    row()
        .w_full()
        .center_y()
        .gap(10.0)
        .child(label(key, 13.0, t.text_secondary))
        .child(spacer())
        .child(label(value, 13.0, t.text))
}
fn action(name: &'static str, t: Theme, f: impl Fn(&mut State) + 'static) -> El {
    row()
        .key(name)
        .role("button")
        .label(name)
        .center()
        .h(31.0)
        .px(12.0)
        .radius(6.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            tx.instant();
            f(s);
        })
        .child(label(name, 13.0, t.text))
}
fn button(name: &'static str, cmd: Command, t: Theme) -> El {
    action(name, t, move |s| dispatch(s, name, &cmd))
}
pub(crate) fn dispatch(s: &mut State, name: &'static str, cmd: &Command) {
    if s.pending.is_some() {
        return;
    }
    if matches!(cmd, Command::Preview(_) | Command::Import(..)) {
        let source = super::import::normalize(&s.input.text);
        if s.online && !source.starts_with("https://") {
            s.error = Some("请粘贴以 https:// 开头的订阅链接".into());
            return;
        }
        if !s.online && source.contains("://") {
            s.error = Some("本地文件仅支持路径，请切换到在线订阅后粘贴链接".into());
            return;
        }
        s.reveal_url = false;
    }
    if matches!(cmd, Command::Tool(_)) {
        s.settings.message = None;
    }
    let command = match cmd {
        Command::Preview(_) => Command::Preview(super::import::normalize(&s.input.text)),
        Command::Import(..) => {
            let source = super::import::normalize(&s.input.text);
            let checked = s
                .preview
                .as_ref()
                .filter(|p| p.source == source)
                .map(|p| p.config.clone());
            Command::Import(source, checked)
        }
        other => other.clone(),
    };
    if s.commands
        .as_ref()
        .is_some_and(|tx| tx.send(command).is_ok())
    {
        s.pending = Some(name);
        s.error = None;
    } else {
        s.error = Some("内核管理线程不可用".into());
    }
}
pub(crate) fn bytes(n: u64) -> String {
    let mut value = n as f64;
    for suffix in ["B", "KiB", "MiB", "GiB", "TiB"] {
        if value < 1024. || suffix == "TiB" {
            return if suffix == "B" {
                format!("{n} B")
            } else {
                format!("{value:.1} {suffix}")
            };
        }
        value /= 1024.;
    }
    unreachable!()
}
glyph!(NEXT, "M9 5l7 7-7 7");
glyph!(
    GLOBE,
    "M2 12a10 10 0 1 0 20 0a10 10 0 1 0-20 0 M2 12h20 M12 2c-6 5-6 15 0 20 6-5 6-15 0-20"
);
fn blue() -> Color {
    oklch(0.606, 0.21, 256.)
}
fn group(t: Theme) -> El {
    col()
        .w_full()
        .px(14.)
        .radius(10.)
        .fill(t.card)
        .border(1., t.card_border)
}
fn setting(name: &str, value: &str, t: Theme) -> El {
    row()
        .w_full()
        .h(39.)
        .center_y()
        .child(label(name, 13., t.text))
        .child(spacer())
        .child(
            label(value, 13., t.text_secondary)
                .max_w(124.)
                .elide_middle(),
        )
}
fn link(name: &'static str, key: &'static str, value: &str, page: Page, t: Theme) -> El {
    setting(name, value, t)
        .h(28.)
        .key(key)
        .role("button")
        .label(key)
        .gap(7.)
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            tx.instant();
            s.reveal_url = false;
            s.page = page;
        })
        .child(icon(&NEXT, 13.).color(t.text_secondary))
}
fn toggle(s: &State, t: Theme) -> El {
    let on = s.status.is_running();
    let name = if on { "停止" } else { "启动内核" };
    switch(
        name,
        on,
        true,
        if on { Command::Stop } else { Command::Start },
        t,
    )
}
fn switch(name: &'static str, on: bool, enabled: bool, command: Command, t: Theme) -> El {
    let mut track = row()
        .key(name)
        .label(name)
        .role("button")
        .w(34.)
        .h(20.)
        .px(2.)
        .center_y()
        .radius(10.)
        .fill(if on {
            blue()
        } else if enabled {
            oklch(0.76, 0.004, 260.)
        } else {
            t.control_track
        });
    if enabled {
        track = track.on_press(move |s: &mut State| dispatch(s, name, &command));
    }
    if on {
        track = track.child(spacer());
    }
    track.child(
        row()
            .w(16.)
            .h(16.)
            .radius(6.)
            .fill(oklch(1., 0., 0.))
            .border(0.5, t.separator),
    )
}
fn heading(name: &str, t: Theme) -> El {
    text(name.to_owned()).font(ui_font(15., 600.)).color(t.text)
}
fn profiles(s: &State, t: Theme, dark: bool, compact: bool) -> El {
    let c = importer::render(s, t, dark, compact);
    let mut current = group(t).py(16.).gap(14.).child(
        row()
            .w_full()
            .center_y()
            .gap(9.)
            .child(icon(&FILE, 20.).color(blue()))
            .child(
                heading(s.profile.as_deref().unwrap_or("内置直连"), t)
                    .w(0.)
                    .grow(1.)
                    .elide_middle(),
            )
            .child(label(
                if s.saved {
                    "已保存"
                } else if s.imported {
                    "临时"
                } else {
                    ""
                },
                14.,
                t.text_secondary,
            )),
    );
    if s.imported {
        let mut actions = row().gap(8.).child(button("更新", Command::Update, t));
        if s.has_backup {
            actions = actions.child(button("恢复上一版", Command::RestoreBackup, t));
        }
        current = current.child(actions.child(button("恢复直连", Command::Reset, t)));
        if !s.saved {
            current = current
                .child(button("保存到本机", Command::Save, t))
                .child(label(
                    "链接和节点凭据将以明文保存在本机",
                    14.,
                    t.text_secondary,
                ));
        }
    }
    let mut pane = col()
        .w_full()
        .gap(16.)
        .child(group(t).py(18.).child(c))
        .child(current);
    if !s.names.is_empty() {
        let mut library = group(t).py(14.).gap(10.).child(heading("已保存的配置", t));
        for (i, name) in s.names.iter().enumerate() {
            let mut item = row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(label(name, 14., t.text).w(0.).grow(1.).elide_middle());
            if s.confirm == Some(i) {
                item = item
                    .child(action("取消", t, |s| s.confirm = None))
                    .child(button("确认删除", Command::Forget(i), t));
            } else {
                if s.saved && s.active == Some(i) {
                    item = item.child(label("使用中", 14., blue()));
                } else {
                    item = item
                        .child(button("切换", Command::Choose(i), t).key(format!("choose-{i}")));
                }
                item = item.child(
                    action("删除", t, move |s| s.confirm = Some(i)).key(format!("delete-{i}")),
                );
            }
            library = library.child(divider(t)).child(item);
        }
        pane = pane.child(library);
    }
    pane
}
fn content(s: &State, t: Theme, dark: bool, compact: bool) -> El {
    let mut list = section();
    match s.page {
        Overview => return dashboard::overview(s, t, dark, compact),
        Profiles => return profiles(s, t, dark, compact),
        Settings => {
            let mut options = row().w_full().gap(10.);
            for (name, value) in [
                ("跟随系统", None),
                ("浅色", Some(false)),
                ("深色", Some(true)),
            ] {
                let mut preview = row()
                    .w_full()
                    .h(62.)
                    .radius(7.)
                    .px(4.)
                    .py(4.)
                    .gap(3.)
                    .border(
                        if s.prefs.dark == value { 2. } else { 1. },
                        if s.prefs.dark == value {
                            blue()
                        } else {
                            t.card_border
                        },
                    );
                for is_dark in [false, true] {
                    if value.is_some_and(|v| v != is_dark) {
                        continue;
                    }
                    let surface = tok::theme(is_dark);
                    preview = preview.child(
                        row()
                            .grow(1.)
                            .w(0.)
                            .h_full()
                            .radius(4.)
                            .fill(surface.bg)
                            .child(
                                col()
                                    .w(if value.is_none() { 10. } else { 18. })
                                    .h_full()
                                    .radius(3.)
                                    .fill(surface.control_track)
                                    .px(2.)
                                    .pt(9.)
                                    .child(row().h(5.).w_full().radius(2.).fill(blue())),
                            )
                            .child(
                                col()
                                    .grow(1.)
                                    .px(4.)
                                    .py(8.)
                                    .gap(5.)
                                    .child(row().w_full().h(11.).radius(2.).fill(surface.card))
                                    .child(
                                        row().w_full().h(20.).radius(2.).fill(surface.card_border),
                                    ),
                            ),
                    );
                }
                options = options.child(
                    col()
                        .w(0.)
                        .grow(1.)
                        .center()
                        .gap(7.)
                        .key(name)
                        .role("button")
                        .label(name)
                        .on_press(move |s: &mut State| settings::change(s, |p| p.dark = value))
                        .child(preview)
                        .child(label(name, 12., t.text)),
                );
            }
            return settings::render(s, t, options, compact);
        }
        Logs => return logs::render(s, t, dark, compact),
        Proxies => return proxies::render(s, t),
        Speed => return speed::render(s, t, dark, compact),
        Connections => {
            use core_clash::tools::Tool;
            if let Some(flows) = &s.settings.flows {
                list = list.child(
                    row()
                        .w_full()
                        .center_y()
                        .gap(6.)
                        .child(action("活动连接", t, |s| s.settings.flows = None))
                        .child(spacer())
                        .child(button("刷新排行", Command::Tool(Tool::Flows), t)),
                );
                if flows.is_empty() {
                    return list.child(label("暂无流量记录", 14., t.text_secondary));
                }
                for f in flows {
                    list = list.child(divider(t)).child(
                        row()
                            .center_y()
                            .w_full()
                            .gap(8.)
                            .child(
                                col()
                                    .w(0.)
                                    .grow(1.)
                                    .gap(3.)
                                    .child(
                                        label(
                                            format!("{}:{}", f.dst_host, f.dst_port),
                                            14.,
                                            t.text,
                                        )
                                        .w_full()
                                        .elide_middle(),
                                    )
                                    .child(
                                        label(
                                            format!(
                                                "{} · 活动 {} · 已关闭 {}",
                                                f.protocol, f.active_count, f.closed_count
                                            ),
                                            14.,
                                            t.text_secondary,
                                        )
                                        .w_full()
                                        .wrap(),
                                    ),
                            )
                            .child(heading(&bytes(f.bytes_total), t)),
                    );
                }
                return list;
            }
            let Some(data) = &s.snapshot else {
                return list.child(label("等待内核上报连接…", 14., t.text_secondary));
            };
            list = list.child(
                row()
                    .w_full()
                    .center_y()
                    .child(heading("活动连接", t))
                    .child(spacer())
                    .gap(6.)
                    .child(button("流量排行", Command::Tool(Tool::Flows), t).px(7.))
                    .child(button("全部断开", Command::CloseAllConnections, t).px(7.)),
            );
            list = list.child(label(
                format!("{} 条", data.connections.connections.len()),
                14.,
                t.text_secondary,
            ));
            list = list
                .child(line("累计下载", bytes(data.traffic.download_total), t))
                .child(line("累计上传", bytes(data.traffic.upload_total), t))
                .child(divider(t));
            for c in &data.connections.connections {
                let id = c.id.clone();
                let host = if c.host.is_empty() {
                    &c.destination_ip
                } else {
                    &c.host
                };
                list = list.child(
                    row()
                        .w_full()
                        .center_y()
                        .gap(12.)
                        .child(
                            col()
                                .grow(1.)
                                .gap(3.)
                                .child(label(format!("{host}:{}", c.destination_port), 15., t.text))
                                .child(label(
                                    if c.chain.is_empty() {
                                        format!("{} · {}", c.network, c.rule)
                                    } else {
                                        format!("{} · {}", c.network, c.chain.join(" / "))
                                    },
                                    14.,
                                    t.text_secondary,
                                )),
                        )
                        .child(action("断开", t, move |s| {
                            dispatch(s, "断开连接", &Command::CloseConnection(id.clone()))
                        })),
                );
                list = list.child(divider(t));
            }
        }
    }
    list
}
pub fn render(s: &State, cx: &mut Cx<State>) -> El {
    let dark = s.prefs.dark.unwrap_or_else(|| cx.system_dark());
    let mut t = tok::theme(dark);
    t.bg = oklch(if dark { 0.245 } else { 0.973 }, 0.003, 260.);
    t.card = oklch(if dark { 0.293 } else { 0.998 }, 0.003, 260.);
    t.card_border = oklch(if dark { 0.36 } else { 0.893 }, 0.004, 260.);
    let rail = oklch(if dark { 0.218 } else { 0.934 }, 0.008, 267.);
    let (width, height) = cx.window_size();
    let narrow = width < 548.;
    let sidebar = if narrow {
        64.
    } else {
        (width * 0.27).clamp(158., 238.)
    };
    let available = width - sidebar - 1.;
    let compact = available < 492.;
    let header = if height < 480. { 46. } else { 56. };
    let item_height = (height * 0.073).clamp(34., 48.);
    let group_gap = ((height - 360.) / 16.).clamp(4., 16.);
    let mut nav = col()
        .w(sidebar)
        .h_full()
        .px(10.)
        .pt(if narrow { 10. } else { 0. })
        .pb(12.)
        .gap(5.)
        .scroll(ScrollSpec::default())
        .key("sidebar")
        .fill(rail);
    if !narrow {
        nav = nav.child(
            row()
                .h(header)
                .px(10.)
                .center_y()
                .child(text("Clash Native").font(ui_font(16., 620.)).color(t.text)),
        );
    }
    let mut title = "";
    for (page, name, glyph) in PAGES {
        if matches!(page, Connections | Settings) {
            nav = nav.child(col().w_full().px(8.).py(group_gap).child(divider(t)));
        }
        let selected = page == s.page;
        let color = if selected { oklch(1., 0., 0.) } else { t.text };
        let mut item = row()
            .key(name)
            .role("button")
            .label(name)
            .w_full()
            .h(item_height)
            .center_y()
            .gap(11.)
            .px(10.)
            .radius(8.)
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                tx.instant();
                s.reveal_url = false;
                s.page = page;
            })
            .child(
                row()
                    .w(24.)
                    .h(24.)
                    .center()
                    .radius(6.)
                    .fill(match page {
                        Overview => blue(),
                        Speed => oklch(0.64, 0.16, 22.),
                        Proxies => oklch(0.64, 0.155, 151.),
                        Profiles => oklch(0.62, 0.169, 296.),
                        Connections => oklch(0.705, 0.145, 224.),
                        Logs => oklch(0.738, 0.162, 61.),
                        Settings => oklch(0.59, 0.01, 260.),
                    })
                    .child(icon(glyph, 17.).color(oklch(1., 0., 0.))),
            );
        if selected {
            title = name;
            item = item.fill(blue());
        }
        if !narrow {
            item = item.child(label(name, 14., color));
        }
        nav = nav.child(item);
    }
    // Keep labels and values within scanning distance on wide displays.
    let max_width = match s.page {
        Overview => 880.,
        Profiles | Settings => 680.,
        _ => 1000.,
    };
    let pad = (available * 0.046)
        .clamp(14., 32.)
        .max((available - max_width) * 0.5);
    let status = match s.status {
        core_model::CoreState::Stopped => "已停止",
        core_model::CoreState::Starting => "启动中",
        core_model::CoreState::Running => "运行中",
        core_model::CoreState::Reloading => "正在加载",
        core_model::CoreState::Stopping => "停止中",
    };
    if !narrow && height >= 480. {
        let indicator = if s.status.is_running() {
            oklch(0.68, 0.16, 150.)
        } else {
            t.text_secondary
        };
        let profile = s.profile.as_deref().unwrap_or("内置直连");
        nav = nav
            .child(spacer())
            .child(col().w_full().px(9.).child(divider(t)))
            .child(
                row()
                    .key("sidebar-profile")
                    .role("button")
                    .label("当前配置")
                    .w_full()
                    .h(55.)
                    .px(10.)
                    .gap(10.)
                    .center_y()
                    .on_press(|s: &mut State, tx: &mut rune::Tx| {
                        tx.instant();
                        s.page = Profiles;
                    })
                    .child(row().w(8.).h(8.).radius(4.).fill(indicator))
                    .child(
                        col()
                            .w(0.)
                            .grow(1.)
                            .gap(4.)
                            .child(heading(profile, t).w_full().elide_middle())
                            .child(label(status, 12., t.text_secondary)),
                    )
                    .child(icon(&NEXT, 13.).color(t.text_secondary)),
            );
    }
    let mut toolbar = row()
        .w_full()
        .h(header)
        .px(pad)
        .center_y()
        .gap(8.)
        .child(text(title).font(ui_font(17., 630.)).color(t.text))
        .child(spacer());
    if let Some(task) = s.pending {
        toolbar = toolbar.child(label(format!("正在{task}…"), 12., t.text_secondary));
    } else {
        if s.page == Overview && s.status.is_running() {
            toolbar = toolbar.child(button("重启", Command::Restart, t));
        }
        toolbar = toolbar
            .child(label(status, 12., t.text_secondary))
            .child(toggle(s, t));
    }
    let mut body = col()
        .key(title)
        .grow(1.)
        .min_h(0.)
        .w_full()
        .scroll(ScrollSpec::default())
        .px(pad)
        .pt(4.)
        .pb(22.)
        .gap(14.);
    if let Some(prompt) = s.prompt {
        let (message, yes) = match prompt {
            crate::tray::Prompt::Exit => ("退出应用并停止内核？", "确认退出"),
            crate::tray::Prompt::Lan => (
                "代理端口将监听所有 IPv4 接口。仅在可信网络中开启。",
                "允许局域网",
            ),
        };
        return col()
            .w_full()
            .h_full()
            .fill(t.bg)
            .center()
            .gap(16.)
            .child(label(message, 14., t.text).wrap())
            .child(
                row()
                    .gap(10.)
                    .child(action("取消", t, |s| s.prompt = None))
                    .child(
                        row()
                            .role("button")
                            .label(yes)
                            .key("confirm-prompt")
                            .px(14.)
                            .h(34.)
                            .center()
                            .radius(6.)
                            .fill(blue())
                            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                                s.prompt = None;
                                match prompt {
                                    crate::tray::Prompt::Exit => tx.quit(),
                                    crate::tray::Prompt::Lan => {
                                        dispatch(s, "允许局域网", &Command::Lan(true))
                                    }
                                }
                            })
                            .child(label(yes, 14., oklch(1., 0., 0.))),
                    ),
            );
    }
    if let Some(err) = &s.error {
        body = body.child(label(err, 13., oklch(0.64, 0.19, 25.)).w_full().wrap());
    }
    row()
        .w_full()
        .h_full()
        .fill(t.bg)
        .child(nav)
        .child(row().w(1.).h_full().fill(t.separator))
        .child(
            col()
                .grow(1.)
                .min_w(0.)
                .h_full()
                .child(toolbar)
                .child(body.child(match s.page {
                    Overview | Profiles | Settings | Speed => content(s, t, dark, compact),
                    Logs if s.logs.is_empty() => empty(&LOG, "暂无内核日志", t, height),
                    Proxies | Connections if !s.status.is_running() => empty(
                        if s.page == Proxies { &ROUTE } else { &WAVE },
                        "本地代理已停止",
                        t,
                        height,
                    ),
                    _ => group(t).py(14.).child(content(s, t, dark, compact)),
                })),
        )
}
fn empty(glyph: &'static Icon, title: &str, t: Theme, height: f32) -> El {
    col()
        .w_full()
        .h((height - 115.).max(135.))
        .center()
        .gap(10.)
        .child(icon(glyph, 35.).color(t.text_secondary))
        .child(heading(title, t))
}

#[cfg(test)]
mod import_tests {
    use super::*;

    #[tokio::test]
    async fn only_apply_preview_for_matching_source() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("test.yaml");
        std::fs::write(&file, "rules: ['MATCH,DIRECT']").unwrap();
        let source = file.to_str().unwrap().to_owned();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut state = State {
            commands: Some(tx),
            preview: Some(
                crate::import::Preview::read(source.clone(), dir.path())
                    .await
                    .unwrap(),
            ),
            ..Default::default()
        };
        state.input.text = source;
        let cmd = Command::Import(String::new(), None);
        dispatch(&mut state, "应用预览", &cmd);
        assert!(matches!(rx.try_recv(), Ok(Command::Import(_, Some(_)))));
        state.pending = None;
        state.input.text = "different.yaml".into();
        dispatch(&mut state, "导入并应用", &cmd);
        assert!(matches!(rx.try_recv(), Ok(Command::Import(_, None))));
        assert_eq!(
            crate::saved::display_name("https://example.org/key?token=secret"),
            "example.org"
        );
    }
}
