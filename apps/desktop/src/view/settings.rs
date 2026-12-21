use super::*;
use crate::{
    Preferences,
    kernel::{Enhanced, Resolver},
};
use core_clash::tools::{Output, Tool};
mod tools;

#[derive(Default, Clone, Copy, PartialEq)]
enum Tab {
    #[default]
    General,
    Network,
    Dns,
    Tun,
    Performance,
    Tools,
}

#[derive(Default)]
pub(crate) struct SettingsState {
    tab: Tab,
    ports: [rune::TextEdit; 3],
    domain: rune::TextEdit,
    rules: Option<Vec<core_model::RuleInfo>>,
    providers: Option<Vec<(String, bool)>>,
    query: rune::TextEdit,
    page: usize,
    pub message: Option<String>,
    pub patch: Option<String>,
    pub profile_dns: bool,
    pub flows: Option<Vec<core_clash::tools::Flow>>,
}

impl SettingsState {
    pub fn sync(&mut self, p: Preferences) {
        self.update_ports(Preferences::default(), p)
    }
    pub fn update_ports(&mut self, old: Preferences, new: Preferences) {
        let ports = |p: Preferences| [p.kernel.http, p.kernel.socks, p.kernel.dns_port];
        for ((field, from), to) in self.ports.iter_mut().zip(ports(old)).zip(ports(new)) {
            if from != to {
                *field = rune::TextEdit::new(to.map(|n| n.to_string()).unwrap_or_default());
            }
        }
    }
    pub fn clear_runtime(&mut self) {
        self.rules = None;
        self.flows = None;
        self.providers = None;
        self.message = None;
        self.page = 0;
    }
    pub fn receive(&mut self, output: Output) {
        match output {
            Output::Flows(f) => self.flows = Some(f),
            Output::Rules(r) => {
                self.clear_runtime();
                self.rules = Some(r);
                self.query = Default::default();
            }
            Output::Providers(p) => {
                self.clear_runtime();
                self.providers = Some(p);
            }
            Output::Message(m) => self.message = Some(m),
        }
    }
}

use core_model::{CoreState, LogLevel};

pub(super) fn change(s: &mut State, edit: impl FnOnce(&mut Preferences)) {
    let mut next = s.prefs;
    edit(&mut next);
    if next != s.prefs {
        dispatch(s, "保存设置", &Command::Preferences(next));
    }
}

