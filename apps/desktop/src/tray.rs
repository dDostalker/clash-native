use crate::{State, view::Page};
use rune::{AppHandle, CloseResponse, Tray, TrayEvent, TrayIcon, TrayItem, TraySpec, Tx};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CloseAction {
    #[default]
    Tray,
    Minimize,
    Quit,
}

impl CloseAction {
    fn effective(self, shown: bool) -> Self {
        if self == Self::Tray && !shown {
            Self::Minimize
        } else {
            self
        }
    }
}

pub fn close(s: &mut State, tx: &mut Tx) -> CloseResponse {
    s.reveal_url = false;
    s.prompt = None;
    match s.prefs.close_action.effective(s.tray_shown) {
        CloseAction::Tray => return CloseResponse::Close,
        CloseAction::Minimize => tx.minimize(),
        CloseAction::Quit => quit(s, tx),
    }
    CloseResponse::Defer
}

const PROXY: [u8; 4] = [23, 177, 101, 255];
const TUN: [u8; 4] = [142, 82, 230, 255];
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum IconColor {
    Solid([u8; 4]),
    ProxyAndTun,
}
use IconColor::{ProxyAndTun, Solid};

// Split the disc diagonally when both routes are active.
fn icon(color: IconColor) -> TrayIcon {
    let (left, right) = match color {
        Solid(rgb) => (rgb, rgb),
        ProxyAndTun => (PROXY, TUN),
    };
    let mut pixels = Vec::with_capacity(32 * 32 * 4);
    for y in 0..32i32 {
        for x in 0..32i32 {
            let d = (2 * x - 31).pow(2) + (2 * y - 31).pow(2);
            let arrow = (7..=23).contains(&x) && (14..=17).contains(&y)
                || (13..=24).contains(&x) && ((2 * y - 31).abs() + 2 * x - 46).abs() <= 4;
            pixels.extend(if d > 960 {
                [0, 0, 0, 0]
            } else if arrow {
                [255, 255, 255, 255]
            } else if x + y < 31 {
                left
            } else {
                right
            });
        }
    }
    TrayIcon::rgba(32, 32, pixels)
}

use crate::{Command, CoreState, Mode, view};
use std::rc::{Rc, Weak};

// Native tray handles stay on the UI thread, outside Send update closures.
thread_local! { static TRAY: std::cell::RefCell<Weak<Tray>> = const { std::cell::RefCell::new(Weak::new()) }; }

#[derive(Clone, Copy)]
pub enum Prompt {
    Exit,
    Lan,
}

pub fn quit(s: &mut State, tx: &mut Tx) {
    if s.prefs.confirm_exit {
        s.prompt = Some(Prompt::Exit);
    } else {
        tx.quit();
    }
}

#[derive(Default)]
pub struct Controller {
    color: Option<IconColor>,
    menu: Vec<TrayItem>,
    tooltip: String,
    last_update: Option<std::time::Instant>,
    startup: Option<std::time::Instant>,
}

const BLUE: [u8; 4] = [0, 116, 238, 255];
fn status(s: &State) -> (&'static str, IconColor) {
    match s.status {
        CoreState::Starting | CoreState::Reloading | CoreState::Stopping => {
            ("切换中", Solid([243, 157, 35, 255]))
        }
        _ if s.error.is_some() && !s.status.is_running() => ("操作异常", Solid([220, 59, 55, 255])),
        CoreState::Stopped => ("已停止", Solid([130, 138, 150, 255])),
        _ if s.tun && s.system_proxy => ("系统代理 + TUN", ProxyAndTun),
        _ if s.tun => ("TUN", Solid(TUN)),
        _ if s.system_proxy => ("系统代理", Solid(PROXY)),
        _ if s.error.is_some() => ("操作异常", Solid([220, 59, 55, 255])),
        _ => ("运行中", Solid(BLUE)),
    }
}

const SHELLS: [(&str, &str); 4] = [
    ("copy-sh", "Bash / Zsh"),
    ("copy-fish", "Fish"),
    ("copy-ps", "PowerShell"),
    ("copy-cmd", "CMD"),
];

