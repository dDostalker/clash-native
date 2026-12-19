//! The desktop executable owns the proxy core for the lifetime of the window.
#![forbid(unsafe_code)]

mod import;
mod network;
mod saved;
use core_clash::InProcessCore;
use core_model::{CoreController, CoreEvent, CoreState, Mode, ProfileRef};
use profile_engine::{CoreSettings, Input, OverrideSet};
mod view;
use rune::{App, AppHandle, AppSpec};
use std::sync::mpsc;

#[derive(Clone)]
enum Command {
    Start,
    Stop,
    Restart,
    Import(String),
    Reset,
    Mode(Mode),
    DesktopProxy(bool),
    Tun(bool),
    Stopped,
    Save,
    Update,
    Forget(usize),
    Choose(usize),
    Select(String, String),
    Delay(String),
    Refresh,
    Quit,
}

#[derive(Default)]
struct State {
    page: view::Page,
    imported: bool,
    saved: bool,
    names: Vec<String>,
    active: Option<usize>,
    confirm: Option<usize>,
    group: Option<String>,
    delays: std::collections::HashMap<String, String>,
    mode: Option<Mode>,
    system_proxy: bool,
    tun: bool,
    period: Option<u8>,
    dark: Option<bool>,
    history: std::collections::VecDeque<(std::time::Instant, core_model::Traffic)>,
    snapshot: Option<core_model::TelemetrySnapshot>,
    logs: std::collections::VecDeque<core_model::LogEntry>,
    proxy_error: bool,
    proxies: Vec<core_model::ProxyEntry>,
    input: rune::TextEdit,
    profile: Option<String>,
    commands: Option<mpsc::Sender<Command>>,
    status: CoreState,
    pending: Option<&'static str>,
    error: Option<String>,
}