pub(super) fn choices<V: Copy + Eq + 'static>(
    t: Theme,
    current: V,
    items: &[(&'static str, V)],
    set: fn(&mut Preferences, V),
    enabled: bool,
) -> El {
    let mut bar = row().w_full().gap(3.).px(3.).py(3.).radius(7.).fill(t.bg);
    for &(name, value) in items {
        let mut item = row().w(0.).grow(1.).center().h(30.).radius(5.);
        if enabled {
            item = item
                .key(name)
                .role("button")
                .label(name)
                .on_press(move |s: &mut State| change(s, |p| set(p, value)));
        }
        if current == value {
            item = item
                .fill(t.card)
                .border(1., if enabled { blue() } else { t.card_border });
        }
        bar = bar.child(item.child(label(
            name,
            14.,
            if current == value {
                t.text
            } else {
                t.text_secondary
            },
        )));
    }
    bar
}

fn set_port(s: &mut State) {
    match s.port_input.text.trim().parse::<u16>() {
        Ok(port) if port != 0 => change(s, |p| p.port = port),
        _ => s.error = Some("请输入 1–65535 之间的混合端口".into()),
    }
}

pub(super) fn render(s: &State, t: Theme, themes: El, compact: bool) -> El {
    let p = s.prefs;
    let unlocked = s.status == CoreState::Stopped && !s.system_proxy;
    let card = |name| group(t).py(14.).gap(10.).child(heading(name, t));
    let appearance = card("外观").child(themes);
    let mut tabs = col().w_full().gap(5.);
    let items = [
        ("常规", Tab::General),
        ("网络", Tab::Network),
        ("DNS", Tab::Dns),
        ("TUN", Tab::Tun),
        ("性能", Tab::Performance),
        ("工具", Tab::Tools),
    ];
    for chunk in items.chunks(if compact { 3 } else { 6 }) {
        let mut bar = row().w_full().gap(4.);
        for &(name, tab) in chunk {
            let active = s.settings.tab == tab;
            bar = bar.child(
                row()
                    .w(0.)
                    .grow(1.)
                    .center()
                    .h(33.)
                    .radius(7.)
                    .key(format!("settings-{name}"))
                    .role("button")
                    .label(name)
                    .fill(if active { blue() } else { t.card })
                    .on_press(move |s: &mut State| s.settings.tab = tab)
                    .child(label(
                        name,
                        14.,
                        if active { oklch(1., 0., 0.) } else { t.text },
                    )),
            );
        }
        tabs = tabs.child(bar);
    }
    let mut page = section().child(tabs);
    if s.settings.tab == Tab::Tools {
        return page.child(tools::render(s, t, compact));
    }
    if !unlocked {
        page = page.child(
            label(
                "停止内核并关闭系统代理后可修改内核设置",
                14.,
                t.text_secondary,
            )
            .w_full()
            .wrap(),
        );
    }
    let k = p.kernel;
    let dns_enabled = k.resolver.upstream().is_some()
        || (k.resolver == Resolver::Profile && s.settings.profile_dns);
    match s.settings.tab {
        Tab::Network => {
            let port = if unlocked {
                port_row(
                    "混合端口",
                    t,
                    rune::text_input(&s.port_input, ui_font(14., 400.))
                        .on_edit(|s: &mut State| &mut s.port_input),
                    set_port,
                )
            } else {
                setting("混合端口", &p.port.to_string(), t)
            };
            let network = card("本机监听")
                .child(port)
                .child(divider(t))
                .child(optional_port(s, t, 0, unlocked))
                .child(divider(t))
                .child(optional_port(s, t, 1, unlocked));
            return page.child(network).child(
                card("连接")
                    .child(tri("IPv6", k.ipv6, |p, v| p.kernel.ipv6 = v, t, unlocked))
                    .child(tri(
                        "TCP Keepalive",
                        k.keep_alive,
                        |p, v| p.kernel.keep_alive = v,
                        t,
                        unlocked,
                    ))
                    .child(tri(
                        "统一延迟",
                        k.unified_delay,
                        |p, v| p.kernel.unified_delay = v,
                        t,
                        unlocked,
                    )),
            );
        }
        Tab::Dns => {
            use Resolver::*;
            let mut panel = card("DNS 解析");
            for chunk in [
                ("跟随配置", Profile),
                ("系统", System),
                ("Cloudflare", Cloudflare),
                ("Google", Google),
                ("阿里", Ali),
                ("腾讯", Tencent),
                ("Quad9", Quad9),
            ]
            .chunks(if compact { 2 } else { 4 })
            {
                panel = panel.child(choices(
                    t,
                    k.resolver,
                    chunk,
                    |p, v| p.kernel.resolver = v,
                    unlocked,
                ));
            }
            if let Some((upstream, _)) = k.resolver.upstream() {
                panel = panel.child(label(upstream, 14., t.text_secondary).wrap().w_full());
            }
            page = page.child(panel);
            if !dns_enabled {
                if k.resolver == Profile {
                    page = page.child(label("当前配置使用系统 DNS", 14., t.text_secondary));
                }
                return page;
            }
            let mut options = card("增强模式");
            for chunk in [
                ("跟随配置", Enhanced::Profile),
                ("普通", Enhanced::Normal),
                ("Redir-Host", Enhanced::RedirHost),
                ("Fake-IP", Enhanced::FakeIp),
            ]
            .chunks(if compact { 2 } else { 4 })
            {
                options = options.child(choices(
                    t,
                    k.enhanced,
                    chunk,
                    |p, v| p.kernel.enhanced = v,
                    unlocked,
                ));
            }
            return page.child(
                options
                    .child(tri(
                        "使用 Hosts",
                        k.use_hosts,
                        |p, v| p.kernel.use_hosts = v,
                        t,
                        unlocked,
                    ))
                    .child(tri(
                        "遵循分流规则",
                        k.respect_rules,
                        |p, v| p.kernel.respect_rules = v,
                        t,
                        unlocked,
                    ))
                    .child(optional_port(s, t, 2, unlocked)),
            );
        }
        Tab::Tun => {
            let mut tun = card(match std::env::consts::OS {
                "windows" => "TUN · Windows",
                "macos" => "TUN · macOS",
                "linux" => "TUN · Linux",
                _ => "TUN",
            })
            .child(heading("MTU", t))
            .child(choices(
                t,
                k.mtu,
                &[
                    ("默认", None),
                    ("1280", Some(1280)),
                    ("1400", Some(1400)),
                    ("1500", Some(1500)),
                ],
                |p, v| p.kernel.mtu = v,
                unlocked,
            ))
            .child(heading("路由", t))
            .child(choices(
                t,
                k.manual_routes,
                &[("自动", false), ("手动", true)],
                |p, v| p.kernel.manual_routes = v,
                unlocked,
            ));
            if !k.manual_routes {
                tun = tun.child(heading("私有 IPv4 网段", t)).child(choices(
                    t,
                    k.bypass_private,
                    &[("接管", false), ("绕过", true)],
                    |p, v| p.kernel.bypass_private = v,
                    unlocked,
                ));
            }
            if !dns_enabled && !k.intercept_dns {
                return page.child(
                    tun.child(
                        label("接管 DNS 需要先启用内核 DNS", 14., t.text_secondary)
                            .w_full()
                            .wrap(),
                    ),
                );
            }
            return page.child(tun.child(heading("接管 DNS · 53", t)).child(choices(
                t,
                k.intercept_dns,
                &[("关闭", false), ("开启", true)],
                |p, v| p.kernel.intercept_dns = v,
                unlocked,
            )));
        }
        Tab::Performance => {
            let buffers = [
                ("配置", None),
                ("16", Some(16)),
                ("32", Some(32)),
                ("64", Some(64)),
                ("128", Some(128)),
            ];
            return page
                .child(
                    card("缓冲区 · KiB")
                        .child(heading("TCP", t))
                        .child(choices(
                            t,
                            k.tcp_kib,
                            &buffers,
                            |p, v| p.kernel.tcp_kib = v,
                            unlocked,
                        ))
                        .child(heading("AnyTLS", t))
                        .child(choices(
                            t,
                            k.anytls_kib,
                            &buffers,
                            |p, v| p.kernel.anytls_kib = v,
                            unlocked,
                        )),
                )
                .child(card("已关闭连接保留条数").child(choices(
                    t,
                    k.closed_flows,
                    &[
                        ("配置", None),
                        ("0", Some(0)),
                        ("50", Some(50)),
                        ("200", Some(200)),
                        ("500", Some(500)),
                    ],
                    |p, v| p.kernel.closed_flows = v,
                    unlocked,
                )));
        }
        _ => {}
    }
    use LogLevel::*;
    let levels = [
        ("跟踪", Trace),
        ("调试", Debug),
        ("信息", Info),
        ("警告", Warning),
        ("错误", Error),
        ("静默", Silent),
    ];
    let mut logs = card("内核日志级别");
    for chunk in levels.chunks(if compact { 3 } else { 6 }) {
        logs = logs.child(choices(t, p.level, chunk, |p, v| p.level = v, unlocked));
    }
    logs = logs
        .child(divider(t))
        .child(heading("日志保留条数", t))
        .child(choices(
            t,
            p.capacity,
            &[("100", 100), ("200", 200), ("500", 500), ("1000", 1000)],
            |p, v| p.capacity = v,
            true,
        ));
    use crate::tray::CloseAction;
    let mut window = card("关闭窗口时").child(choices(
        t,
        p.close_action,
        &[
            ("系统托盘", CloseAction::Tray),
            ("任务栏", CloseAction::Minimize),
            ("退出", CloseAction::Quit),
        ],
        |p, v| p.close_action = v,
        true,
    ));
    if !s.tray_shown && p.close_action == CloseAction::Tray {
        window = window.child(
            label("托盘不可用时最小化到任务栏", 14., t.text_secondary)
                .w_full()
                .wrap(),
        );
    }
    let mut startup = card("启动与托盘");
    let setting_row = |name, on, enabled, cmd| {
        row()
            .w_full()
            .center_y()
            .gap(10.)
            .child(label(name, 14., t.text))
            .child(spacer())
            .child(switch(name, on, enabled, cmd, t))
    };
    if let Some(status) = s.login {
        use rune::LoginItemStatus::*;
        let on = status.is_enabled();
        startup = startup.child(setting_row(
            "登录时自动启动",
            on,
            matches!(status, Enabled | Disabled),
            Command::Login(!on),
        ));
        if !matches!(status, Enabled | Disabled) {
            startup = startup.child(label(
                if status == RequiresApproval {
                    "请在系统设置中允许登录启动"
                } else {
                    "当前环境不支持登录启动"
                },
                13.,
                t.text_secondary,
            ));
        }
    }
    for (name, on, next) in [
        (
            "启动时隐藏窗口",
            p.start_hidden,
            Preferences {
                start_hidden: !p.start_hidden,
                ..p
            },
        ),
        (
            "托盘图标动态变色",
            p.tray_color,
            Preferences {
                tray_color: !p.tray_color,
                ..p
            },
        ),
        (
            "托盘显示网速",
            p.tray_speed,
            Preferences {
                tray_speed: !p.tray_speed,
                ..p
            },
        ),
        (
            "退出前确认",
            p.confirm_exit,
            Preferences {
                confirm_exit: !p.confirm_exit,
                ..p
            },
        ),
    ] {
        startup = startup.child(setting_row(name, on, true, Command::Preferences(next)));
    }
    page = page.child(window).child(startup);
    let mut patch = card(if s.saved {
        "当前配置覆盖"
    } else {
        "当前配置覆盖 · 本次会话"
    });
    if let Some(name) = &s.settings.patch {
        patch = patch.child(label(name, 14., t.text_secondary).w_full().elide_middle());
    }
    if unlocked {
        let mut buttons = row().gap(8.).child(
            row()
                .key("open-patch")
                .role("button")
                .label("选择覆盖文件")
                .h(32.)
                .px(10.)
                .center()
                .radius(6.)
                .border(1., t.card_border)
                .child(label("选择 YAML", 14., t.text))
                .on_press(|_: &mut State, tx: &mut rune::Tx| {
                    tx.open_file(
                        rune::FileDialogOptions {
                            title: "选择当前配置的覆盖文件".into(),
                            ..Default::default()
                        }
                        .filter("YAML", &["yaml", "yml", "YAML", "YML"]),
                        |s: &mut State, r, _| match r {
                            Ok(Some(path)) => dispatch(s, "校验覆盖", &Command::Patch(Some(path))),
                            Ok(None) => {}
                            Err(_) => s.error = Some("无法选择覆盖文件".into()),
                        },
                    )
                }),
        );
        if s.settings.patch.is_some() {
            buttons = buttons.child(button("移除覆盖", Command::Patch(None), t));
        }
        patch = patch.child(buttons);
    }
    if unlocked || s.settings.patch.is_some() {
        page = page.child(patch);
    }
    let mut dirs = row().w_full().gap(8.);
    for (name, path) in [
        ("打开配置目录", config_store::config_dir as fn() -> _),
        ("打开数据目录", config_store::data_dir),
    ] {
        dirs = dirs.child(
            row()
                .w(0.)
                .grow(1.)
                .center()
                .h(34.)
                .radius(6.)
                .fill(t.bg)
                .key(name)
                .role("button")
                .label(name)
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    if let Err(e) = path().and_then(|p| {
                        tx.open_path(p)
                            .map_err(|_| core_model::CoreError::other("无法打开目录"))
                    }) {
                        s.error = Some(e.to_string());
                    }
                })
                .child(label(name, 14., t.text)),
        );
    }
    page.child(appearance).child(logs).child(
        group(t)
            .py(10.)
            .gap(8.)
            .child(dirs)
            .child(setting("应用版本", env!("CARGO_PKG_VERSION"), t))
            .child(
                row()
                    .key("quit-app")
                    .role("button")
                    .label("退出应用")
                    .center()
                    .h(34.)
                    .radius(6.)
                    .fill(t.bg)
                    .on_press(crate::tray::quit)
                    .child(label("退出应用", 14., t.text)),
            ),
    )
}