fn terminal_proxy(id: &str, port: u16) -> Option<String> {
    let http = format!("http://127.0.0.1:{port}");
    let socks = format!("socks5h://127.0.0.1:{port}");
    let vars = [
        ("http_proxy", &http),
        ("https_proxy", &http),
        ("all_proxy", &socks),
    ];
    let mut parts = Vec::new();
    for (name, url) in vars {
        let upper = name.to_ascii_uppercase();
        match id {
            "copy-sh" => parts.push(format!("{name}={url} {upper}={url}")),
            "copy-fish" => parts.push(format!("set -gx {name} {url}; set -gx {upper} {url}")),
            "copy-ps" => parts.push(format!("$env:{upper}='{url}'")),
            "copy-cmd" => parts.push(format!("set \"{upper}={url}\"")),
            _ => return None,
        }
    }
    Some(match id {
        "copy-sh" => format!("export {}", parts.join(" ")),
        "copy-cmd" => parts.join(" && "),
        _ => parts.join("; "),
    })
}

fn menu(s: &State) -> Vec<TrayItem> {
    use TrayItem as I;
    let running = s.status == CoreState::Running;
    let supported = crate::proxy::SUPPORTED;
    let modes = [
        ("rule", "规则", Mode::Rule),
        ("global", "全局", Mode::Global),
        ("direct", "直连", Mode::Direct),
    ];
    let groups: Vec<_> =
        s.proxies
            .iter()
            .enumerate()
            .filter(|(_, p)| p.kind.eq_ignore_ascii_case("selector") && !p.all.is_empty())
            .map(|(i, p)| {
                I::submenu(
                    &p.name,
                    p.all.iter().enumerate().map(|(j, n)| {
                        I::check(format!("node-{i}-{j}"), n, p.now.as_ref() == Some(n))
                    }),
                )
            })
            .collect();
    let profiles = s
        .names
        .iter()
        .enumerate()
        .map(|(i, n)| I::check(format!("profile-{i}"), n, s.saved && s.active == Some(i)));
    vec![
        I::action("open", format!("Clash Native · {}", status(s).0)),
        I::action("show", "打开主窗口"),
        I::Separator,
        I::check("proxy", "系统代理", s.system_proxy)
            .enabled(supported && (running || s.system_proxy)),
        I::check("tun", "TUN 模式", s.tun).enabled(supported && running),
        I::submenu("复制终端代理", SHELLS.map(|(id, name)| I::action(id, name))),
        I::check("lan", "允许局域网", s.prefs.allow_lan).enabled(running),
        I::submenu(
            "代理模式",
            modes.map(|(id, name, m)| I::check(id, name, s.mode == Some(m))),
        )
        .enabled(running),
        if groups.is_empty() {
            I::action("nodes", "策略组与节点")
        } else {
            I::submenu("切换节点", groups).enabled(running)
        },
        if s.names.is_empty() {
            I::action("profiles", "导入配置")
        } else {
            I::submenu("切换配置", profiles)
        },
        I::Separator,
        I::action("speed", "节点测速"),
        I::action("update", "更新配置").enabled(s.imported),
        if running {
            I::action("restart", "重启内核")
        } else {
            I::action("start", "启动内核").enabled(s.status == CoreState::Stopped)
        },
        I::action("stop", "停止内核").enabled(running),
        I::action("settings", "设置"),
        I::Separator,
        I::action("quit", "退出 Clash Native"),
    ]
}

pub fn refresh(s: &mut State) {
    let Some(tray) = TRAY.with_borrow(Weak::upgrade) else {
        return;
    };
    let color = if s.prefs.tray_color {
        status(s).1
    } else {
        Solid(BLUE)
    };
    if s.tray.color != Some(color) && tray.set_icon(icon(color)).is_ok() {
        s.tray.color = Some(color);
    }
    s.tray.menu = menu(s);
    update_text(s, &tray, true);
}

pub fn traffic(s: &mut State) {
    if s.prefs.tray_speed
        && s.tray
            .last_update
            .is_none_or(|at| at.elapsed().as_secs() >= 1)
        && let Some(tray) = TRAY.with_borrow(Weak::upgrade)
    {
        update_text(s, &tray, false);
    }
}

