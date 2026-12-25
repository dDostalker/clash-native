//! The desktop executable owns the proxy core for the lifetime of the application.
#![forbid(unsafe_code)]

mod crash;
mod import;
mod kernel;
mod latency;
mod network;
mod preferences;
mod proxy;
mod tray;
use preferences::Preferences;
mod saved;
use core_clash::InProcessCore;
use core_model::{CoreController, CoreEvent, CoreState, Mode, ProfileRef};
use profile_engine::{CoreSettings, Input, OverrideSet};
#[cfg(target_os = "linux")]
mod tun_recovery;
mod view;
mod watchdog;
use rune::{App, AppHandle, AppSpec};
use std::sync::mpsc;

#[derive(Clone)]
enum Command {
    Preferences(Preferences),
    Tool(core_clash::tools::Tool),
    Patch(Option<std::path::PathBuf>),
    Start,
    Stop,
    Restart,
    Import(String),
    Reset,
    Mode(Mode),
    DesktopProxy(bool),
    Tun(bool),
    Lan(bool),
    Login(bool),
    Stopped,
    Update,
    RestoreBackup,
    Forget(usize),
    Choose(usize),
    Select(String, String),
    Delay(Vec<String>, String, tokio::sync::watch::Receiver<()>),
    Refresh,
    CloseConnection(String),
    CloseAllConnections,
    Quit,
}

fn kernel_editable(status: CoreState, system_proxy: bool) -> bool {
    status == CoreState::Stopped && !system_proxy
}

impl Command {
    fn changes_kernel_settings(&self, current: Preferences) -> bool {
        match self {
            Self::Patch(_) => true,
            Self::Preferences(next) => {
                current.port != next.port
                    || current.level != next.level
                    || current.kernel != next.kernel
            }
            _ => false,
        }
    }
}

#[derive(Default)]
struct State {
    page: view::Page,
    imported: bool,
    saved: bool,
    has_backup: bool,
    names: Vec<String>,
    active: Option<usize>,
    confirm: Option<usize>,
    group: Option<String>,
    latency: latency::Measurements,
    speed: view::SpeedControls,
    mode: Option<Mode>,
    system_proxy: bool,
    tray_shown: bool,
    tray: tray::Controller,
    login: Option<rune::LoginItemStatus>,
    prompt: Option<tray::Prompt>,
    tun: bool,
    prefs: Preferences,
    settings: view::SettingsState,
    history: std::collections::VecDeque<(std::time::Instant, core_model::Traffic)>,
    snapshot: Option<core_model::TelemetrySnapshot>,
    log_filter: Option<core_model::LogLevel>,
    log_copied: Option<std::time::Instant>,
    logs: std::collections::VecDeque<core_model::LogEntry>,
    proxy_error: bool,
    proxies: Vec<core_model::ProxyEntry>,
    input: rune::TextEdit,
    other_input: rune::TextEdit,
    online: bool,
    profile: Option<String>,
    commands: Option<mpsc::Sender<Command>>,
    status: CoreState,
    pending: Option<&'static str>,
    error: Option<String>,
}