fn tri(
    name: &str,
    current: Option<bool>,
    set: fn(&mut Preferences, Option<bool>),
    t: Theme,
    enabled: bool,
) -> El {
    col()
        .w_full()
        .gap(6.)
        .key(name.to_owned())
        .child(heading(name, t))
        .child(choices(
            t,
            current,
            &[
                ("跟随配置", None),
                ("开启", Some(true)),
                ("关闭", Some(false)),
            ],
            set,
            enabled,
        ))
}

fn port_row(name: &'static str, t: Theme, input: El, apply: impl Fn(&mut State) + 'static) -> El {
    row()
        .key(name)
        .w_full()
        .center_y()
        .gap(8.)
        .child(label(name, 14., t.text))
        .child(spacer())
        .child(
            row()
                .w(86.)
                .h(32.)
                .px(7.)
                .center_y()
                .fill(t.bg)
                .radius(6.)
                .border(1., t.card_border)
                .child(
                    input
                        .key(format!("port-{name}"))
                        .label(name)
                        .w_full()
                        .color(t.text)
                        .placeholder("关闭", t.text_secondary),
                ),
        )
        .child(action("应用", t, apply).key(format!("apply-{name}")))
}

fn optional_port(s: &State, t: Theme, i: usize, enabled: bool) -> El {
    let name = ["HTTP", "SOCKS5", "本机 DNS"][i];
    if !enabled {
        let k = s.prefs.kernel;
        let value = [k.http, k.socks, k.dns_port][i]
            .map(|n| n.to_string())
            .unwrap_or_else(|| "关闭".into());
        return setting(name, &value, t);
    }
    let input = rune::text_input(&s.settings.ports[i], ui_font(14., 400.))
        .on_edit(move |s: &mut State| &mut s.settings.ports[i]);
    port_row(name, t, input, move |s| {
        let raw = s.settings.ports[i].text.trim();
        let port = if raw.is_empty() {
            None
        } else if let Ok(v) = raw.parse::<u16>() {
            Some(v)
        } else {
            s.error = Some("端口范围为 1–65535，留空关闭".into());
            return;
        };
        change(s, |p| match i {
            0 => p.kernel.http = port,
            1 => p.kernel.socks = port,
            _ => p.kernel.dns_port = port,
        });
    })
}

#[test]
fn port_rejects_invalid_values_and_preserves_other_prefs() {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut s = State {
        commands: Some(tx),
        ..Default::default()
    };
    s.prefs.period = 15;
    for value in ["0", "65536", "abc", ""] {
        s.port_input = rune::TextEdit::new(value);
        set_port(&mut s);
        assert!(s.error.is_some());
        assert!(rx.try_recv().is_err());
    }
    s.port_input = rune::TextEdit::new(" 9080 ");
    set_port(&mut s);
    let Command::Preferences(p) = rx.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!((p.port, p.period), (9080, 15));
}