fn update_text(s: &mut State, tray: &Tray, force: bool) {
    s.tray.last_update = Some(std::time::Instant::now());
    let mut title = format!("Clash Native · {}", status(s).0);
    if s.prefs.tray_speed
        && let Some(data) = &s.snapshot
    {
        title.push_str(&format!(
            "  ↑ {}/s  ↓ {}/s",
            view::bytes(data.traffic.up),
            view::bytes(data.traffic.down)
        ));
    }
    #[cfg(target_os = "macos")]
    tray.set_title(
        title
            .split_once("  ↑")
            .map_or(String::new(), |(_, rates)| format!("↑{rates}")),
    );
    let mut tip = title.clone();
    if let Some(node) = s
        .proxies
        .iter()
        .find(|p| {
            p.kind.eq_ignore_ascii_case("selector")
                && p.now.is_some()
                && s.group.as_ref() == Some(&p.name)
        })
        .or_else(|| {
            s.proxies
                .iter()
                .find(|p| p.kind.eq_ignore_ascii_case("selector") && p.now.is_some())
        })
    {
        tip.push_str(&format!(
            "\n{} · {}",
            node.name,
            node.now.as_deref().unwrap_or_default()
        ));
    }
    if force || tip != s.tray.tooltip {
        tray.set_tooltip(&tip);
        s.tray.tooltip = tip;
        if let Some(first) = s.tray.menu.first_mut() {
            *first = TrayItem::action("open", title);
            tray.set_menu(s.tray.menu.clone());
        }
    }
}

fn command(s: &State, id: &str) -> Option<Command> {
    Some(match id {
        "proxy" => Command::DesktopProxy(!s.system_proxy),
        "tun" => Command::Tun(!s.tun),
        "lan" => Command::Lan(false),
        "rule" => Command::Mode(Mode::Rule),
        "direct" => Command::Mode(Mode::Direct),
        "global" => Command::Mode(Mode::Global),
        "start" => Command::Start,
        "stop" => Command::Stop,
        "restart" => Command::Restart,
        "update" => Command::Update,
        _ if id.starts_with("profile-") => {
            let i = id.strip_prefix("profile-")?.parse::<usize>().ok()?;
            s.names.get(i)?;
            Command::Choose(i)
        }
        _ => {
            let (i, j) = id.strip_prefix("node-")?.split_once('-')?;
            let group = s.proxies.get(i.parse::<usize>().ok()?)?;
            if !group.kind.eq_ignore_ascii_case("selector") {
                return None;
            }
            Command::Select(
                group.name.clone(),
                group.all.get(j.parse::<usize>().ok()?)?.clone(),
            )
        }
    })
}

fn host(s: &mut State, window: &AppHandle<State>, shown: bool) {
    if !shown && s.tray_shown && !window.is_visible() {
        window.show();
    }
    s.tray_shown = shown;
    if shown
        && s.tray
            .startup
            .take()
            .is_some_and(|start| start.elapsed().as_secs() < 5)
    {
        window.hide();
    }
}

pub fn install(ui: AppHandle<State>, hidden: bool) -> Option<Rc<Tray>> {
    let spec = TraySpec::new("clash-native", "Clash Native", icon(Solid(BLUE)))
        .tooltip("Clash Native")
        .menu(vec![
            TrayItem::action("show", "打开主窗口"),
            TrayItem::action("quit", "退出 Clash Native"),
        ]);
    let handle = ui.clone();
    let tray = Tray::new(spec, move |event| {
        let window = handle.clone();
        match event {
            TrayEvent::Activate { token } => handle.update(move |s, _| {
                if window.is_visible()
                    && window.is_minimized() != Some(true)
                    && s.tray_shown
                    && s.prompt.is_none()
                {
                    s.reveal_url = false;
                    window.hide();
                } else if let Some(token) = token {
                    window.activate(token)
                } else {
                    window.open()
                }
            }),
            TrayEvent::Menu(id) => handle.update(move |s, tx| {
                s.tray.startup = None;
                match id.as_str() {
                    id if id.starts_with("copy-") => {
                        if let Some(text) = terminal_proxy(id, s.prefs.port) {
                            tx.copy_then(text, move |s: &mut State, result, _| {
                                if result.is_err() {
                                    s.error = Some("复制终端代理失败，请检查剪贴板权限".into());
                                    window.open();
                                }
                            });
                        }
                    }
                    "quit" => {
                        quit(s, tx);
                        if s.prompt.is_some() {
                            window.open();
                        }
                    }
                    "lan" if !s.prefs.allow_lan && s.pending.is_none() => {
                        s.prompt = Some(Prompt::Lan);
                        window.open();
                    }
                    "open" | "show" => window.open(),
                    "settings" | "speed" | "nodes" | "profiles" => {
                        s.reveal_url = false;
                        s.page = match id.as_str() {
                            "settings" => Page::Settings,
                            "speed" => Page::Speed,
                            "nodes" => Page::Proxies,
                            _ => Page::Profiles,
                        };
                        window.open();
                    }
                    _ => {
                        if let Some(cmd) = command(s, &id) {
                            view::dispatch(s, "执行托盘操作", &cmd);
                        }
                    }
                }
            }),
            TrayEvent::HostChanged(shown) => handle.update(move |s, _| host(s, &window, shown)),
            _ => {}
        }
    })
    .map(Rc::new)
    .map_err(|e| eprintln!("托盘不可用：{e}"))
    .ok()?;
    TRAY.set(Rc::downgrade(&tray));
    let shown = tray.host_shown();
    let window = ui.clone();
    ui.update(move |s, _| {
        s.tray.startup = hidden.then(std::time::Instant::now);
        host(s, &window, shown.unwrap_or(s.tray_shown));
        refresh(s);
    });
    Some(tray)
}