fn config(
    dir: &std::path::Path,
    port: u16,
) -> Result<core_model::EffectiveConfig, profile_engine::PipelineError> {
    build_config(
        dir,
        port,
        "内置直连",
        "proxies: []\nrules:\n  - MATCH,DIRECT\n",
    )
}
fn build_config(
    dir: &std::path::Path,
    port: u16,
    name: &str,
    raw_yaml: &str,
) -> Result<core_model::EffectiveConfig, profile_engine::PipelineError> {
    let ipc = if cfg!(windows) {
        format!(r"\\.\pipe\clash-native-{}", std::process::id())
    } else {
        dir.join("core.sock").to_string_lossy().into_owned()
    };
    profile_engine::build(&Input {
        profile: &ProfileRef {
            id: name.into(),
            name: name.into(),
        },
        raw_yaml,
        global: &OverrideSet::default(),
        profile_overrides: &OverrideSet::default(),
        settings: &CoreSettings {
            bind_address: "127.0.0.1".into(),
            mixed_port: Some(port),
            controller_ipc: ipc,
            ..Default::default()
        },
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let builtin = config(dir.path(), 7890)?;
    let mut source = None;
    let mut config = builtin.clone();
    let mut initial_error = None;
    let mut library = saved::path().and_then(|p| saved::Library::load(&p));
    match &library {
        Ok(lib) => {
            if let Some(index) = lib.active() {
                match lib.get(index, dir.path()) {
                    Ok((src, cfg)) => {
                        source = Some(src);
                        config = cfg;
                    }
                    Err(e) => initial_error = Some(e.to_string()),
                }
            }
        }
        Err(e) => initial_error = Some(e.to_string()),
    }
    let names = library.as_ref().map(|lib| lib.names()).unwrap_or_default();
    let active = library.as_ref().ok().and_then(|lib| lib.active());
    let mut persisted = source.is_some();
    let core = InProcessCore::new(dir.path());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let app = App::new(AppSpec::new(
        "clash-native",
        (736.0, 548.0),
        State::default,
        view::render,
    ));
    let (tx, rx) = mpsc::channel();
    let ui: AppHandle<State> = app.handle();
    let sender = tx.clone();
    let initial_name = active
        .filter(|_| persisted)
        .and_then(|i| names.get(i))
        .cloned()
        .unwrap_or_else(|| config.source.name.clone());
    ui.update(move |s, _| {
        s.commands = Some(sender);
        s.profile = Some(initial_name);
        s.saved = persisted;
        s.imported = persisted;
        s.names = names;
        s.active = active;
        s.confirm = None;
        s.error = initial_error;
    });
    let events = ui.clone();
    let lifecycle = tx.clone();
    let subscription = core.subscribe(std::sync::Arc::new(move |event| match event {
        CoreEvent::State(status) => {
            let status = *status;
            if status == CoreState::Stopped {
                let _ = lifecycle.send(Command::Stopped);
            }
            events.update(move |s, _| {
                s.status = status;
                if status == CoreState::Stopped {
                    s.snapshot = None;
                    s.history.clear();
                    s.proxies.clear();
                }
            });
        }
        CoreEvent::Telemetry(data) => {
            let data = data.clone();
            events.update(move |s, _| {
                if s.status.is_running() {
                    let now = std::time::Instant::now();
                    while s
                        .history
                        .front()
                        .is_some_and(|(at, _)| now.duration_since(*at).as_secs_f32() > 60.)
                        || s.history.len() >= 240
                    {
                        s.history.pop_front();
                    }
                    s.history.push_back((now, data.traffic));
                    s.snapshot = Some(data)
                }
            });
        }
        CoreEvent::Log(entry) => {
            let entry = entry.clone();
            events.update(move |s, _| {
                if s.logs.len() >= 200 {
                    s.logs.pop_back();
                }
                s.logs.push_front(entry);
            });
        }
        CoreEvent::Running(_) => {}
    }));
    let worker = std::thread::spawn(move || -> core_model::Result<()> {
        let mut desktop = network::DesktopProxy::default();
        let mut tun = false;
        while let Ok(command) = rx.recv() {
            if matches!(command, Command::Stopped) {
                if core.state() == CoreState::Stopped {
                    tun = false;
                    let restored = desktop.restore();
                    let active = desktop.active();
                    ui.update(move |s, _| {
                        s.system_proxy = active;
                        s.tun = false;
                        if let Err(error) = restored {
                            s.error = Some(error.to_string());
                        }
                    });
                }
                continue;
            }
            if matches!(command, Command::Quit) {
                break;
            }
            let mut measurement = None;
            let result: core_model::Result<()> = runtime.block_on(async {
                match &command {
                    Command::Save => {
                        if let Some(src) = &source {
                            library
                                .as_mut()
                                .map_err(|e| core_model::CoreError::other(e))?
                                .save(&saved::path()?, src, &config)?;
                            persisted = true;
                        }
                        return Ok(());
                    }
                    Command::Forget(i) => {
                        let lib = library
                            .as_mut()
                            .map_err(|e| core_model::CoreError::other(e))?;
                        let current = lib.active() == Some(*i);
                        lib.remove(&saved::path()?, *i)?;
                        if current {
                            persisted = false;
                        }
                        return Ok(());
                    }
                    Command::Delay(node) => {
                        let value = core
                            .delay(node, "https://www.gstatic.com/generate_204")
                            .await
                            .map(|ms| format!("{ms} ms"))
                            .unwrap_or_else(|_| "失败".into());
                        measurement = Some((node.clone(), value));
                        return Ok(());
                    }
                    Command::Select(group, node) => core.select(group, node).await?,
                    _ => {}
                }
                if let Command::DesktopProxy(enable) = command {
                    if enable {
                        core.version().await?;
                        desktop.enable()?;
                    } else {
                        desktop.restore()?;
                    }
                    return Ok(());
                }
                if let Command::Tun(enable) = command {
                    if enable {
                        network::check_tun()?;
                    }
                    let next = network::overlay(&config, enable, core.mode().await?)?;
                    core.reload(next).await?;
                    tun = enable;
                    return Ok(());
                }
                if let Command::Mode(mode) = command {
                    core.set_mode(mode).await?;
                }
                let mut chosen_source = None;
                let next = match &command {
                    Command::Choose(i) => {
                        let (src, cfg) = library
                            .as_ref()
                            .map_err(|e| core_model::CoreError::other(e))?
                            .get(*i, dir.path())?;
                        chosen_source = Some(src);
                        Some(cfg)
                    }
                    Command::Import(input) => Some(import::load(input, dir.path(), 7890).await?),
                    Command::Reset => Some(builtin.clone()),
                    Command::Update => Some(
                        import::load(
                            source
                                .as_deref()
                                .ok_or_else(|| core_model::CoreError::other("尚未导入配置"))?,
                            dir.path(),
                            7890,
                        )
                        .await?,
                    ),
                    _ => None,
                };
                if let Some(next) = next {
                    if core.state().is_running() {
                        core.reload(network::overlay(&next, tun, core.mode().await?)?)
                            .await
                            .map_err(|_| {
                                core_model::CoreError::Other("应用失败，请检查配置".into())
                            })?;
                    }
                    config = next;
                    match &command {
                        Command::Choose(i) => {
                            source = chosen_source;
                            persisted = false;
                            library
                                .as_mut()
                                .map_err(|e| core_model::CoreError::other(e))?
                                .choose(&saved::path()?, Some(*i))?;
                            persisted = true;
                        }
                        Command::Import(input) => {
                            source = Some(input.trim().to_owned());
                            persisted = false;
                        }
                        Command::Reset => {
                            source = None;
                            persisted = false;
                            if let Ok(lib) = &mut library {
                                lib.choose(&saved::path()?, None)?;
                            }
                        }
                        Command::Update if persisted => {
                            persisted = false;
                            library
                                .as_mut()
                                .map_err(|e| core_model::CoreError::other(e))?
                                .save(&saved::path()?, source.as_deref().unwrap(), &config)?;
                            persisted = true;
                        }
                        _ => {}
                    }
                }
                match command {
                    Command::Stop => {
                        desktop.restore()?;
                        core.stop().await?;
                        tun = false;
                    }
                    Command::Restart => {
                        let next = network::overlay(&config, tun, core.mode().await?)?;
                        let restore_proxy = desktop.active();
                        desktop.restore()?;
                        core.stop().await?;
                        core.start(next).await?;
                        if restore_proxy {
                            desktop.enable()?;
                        }
                    }
                    Command::Start => {
                        core.start(network::overlay(&config, false, Mode::Rule)?)
                            .await?
                    }
                    _ => {}
                }
                Ok(())
            });
            let status = core.state();
            let system_proxy = desktop.active();
            let mode = if status.is_running() {
                runtime.block_on(core.mode()).ok()
            } else {
                None
            };
            let proxies = if status.is_running()
                && result.is_ok()
                && matches!(
                    command,
                    Command::Select(..)
                        | Command::Refresh
                        | Command::Start
                        | Command::Restart
                        | Command::Reset
                        | Command::Choose(_)
                        | Command::Import(_)
                        | Command::Update
                        | Command::Tun(_)
                ) {
                Some(runtime.block_on(core.proxies()))
            } else {
                None
            };
            let names = library.as_ref().map(|lib| lib.names()).unwrap_or_default();
            let active = library.as_ref().ok().and_then(|lib| lib.active());
            let name = if persisted {
                active
                    .and_then(|i| names.get(i))
                    .cloned()
                    .unwrap_or_else(|| config.source.name.clone())
            } else {
                config.source.name.clone()
            };
            let imported = source.is_some();
            let clear = result.is_ok()
                && matches!(
                    command,
                    Command::Choose(_) | Command::Import(_) | Command::Reset | Command::Update
                );
            ui.update(move |s, _| {
                if let Some(proxies) = proxies {
                    s.proxy_error = proxies.is_err();
                    s.proxies = proxies.unwrap_or_default();
                    s.proxies.retain(|p| !p.hidden);
                    s.proxies.sort_by(|a, b| a.name.cmp(&b.name));
                }
                s.saved = persisted;
                s.names = names;
                s.active = active;
                s.confirm = None;
                s.imported = imported;
                if clear {
                    s.delays.clear();
                    s.group = None;
                }
                if let Some((node, value)) = measurement {
                    s.delays.insert(node, value);
                }
                s.system_proxy = system_proxy;
                s.tun = tun && status.is_running();
                s.mode = mode;
                s.profile = Some(name);
                if clear {
                    s.input = Default::default();
                }
                s.status = status;
                s.pending = None;
                s.error = result.err().map(|e| e.to_string());
            });
        }
        drop(subscription);
        let restored = desktop.restore();
        if core.state().is_running() {
            runtime.block_on(core.stop())?;
        }
        restored
    });
    app.run();
    let _ = tx.send(Command::Quit);
    worker.join().expect("core worker panicked")?;
    Ok(())
}

#[test]
fn builtin_profile_runs_twice() {
    use profile_engine::ConfigValidator;
    let dir = tempfile::tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let config = config(dir.path(), port).unwrap();
    core_clash::CoreValidator.validate(&config.yaml).unwrap();
    let core = InProcessCore::new(dir.path());
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        for _ in 0..2 {
            core.start(config.clone()).await.unwrap();
            assert_eq!(core.state(), CoreState::Running);
            assert!(core.version().await.is_ok());
            for mode in [Mode::Global, Mode::Direct, Mode::Rule] {
                core.set_mode(mode).await.unwrap();
                assert_eq!(core.mode().await.unwrap(), mode);
            }
            let path = dir.path().join("local.yaml");
            std::fs::write(
                &path,
                "rules: ['MATCH,REJECT']\nmixed-port: 9000\nallow-lan: true",
            )
            .unwrap();
            let source = path.to_str().unwrap();
            let local = import::load(source, dir.path(), port).await.unwrap();
            let parsed = profile_engine::parse_config(&local.yaml).unwrap();
            assert_eq!(parsed["mixed-port"].as_u64(), Some(port.into()));
            assert_eq!(parsed["allow-lan"].as_bool(), Some(false));
            core.reload(local).await.unwrap();
            assert_eq!(core.running().unwrap().source.name, "本地配置");
            std::fs::write(&path, "error: unauthorized").unwrap();
            assert!(import::load(source, dir.path(), port).await.is_err());
            assert_eq!(core.running().unwrap().source.name, "本地配置");
            core.reload(config.clone()).await.unwrap();
            assert_eq!(core.running().unwrap().source, config.source);
            core.stop().await.unwrap();
            assert_eq!(core.state(), CoreState::Stopped);
        }
    });
}

#[test]
fn selector_and_local_delay() {
    use std::io::{Read, Write};
    let dir = tempfile::tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let cfg=build_config(dir.path(),port,"test","proxies: []\nproxy-groups:\n  - {name: Test, type: select, proxies: [DIRECT, REJECT]}\nrules: ['MATCH,Test']").unwrap();
    let core = InProcessCore::new(dir.path());
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        core.start(cfg).await.unwrap();
        let result: core_model::Result<_> = async {
            core.select("Test", "REJECT").await?;
            let group = core
                .proxies()
                .await?
                .into_iter()
                .find(|p| p.name == "Test")
                .unwrap();
            let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
            let url = format!("http://{}/", listener.local_addr()?);
            std::thread::spawn(move || {
                for conn in listener.incoming().take(2) {
                    let mut conn = conn.unwrap();
                    let _ = conn.read(&mut [0; 1024]);
                    let _ = conn.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
                }
            });
            core.delay("DIRECT", &url).await?;
            Ok(group)
        }
        .await;
        core.stop().await.unwrap();
        let group = result.unwrap();
        assert!(
            group.kind.eq_ignore_ascii_case("selector"),
            "{}",
            group.kind
        );
        assert_eq!(group.now.as_deref(), Some("REJECT"));
    });
}