impl State {
    fn set_proxies(&mut self, proxies: core_model::Result<Vec<core_model::ProxyEntry>>) {
        self.proxy_error = proxies.is_err();
        self.proxies = proxies.unwrap_or_default();
        self.proxies.retain(|p| !p.hidden);
        self.proxies.sort_by(|a, b| a.name.cmp(&b.name));
    }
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

#[cfg(unix)]
fn listen_for_shutdown(
    runtime: &tokio::runtime::Runtime,
    quit: impl FnOnce() + Send + 'static,
) -> std::io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let _entered = runtime.enter();
    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut hangup = signal(SignalKind::hangup())?;
    runtime.spawn(async move {
        tokio::select! {
            _ = term.recv() => {},
            _ = interrupt.recv() => {},
            _ = hangup.recv() => {},
        }
        quit();
    });
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut desktop = proxy::DesktopProxy::default();
    let recovery_error = desktop.recover().err();
    let root = config_store::config_dir()?;
    let data = config_store::data_dir()?;
    config_store::initialize(&root, &data)?;
    crash::install(data.join("logs"));
    // The kernel cache persists. Only the private controller socket is ephemeral.
    let dir = tempfile::tempdir()?;
    let builtin = config(dir.path(), 7890)?;
    let mut source = None;
    let mut patch = None;
    let mut config = builtin.clone();
    let mut initial_error = None;
    let preferences = root.join("preferences.json");
    let mut prefs = Preferences::load(&preferences).unwrap_or_else(|e| {
        initial_error = Some(e.to_string());
        Preferences::default()
    });
    let mut library = config_store::Library::load(&root);
    match &library {
        Ok(lib) => {
            if let Some(index) = lib.active() {
                let restored =
                    saved::load(lib, index, dir.path()).and_then(|(src, cfg, changes)| {
                        network::overlay(&cfg, false, prefs.mode, prefs, changes.as_ref())?;
                        Ok((src, cfg, changes))
                    });
                match restored {
                    Ok((src, cfg, changes)) => {
                        source = Some(src);
                        config = cfg;
                        patch = changes;
                    }
                    Err(e) => initial_error = Some(format!("恢复配置失败 · {e}")),
                }
            }
        }
        Err(e) => initial_error = Some(e.to_string()),
    }
    let names = library.as_ref().map(saved::names).unwrap_or_default();
    let active = library.as_ref().ok().and_then(|lib| lib.active());
    let mut persisted = source.is_some();
    let has_backup = persisted && library.as_ref().is_ok_and(|lib| lib.backup().is_some());
    let mut patch_name = patch.as_ref().map(|_| "已保存的覆盖".to_owned());
    let initial_patch = patch_name.clone();
    let mut selections = library
        .as_ref()
        .ok()
        .and_then(|lib| active.filter(|_| persisted).map(|i| lib.selections(i)))
        .unwrap_or_default();
    let core = std::sync::Arc::new(InProcessCore::new(data));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    #[cfg(target_os = "linux")]
    if let Err(error) = runtime.block_on(tun_recovery::recover(&root)) {
        initial_error = Some(format!("TUN 恢复失败 · {error}"));
    }
    let app = App::new(AppSpec::new(
        "clash-native",
        (736.0, 548.0),
        State::default,
        view::render,
    ))
    .titlebar(
        rune::Titlebar::new(view::TITLE_HEIGHT)
            .own_frame(true)
            .controls(false),
    )
    .on_close_request(tray::close)
    .release_gpu_when_closed();
    let (tx, rx) = mpsc::channel();
    let ui: AppHandle<State> = app.handle();
    #[cfg(unix)]
    {
        let handle = ui.clone();
        listen_for_shutdown(&runtime, move || handle.quit())?;
    }
    let tray = tray::install(
        ui.clone(),
        prefs.start_hidden && initial_error.is_none() && recovery_error.is_none(),
    );
    let app = if tray.is_some() {
        app.keep_running()
    } else {
        app
    };
    let proxy_active = desktop.active();
    let sender = tx.clone();
    let initial_name = active
        .filter(|_| persisted)
        .and_then(|i| names.get(i))
        .cloned()
        .unwrap_or_else(|| config.source.name.clone());
    let mut profile_dns = kernel::profile_dns(&config, patch.as_ref());
    ui.update(move |s, _| {
        s.settings.profile_dns = profile_dns;
        s.settings.patch = initial_patch;
        s.has_backup = has_backup;
        s.prefs = prefs;
        s.settings.sync(prefs);
        s.commands = Some(sender);
        s.profile = Some(initial_name);
        s.saved = persisted;
        s.imported = persisted;
        s.names = names;
        s.active = active;
        s.confirm = None;
        s.system_proxy = proxy_active;
        s.error = recovery_error
            .map(|e| format!("系统代理恢复失败 · {e}"))
            .or(initial_error);
        tray::refresh(s);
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
                    s.settings.clear_runtime();
                    s.speed.reset_nodes();
                    s.latency.reset();
                }
                tray::refresh(s);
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
                    s.snapshot = Some(data);
                    tray::traffic(s);
                }
            });
        }
        CoreEvent::Log(entry) => {
            let entry = entry.clone();
            events.update(move |s, _| {
                if s.logs.len() >= s.prefs.capacity {
                    s.logs.pop_back();
                }
                s.logs.push_front(entry);
            });
        }
        CoreEvent::Running(_) => {}
    }));
    let (desktop, watchdog) = watchdog::start(desktop, core.clone(), ui.clone())?;
    let emergency_proxy = desktop.clone();
    let worker = std::thread::Builder::new().name("core-worker".into());
    let worker = worker.spawn(move || -> core_model::Result<()> {
        let _watchdog = watchdog;
        let mut tun = false;
        #[cfg(target_os = "linux")]
        let mut policy: Option<tun_recovery::Session> = None;
        let login = rune::login_item_status();
        ui.update(move |s, _| s.login = Some(login));
        while let Ok(command) = rx.recv() {
            if let Command::Login(enable) = command {
                let result = rune::set_login_item(enable);
                ui.update(move |s, _| {
                    s.pending = None;
                    match result {
                        Ok(status) => s.login = Some(status),
                        Err(e) => s.error = Some(format!("登录自启设置失败 · {e}")),
                    }
                });
                continue;
            }
            if matches!(command, Command::Stopped) {
                if core.state() == CoreState::Stopped {
                    tun = false;
                    prefs.allow_lan = false;
                    desktop.set_tun(false);
                    let restored = desktop.restore();
                    #[cfg(target_os = "linux")]
                    let restored = restored.and(match policy.take() {
                        Some(session) => runtime.block_on(session.cleanup()),
                        None => Ok(()),
                    });
                    let active = desktop.active();
                    ui.update(move |s, _| {
                        s.system_proxy = active;
                        s.tun = false;
                        s.prefs.allow_lan = false;
                        tray::refresh(s);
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
            // A file picker or queued command can outlive the editable state.
            let changes_kernel = command.changes_kernel_settings(prefs);
            if changes_kernel && !kernel_editable(core.state(), desktop.active()) {
                ui.update(|s, _| s.pending = None);
                continue;
            }
            if let Command::Patch(path) = command {
                let result = (|| -> core_model::Result<_> {
                    let next = path.as_deref().map(kernel::patch).transpose()?;
                    network::overlay(&config, false, prefs.mode, prefs, next.as_ref())?;
                    if persisted {
                        library
                            .as_mut()
                            .map_err(core_model::CoreError::other)?
                            .set_patch(saved::patch_yaml(next.as_ref())?.as_deref())?;
                    }
                    patch = next;
                    profile_dns = kernel::profile_dns(&config, patch.as_ref());
                    patch_name =
                        path.and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
                    Ok(patch_name.clone())
                })();
                ui.update(move |s, _| {
                    s.pending = None;
                    match result {
                        Ok(name) => {
                            s.settings.patch = name;
                            s.settings.profile_dns = profile_dns;
                        }
                        Err(e) => s.error = Some(e.to_string()),
                    }
                });
                continue;
            }
            if let Command::Tool(tool) = command {
                let refresh = matches!(tool, core_clash::tools::Tool::Update { rules: false, .. });
                let reply = runtime.block_on(core.tool(tool));
                let proxies = if refresh && reply.is_ok() {
                    Some(runtime.block_on(core.proxies()))
                } else {
                    None
                };
                ui.update(move |s, _| {
                    s.pending = None;
                    if !s.status.is_running() {
                        return;
                    }
                    if let Some(proxies) = proxies {
                        s.set_proxies(proxies);
                        s.latency.reset();
                        s.speed.reset_nodes();
                    }
                    match reply {
                        Ok(output) => s.settings.receive(output),
                        Err(error) => s.error = Some(error.to_string()),
                    }
                });
                continue;
            }
            if let Command::Preferences(mut next) = command {
                next.allow_lan = prefs.allow_lan;
                let check = if changes_kernel {
                    network::overlay(&config, false, next.mode, next, patch.as_ref()).map(|_| ())
                } else {
                    Ok(())
                };
                let result = check.and_then(|_| next.save(&preferences, prefs));
                if result.is_ok() {
                    prefs = next;
                }
                ui.update(move |s, _| {
                    s.pending = None;
                    if let Err(e) = result {
                        s.error = Some(format!("保存设置失败 · {e}"));
                        return;
                    }
                    s.settings.update_ports(s.prefs, next);
                    if s.prefs.probe != next.probe {
                        s.speed.custom = None;
                        s.latency.reset();
                        s.speed.reset_filter();
                    }
                    s.logs.truncate(next.capacity);
                    s.prefs = next;
                    tray::refresh(s);
                });
                continue;
            }
            if let Command::Delay(nodes, url, cancel) = command {
                runtime.spawn(latency::measure(
                    core.clone(),
                    ui.clone(),
                    url,
                    nodes,
                    cancel,
                ));
                continue;
            }
            let mut applied = false;
            let result: core_model::Result<()> = runtime.block_on(async {
                match &command {
                    Command::Forget(i) => {
                        let lib = library.as_mut().map_err(core_model::CoreError::other)?;
                        let current = lib.active() == Some(*i);
                        lib.remove(*i)?;
                        if current {
                            persisted = false;
                        }
                        return Ok(());
                    }
                    Command::CloseConnection(id) => core.close_connection(id).await?,
                    Command::CloseAllConnections => core.close_all_connections().await?,
                    Command::Select(group, node) => {
                        core.select(group, node).await?;
                        selections.insert(group.clone(), node.clone());
                        return Ok(());
                    }
                    _ => {}
                }
                if let Command::DesktopProxy(enable) = command {
                    if enable {
                        core.version().await?;
                        desktop.enable(prefs.port)?;
                    } else {
                        desktop.restore()?;
                    }
                    return Ok(());
                }
                if let Command::Lan(enable) = command {
                    let next = Preferences {
                        allow_lan: enable,
                        ..prefs
                    };
                    let overlay =
                        network::overlay(&config, tun, core.mode().await?, next, patch.as_ref())?;
                    core.reload(overlay).await?;
                    prefs = next;
                    return Ok(());
                }
                if let Command::Tun(enable) = command {
                    if enable == tun {
                        return Ok(());
                    }
                    if enable {
                        network::check_tun()?;
                    }
                    let next = network::overlay(
                        &config,
                        enable,
                        core.mode().await?,
                        prefs,
                        patch.as_ref(),
                    )?;
                    #[cfg(target_os = "linux")]
                    let session =
                        if enable && !prefs.kernel.manual_routes && !prefs.kernel.bypass_private {
                            Some(tun_recovery::Session::begin(&root).await?)
                        } else {
                            None
                        };
                    core.reload(next).await?;
                    tun = enable;
                    desktop.set_tun(tun);
                    #[cfg(target_os = "linux")]
                    {
                        if let Some(session) = session {
                            if let Err(error) = session.record().await {
                                // Never keep an untracked automatic policy running.
                                core.request_shutdown();
                                return Err(error);
                            }
                            policy = Some(session);
                        } else if let Some(previous) = policy.take() {
                            previous.cleanup().await?;
                        }
                    }
                    return Ok(());
                }
                if let Command::Mode(mode) = command {
                    core.set_mode(mode).await?;
                }
                let mut chosen_source = None;
                let mut chosen_patch = None;
                let next = match &command {
                    Command::Choose(i) => {
                        let lib = library.as_ref().map_err(core_model::CoreError::other)?;
                        let (src, cfg, changes) = saved::load(lib, *i, dir.path())?;
                        chosen_patch = changes;
                        chosen_source = Some(src);
                        Some(cfg)
                    }
                    Command::Import(input) => {
                        let lib = library.as_ref().map_err(core_model::CoreError::other)?;
                        if let Some(i) = lib.sources().position(|src| src == input) {
                            chosen_patch =
                                lib.patch(i)?.as_deref().map(kernel::patch).transpose()?;
                        }
                        Some(import::load(input, dir.path(), 7890).await?)
                    }
                    Command::Reset => Some(builtin.clone()),
                    Command::RestoreBackup if persisted => {
                        let file = library
                            .as_ref()
                            .ok()
                            .and_then(|lib| lib.backup())
                            .ok_or_else(|| core_model::CoreError::other("没有可还原的备份"))?;
                        let src = source
                            .as_deref()
                            .ok_or_else(|| core_model::CoreError::other("当前配置不存在"))?;
                        Some(saved::read(src, &file, dir.path())?)
                    }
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
                    let keep_patch = matches!(command, Command::Update | Command::RestoreBackup);
                    let running = core.state().is_running();
                    let mode = if running {
                        core.mode().await?
                    } else {
                        prefs.mode
                    };
                    let runtime_config = network::overlay(
                        &next,
                        tun,
                        mode,
                        prefs,
                        if keep_patch {
                            patch.as_ref()
                        } else {
                            chosen_patch.as_ref()
                        },
                    )?;
                    if running {
                        core.reload(runtime_config).await.map_err(|_| {
                            core_model::CoreError::Other("应用失败，请检查配置".into())
                        })?;
                    }
                    if let Command::Import(input) = &command {
                        let lib = library.as_mut().map_err(core_model::CoreError::other)?;
                        let choices = lib.for_source(input);
                        if let Err(err) =
                            saved::save(lib, input, &next, &choices, chosen_patch.as_ref())
                        {
                            if running {
                                let previous =
                                    network::overlay(&config, tun, mode, prefs, patch.as_ref())?;
                                core.reload(previous).await.map_err(|_| {
                                    core_model::CoreError::other(
                                        "保存失败，未能恢复原配置，请重启内核",
                                    )
                                })?;
                            }
                            return Err(core_model::CoreError::other(format!("保存失败 · {err}")));
                        }
                        source = Some(input.clone());
                        selections = choices;
                        persisted = true;
                    }
                    if !keep_patch {
                        patch = chosen_patch;
                        patch_name = patch.as_ref().map(|_| "已保存的覆盖".to_owned());
                    }
                    config = next;
                    applied = true;
                    profile_dns = kernel::profile_dns(&config, patch.as_ref());
                    match &command {
                        Command::Choose(i) => {
                            source = chosen_source;
                            selections = library.as_ref().unwrap().selections(*i);
                            persisted = false;
                            library
                                .as_mut()
                                .map_err(core_model::CoreError::other)?
                                .choose(Some(*i))?;
                            persisted = true;
                        }
                        Command::Reset => {
                            source = None;
                            selections.clear();
                            persisted = false;
                            if let Ok(lib) = &mut library {
                                lib.choose(None)?;
                            }
                        }
                        Command::Update | Command::RestoreBackup if persisted => {
                            persisted = false;
                            let lib = library.as_mut().map_err(core_model::CoreError::other)?;
                            let src = source
                                .as_deref()
                                .ok_or_else(|| core_model::CoreError::other("当前配置不存在"))?;
                            saved::save(lib, src, &config, &selections, patch.as_ref())?;
                            persisted = true;
                        }
                        _ => {}
                    }
                }
                match command {
                    Command::Stop => {
                        desktop.restore()?;
                        core.stop().await?;
                        prefs.allow_lan = false;
                        tun = false;
                    }
                    Command::Restart => {
                        let next = network::overlay(
                            &config,
                            tun,
                            core.mode().await?,
                            prefs,
                            patch.as_ref(),
                        )?;
                        let restore_proxy = desktop.active();
                        desktop.restore()?;
                        core.stop().await?;
                        core.start(next).await?;
                        if restore_proxy {
                            desktop.enable(prefs.port)?;
                        }
                    }
                    Command::Start => {
                        core.start(network::overlay(
                            &config,
                            false,
                            prefs.mode,
                            prefs,
                            patch.as_ref(),
                        )?)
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
            let mut selection_error = None;
            if persisted
                && result.is_ok()
                && matches!(command, Command::Select(..))
                && let Ok(lib) = &mut library
                && let Err(e) = lib.remember(&selections)
            {
                selection_error = Some(format!("节点已切换，保存失败 · {e}"));
            }
            let proxies = if status.is_running()
                && (result.is_ok() || applied)
                && matches!(
                    command,
                    Command::Select(..)
                        | Command::Refresh
                        | Command::Start
                        | Command::Restart
                        | Command::Reset
                        | Command::Choose(_)
                        | Command::Import(..)
                        | Command::Update
                        | Command::RestoreBackup
                        | Command::Lan(_)
                        | Command::Tun(_)
                ) {
                Some(runtime.block_on(async {
                    let mut entries = core.proxies().await?;
                    if !matches!(command, Command::Select(..) | Command::Refresh) {
                        for entry in &mut entries {
                            let Some(node) = selections.get(&entry.name) else {
                                continue;
                            };
                            if entry.kind.eq_ignore_ascii_case("selector")
                                && entry.all.contains(node)
                                && entry.now.as_ref() != Some(node)
                            {
                                match core.select(&entry.name, node).await {
                                    Ok(()) => entry.now = Some(node.clone()),
                                    Err(_) => {
                                        selection_error =
                                            Some(format!("未能恢复 {} 的节点", entry.name))
                                    }
                                }
                            }
                        }
                    }
                    Ok::<_, core_model::CoreError>(entries)
                }))
            } else {
                None
            };
            let connections = if status.is_running()
                && result.is_ok()
                && matches!(
                    command,
                    Command::CloseConnection(_) | Command::CloseAllConnections
                ) {
                Some(runtime.block_on(core.connections()))
            } else {
                None
            };
            let names = library.as_ref().map(saved::names).unwrap_or_default();
            let active = library.as_ref().ok().and_then(|lib| lib.active());
            let name = if persisted {
                active
                    .and_then(|i| names.get(i))
                    .cloned()
                    .unwrap_or_else(|| config.source.name.clone())
            } else {
                source
                    .as_deref()
                    .map(saved::display_name)
                    .unwrap_or_else(|| config.source.name.clone())
            };
            let imported = source.is_some();
            let current_patch = patch_name.clone();
            let has_backup = persisted && library.as_ref().is_ok_and(|lib| lib.backup().is_some());
            ui.update(move |s, _| {
                if let Some(proxies) = proxies {
                    s.set_proxies(proxies);
                }
                if let Some(connections) = connections
                    && let (Some(snapshot), Ok(connections)) = (&mut s.snapshot, connections)
                {
                    snapshot.connections = connections;
                }
                s.saved = persisted;
                s.names = names;
                s.active = active;
                s.confirm = None;
                s.imported = imported;
                s.settings.profile_dns = profile_dns;
                s.settings.patch = current_patch;
                s.has_backup = has_backup;
                if applied {
                    s.latency.reset();
                    s.speed.reset_nodes();
                    s.group = None;
                    s.settings.clear_runtime();
                }
                s.system_proxy = system_proxy;
                s.tun = tun && status.is_running();
                s.mode = mode;
                s.profile = Some(name);
                if applied {
                    s.input = Default::default();
                }
                s.status = status;
                s.pending = None;
                s.prefs.allow_lan = prefs.allow_lan;
                s.error = result.err().map(|e| e.to_string()).or(selection_error);
                tray::refresh(s);
            });
        }
        drop(subscription);
        let restored = desktop.restore();
        let stopped = if core.state().is_running() {
            runtime.block_on(core.stop())
        } else {
            Ok(())
        };
        #[cfg(target_os = "linux")]
        if let Some(session) = policy {
            runtime.block_on(session.cleanup())?;
        }
        stopped?;
        restored
    })?;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| app.run()));
    drop(tray);
    let _ = tx.send(Command::Quit);
    // The worker may still be waiting for a download or a controller reply.
    if let Err(error) = emergency_proxy.restore() {
        eprintln!("系统代理恢复失败：{error}");
    }
    let cleanup = worker.join();
    if let Err(payload) = result {
        std::panic::resume_unwind(payload);
    }
    match cleanup {
        Ok(result) => result?,
        Err(payload) => std::panic::resume_unwind(payload),
    }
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
    let prefs = Preferences {
        port,
        mode: Mode::Direct,
        ..Default::default()
    };
    let base = config(dir.path(), 7890).unwrap();
    let config = network::overlay(&base, false, prefs.mode, prefs, None).unwrap();
    core_clash::CoreValidator.validate(&config.yaml).unwrap();
    let core = InProcessCore::new(dir.path());
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        for round in 0..2 {
            core.start(config.clone()).await.unwrap();
            assert_eq!(core.state(), CoreState::Running);
            assert!(core.version().await.is_ok());
            use core_clash::tools::{Output, Tool};
            assert!(
                matches!(core.tool(Tool::Rules).await.unwrap(),Output::Rules(r) if !r.is_empty())
            );
            assert!(matches!(
                core.tool(Tool::Providers).await.unwrap(),
                Output::Providers(_)
            ));
            assert!(matches!(
                core.tool(Tool::Flows).await.unwrap(),
                Output::Flows(_)
            ));
            core.tool(Tool::FlushDns).await.unwrap();
            assert!(core.tool(Tool::FlushFakeIp).await.is_err());
            assert_eq!(core.mode().await.unwrap(), prefs.mode);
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
            if round == 0 {
                assert!(core.request_shutdown());
                tokio::time::timeout(std::time::Duration::from_secs(10), async {
                    while core.state() != CoreState::Stopped {
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    }
                })
                .await
                .unwrap();
            } else {
                core.stop().await.unwrap();
            }
            assert_eq!(core.state(), CoreState::Stopped);
            assert!(!core.request_shutdown());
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