#[test]
fn missing_host_never_strands_a_window() {
    use CloseAction::*;
    assert_eq!(Tray.effective(false), Minimize);
    assert_eq!(Tray.effective(true), Tray);
    assert_eq!(Quit.effective(false), Quit);
    assert_eq!(Minimize.effective(true), Minimize);
}

#[test]
fn menu_routes_only_valid_selections() {
    let mut s = State::default();
    s.names.push("本地".into());
    s.proxies.push(
        serde_json::from_str(
            r#"{"name":"组","type":"Selector","now":"香港","all":["香港","东京"]}"#,
        )
        .unwrap(),
    );
    assert!(matches!(command(&s,"node-0-1"),Some(Command::Select(g,n)) if g=="组" && n=="东京"));
    assert!(command(&s, "node-0-2").is_none());
    assert!(command(&s, "profile-1").is_none());
    assert!(matches!(command(&s, "profile-0"), Some(Command::Choose(0))));
    assert!(matches!(
        command(&s, "global"),
        Some(Command::Mode(Mode::Global))
    ));
    s.proxies[0].kind = "URLTest".into();
    assert!(command(&s, "node-0-0").is_none());
}

#[test]
fn tray_tracks_running_state() {
    let mut s = State::default();
    assert!(
        menu(&s)
            .iter()
            .any(|i| matches!(i,TrayItem::Check{id,enabled:false,..} if id=="lan"))
    );
    s.status = CoreState::Running;
    assert_eq!(status(&s).1, Solid(BLUE));
    s.system_proxy = true;
    let proxy_color = status(&s).1;
    assert_ne!(proxy_color, Solid(BLUE));
    s.tun = true;
    assert_ne!(status(&s).1, proxy_color);
    assert!(
        menu(&s)
            .iter()
            .any(|i| matches!(i,TrayItem::Check{id,checked:true,..} if id=="tun"))
    );
}

#[test]
fn tray_preferences_persist_but_lan_requires_new_consent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("preferences.json");
    let mut p = crate::Preferences {
        allow_lan: true,
        tray_speed: false,
        tray_color: false,
        start_hidden: true,
        confirm_exit: true,
        ..Default::default()
    };
    let base = crate::config(dir.path(), 7890).unwrap();
    for lan in [true, false] {
        let cfg = crate::network::overlay(&base, false, Mode::Rule, p, None).unwrap();
        let map = profile_engine::parse_config(&cfg.yaml).unwrap();
        assert_eq!(map["allow-lan"].as_bool(), Some(lan));
        assert_eq!(
            map["bind-address"],
            if lan { "0.0.0.0" } else { "127.0.0.1" }
        );
        p.save(&path, crate::Preferences::default()).unwrap();
        let loaded = crate::Preferences::load(&path).unwrap();
        p.allow_lan = false;
        assert_eq!(p, loaded);
    }
}

#[test]
fn terminal_commands_use_mixed_port_and_never_auto_submit() {
    for (id, _) in SHELLS {
        let text = terminal_proxy(id, 17892).unwrap();
        assert!(!text.contains(['\n', '\r']));
        assert!(text.contains("http://127.0.0.1:17892"));
        assert!(text.contains("socks5h://127.0.0.1:17892"));
        for key in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
            assert!(text.contains(key));
        }
    }
    assert!(
        terminal_proxy("copy-sh", 9000)
            .unwrap()
            .starts_with("export http_proxy=http://127.0.0.1:9000 ")
    );
    assert!(terminal_proxy("copy-other", 9000).is_none());
}

#[test]
fn proxy_and_tun_have_independent_tray_states() {
    let mut s = State {
        status: CoreState::Running,
        ..Default::default()
    };
    for (proxy, tun, expected) in [
        (false, false, Solid(BLUE)),
        (true, false, Solid(PROXY)),
        (false, true, Solid(TUN)),
        (true, true, ProxyAndTun),
    ] {
        s.system_proxy = proxy;
        s.tun = tun;
        assert_eq!(status(&s).1, expected);
    }
}
