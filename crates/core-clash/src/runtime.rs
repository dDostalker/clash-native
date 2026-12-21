//! Runs the core on a thread of its own, in a Tokio runtime of its own, and
//! keeps what the UI sees in step with what the core is doing.

use std::{
    collections::HashMap,
    future::Future,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use core_model::{
    BoxFuture, ConnectionsSnapshot, CoreController, CoreError, CoreEvent, CoreState,
    EffectiveConfig, EventSink, LogEntry, Mode, ProxyEntry, Result, RuleInfo, RunningInfo,
    Subscription,
};
use hyper::{Method, StatusCode};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{broadcast, oneshot, watch};
use tokio_util::sync::CancellationToken;

use crate::{
    compat,
    controller::{Controller, Version},
    logging, observer,
};

/// How long the core may take to run its config and answer on its controller.
const READY_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a reload may take: it can recreate a TUN device.
const RELOAD_TIMEOUT: Duration = Duration::from_secs(120);
/// clash-lib gives its own shutdown half a minute.
const STOP_TIMEOUT: Duration = Duration::from_secs(45);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(50);

static NEXT_SINK_ID: AtomicU64 = AtomicU64::new(0);

enum Exit {
    Running,
    Stopped(Result<(), String>),
    Crashed,
}

/// The thread watching the core's connections; stopped when dropped.
struct Observer {
    stop: CancellationToken,
}

impl Drop for Observer {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

/// What clash-lib hands the host once the core runs its config: the way to
/// change that config.
type Hold = Arc<clash_lib::GlobalState>;

struct Running {
    info: RunningInfo,
    handle: Hold,
    controller: Controller,
    exited: watch::Receiver<Exit>,
    thread: JoinHandle<()>,
    shutdown: CancellationToken,
    observer: Observer,
}

struct Shared {
    state: CoreState,
    running: Option<Running>,
    sinks: Vec<(u64, EventSink)>,
}

fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn emit(shared: &Mutex<Shared>, event: &CoreEvent) {
    let sinks: Vec<EventSink> = lock(shared)
        .sinks
        .iter()
        .map(|(_, sink)| sink.clone())
        .collect();
    for sink in sinks {
        sink(event);
    }
}

fn wrong(state: CoreState, action: &'static str) -> CoreError {
    CoreError::WrongState { state, action }
}

/// Why the core's thread ended, as the user gets it.
fn reason(exit: Option<&Exit>) -> String {
    match exit {
        Some(Exit::Stopped(Err(error))) => format!("the core exited: {error}"),
        Some(Exit::Crashed) => "the core panicked".into(),
        Some(Exit::Stopped(Ok(()))) => "the core stopped on its own".into(),
        _ => "the core went away without a word".into(),
    }
}

/// The core as part of this process. Its methods must be awaited inside a
/// Tokio runtime.
///
/// clash-lib hands out a hold on the core once it runs its config: that is
/// how the config is replaced. Everything the UI reads, and what it changes
/// besides the config, goes through the controller the config names
/// (`external-controller-ipc`): a named pipe on Windows, a Unix socket
/// elsewhere.
pub struct InProcessCore {
    cwd: String,
    pipe_sddl: Option<String>,
    /// Held across a lifecycle change, so that they happen one at a time.
    changing: tokio::sync::Mutex<()>,
    shared: Arc<Mutex<Shared>>,
}

impl InProcessCore {
    /// `cwd` is where the core keeps its caches, such as `cache.db`.
    pub fn new(cwd: impl Into<PathBuf>) -> Self {
        Self {
            cwd: cwd.into().to_string_lossy().into_owned(),
            pipe_sddl: None,
            changing: tokio::sync::Mutex::new(()),
            shared: Arc::new(Mutex::new(Shared {
                state: CoreState::Stopped,
                running: None,
                sinks: Vec::new(),
            })),
        }
    }

    /// Windows: who may connect to the controller's pipe, as an SDDL string.
    /// clash-lib's default lets every user and service connect.
    pub fn with_pipe_sddl(mut self, sddl: impl Into<String>) -> Self {
        self.pipe_sddl = Some(sddl.into());
        self
    }

    /// Request cooperative shutdown without waiting for IPC or a worker queue.
    /// Never cancel an instance during startup, reload or an intentional restart.
    pub fn request_shutdown(&self) -> bool {
        let Ok(_idle) = self.changing.try_lock() else {
            return false;
        };
        let shared = lock(&self.shared);
        if shared.state == CoreState::Running
            && let Some(running) = &shared.running
        {
            running.shutdown.cancel();
            return true;
        }
        false
    }

    fn state_of(&self) -> CoreState {
        lock(&self.shared).state
    }

    fn set_state(&self, state: CoreState) {
        lock(&self.shared).state = state;
        emit(&self.shared, &CoreEvent::State(state));
    }

    /// The running core: what it runs, the hold on it, and its controller.
    fn current(&self) -> Option<(RunningInfo, Hold, Controller, watch::Receiver<Exit>)> {
        lock(&self.shared).running.as_ref().map(|running| {
            (
                running.info.clone(),
                running.handle.clone(),
                running.controller.clone(),
                running.exited.clone(),
            )
        })
    }

    /// The controller to send an operation to.
    fn controller(&self, action: &'static str) -> Result<Controller> {
        let shared = lock(&self.shared);
        if !shared.state.is_running() {
            return Err(wrong(shared.state, action));
        }
        shared
            .running
            .as_ref()
            .map(|running| running.controller.clone())
            .ok_or_else(|| CoreError::Unreachable("the core is not running".into()))
    }

    async fn start_instance(&self, config: EffectiveConfig) -> Result<()> {
        let facts = compat::read_facts(&config.yaml)?;
        let Some(endpoint) = facts.controller_endpoint else {
            return Err(CoreError::InvalidConfig(
                "the config names no controller endpoint (external-controller-ipc)".into(),
            ));
        };
        logging::init(facts.log_level)?;
        self.set_state(CoreState::Starting);

        let shutdown = CancellationToken::new();
        let (exited_tx, mut exited) = watch::channel(Exit::Running);
        let (handed, handle) = oneshot::channel();
        let job = CoreJob {
            yaml: config.yaml,
            cwd: self.cwd.clone(),
            shutdown: shutdown.clone(),
            #[cfg(windows)]
            pipe_sddl: self.pipe_sddl.clone(),
            handle: handed,
        };
        let on_exit: Box<dyn FnOnce() + Send> = {
            let shared = self.shared.clone();
            Box::new(move || on_unexpected_exit(&shared))
        };
        let thread = match thread::Builder::new()
            .name("clash-core".into())
            .spawn(move || run_core_thread(job, exited_tx, on_exit))
        {
            Ok(thread) => thread,
            Err(error) => {
                self.set_state(CoreState::Stopped);
                return Err(CoreError::other(error));
            }
        };

        let handle = match self.wait_handed(handle, &mut exited).await {
            Ok(handle) => handle,
            Err(error) => return Err(self.abandon(thread, &shutdown, error).await),
        };
        let controller = Controller::new(&endpoint);
        if let Err(error) = self.wait_ready(&controller, &mut exited).await {
            return Err(self.abandon(thread, &shutdown, error).await);
        }

        let info = RunningInfo {
            source: config.source,
        };
        let observer = self.spawn_observer(&controller);
        lock(&self.shared).running = Some(Running {
            info: info.clone(),
            handle,
            controller,
            exited,
            thread,
            shutdown,
            observer,
        });
        emit(&self.shared, &CoreEvent::Running(Some(info)));
        self.set_state(CoreState::Running);
        Ok(())
    }

    /// Undoes a start that did not get there: stops the core, then reports
    /// `error`.
    async fn abandon(
        &self,
        thread: JoinHandle<()>,
        shutdown: &CancellationToken,
        error: CoreError,
    ) -> CoreError {
        shutdown.cancel();
        let _ = self.join(thread).await;
        // The thread may have announced its own exit already.
        if self.state_of() != CoreState::Stopped {
            self.set_state(CoreState::Stopped);
        }
        error
    }

    /// Waits for clash-lib to hand out its hold on the core, which it does
    /// once the core runs its config, or for the core to give up, or for
    /// [`READY_TIMEOUT`] to pass.
    async fn wait_handed(
        &self,
        mut handed: oneshot::Receiver<Hold>,
        exited: &mut watch::Receiver<Exit>,
    ) -> Result<Hold> {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            tokio::select! {
                // Why the core gave up is worth more than that it did.
                biased;
                exit = exited.wait_for(|exit| !matches!(exit, Exit::Running)) => {
                    return Err(CoreError::Unreachable(reason(exit.ok().as_deref())));
                }
                handed = &mut handed => {
                    return handed.map_err(|_| {
                        CoreError::Unreachable("the core went away without handing out its hold".into())
                    });
                }
                _ = tokio::time::sleep(POLL) => {}
            }
            if Instant::now() >= deadline {
                return Err(CoreError::Timeout("the core to run its config".into()));
            }
        }
    }

    /// Waits until the controller answers, the core gives up, or
    /// [`READY_TIMEOUT`] passes.
    async fn wait_ready(
        &self,
        controller: &Controller,
        exited: &mut watch::Receiver<Exit>,
    ) -> Result<()> {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            tokio::select! {
                biased;
                exit = exited.wait_for(|exit| !matches!(exit, Exit::Running)) => {
                    return Err(CoreError::Unreachable(reason(exit.ok().as_deref())));
                }
                _ = tokio::time::sleep(POLL) => {}
                probe = tokio::time::timeout(
                    PROBE_TIMEOUT,
                    controller.get::<Version>("/version"),
                ) => match probe {
                    Ok(Ok(_)) => return Ok(()),
                    Ok(Err(CoreError::Unreachable(_))) => {}
                    Ok(Err(error)) => return Err(error),
                    Err(_) => {}
                },
            }
            if Instant::now() >= deadline {
                return Err(CoreError::Timeout("the core's controller".into()));
            }
        }
    }

    fn spawn_observer(&self, controller: &Controller) -> Observer {
        let stop = CancellationToken::new();
        let shared = self.shared.clone();
        let stopped_logs = Box::pin(stop.clone().cancelled_owned());
        let stopped_telemetry = Box::pin(stop.clone().cancelled_owned());
        let controller = controller.clone();
        let logs = logging::log_sender().subscribe();
        // The thread ends once `stop` is cancelled.
        let _ = thread::Builder::new()
            .name("clash-observer".into())
            .spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                runtime.block_on(async {
                    tokio::join!(
                        observer::run(controller, stopped_telemetry, |snapshot| {
                            emit(&shared, &CoreEvent::Telemetry(snapshot));
                        }),
                        pump_logs(logs, stopped_logs, |entry| {
                            emit(&shared, &CoreEvent::Log(entry));
                        }),
                    );
                });
            });
        Observer { stop }
    }

    async fn reload_instance(&self, config: EffectiveConfig) -> Result<()> {
        let Some((_, handle, controller, mut exited)) = self.current() else {
            return Err(wrong(self.state_of(), "reload the core"));
        };
        let facts = compat::read_facts(&config.yaml)?;
        if facts.controller_endpoint.is_none() {
            return Err(CoreError::InvalidConfig(
                "the config names no controller endpoint (external-controller-ipc)".into(),
            ));
        }
        self.set_state(CoreState::Reloading);

        // The core answers once the new config is in place, or with its
        // reason for keeping the old one.
        let outcome = tokio::time::timeout(
            RELOAD_TIMEOUT,
            handle.reload(clash_lib::Config::Str(config.yaml)),
        )
        .await;
        let result = match outcome {
            Err(_) => Err(CoreError::Timeout("the core to load the config".into())),
            Ok(result) => result.map_err(|error| CoreError::Rejected(error.to_string())),
        };
        if let Err(error) = result {
            self.set_state(CoreState::Running);
            return Err(error);
        }
        logging::init(facts.log_level)?;

        // A changed endpoint means the core restarted its controller.
        let mut readiness = Ok(());
        let controller = match facts.controller_endpoint {
            Some(endpoint) if endpoint != controller.endpoint() => {
                let controller = Controller::new(endpoint);
                readiness = self.wait_ready(&controller, &mut exited).await;
                controller
            }
            _ => controller,
        };
        let info = RunningInfo {
            source: config.source,
        };
        {
            let mut shared = lock(&self.shared);
            if let Some(running) = &mut shared.running {
                running.info = info.clone();
                running.controller = controller;
            }
        }
        emit(&self.shared, &CoreEvent::Running(Some(info)));
        self.set_state(CoreState::Running);
        // The config is running; only its controller is out of reach.
        readiness
    }

    async fn stop_instance(&self) -> Result<()> {
        let Some(running) = lock(&self.shared).running.take() else {
            return Ok(());
        };
        self.set_state(CoreState::Stopping);
        drop(running.observer);
        running.shutdown.cancel();
        let stopped = self.join(running.thread).await;
        emit(&self.shared, &CoreEvent::Running(None));
        self.set_state(CoreState::Stopped);
        stopped
    }

    /// Waits for the core's thread; `Err` when it is still running after
    /// [`STOP_TIMEOUT`].
    async fn join(&self, thread: JoinHandle<()>) -> Result<()> {
        let deadline = Instant::now() + STOP_TIMEOUT;
        while !thread.is_finished() {
            if Instant::now() >= deadline {
                return Err(CoreError::Timeout("the core to stop".into()));
            }
            tokio::time::sleep(POLL).await;
        }
        thread
            .join()
            .map_err(|_| CoreError::Other("the core panicked".into()))
    }

    /// Ask the running core to time a request through a single node.
    pub async fn delay(&self, node: &str, url: &str) -> Result<u64> {
        self.delay_with_timeout(node, url, 5000).await
    }

    pub async fn delay_with_timeout(&self, node: &str, url: &str, timeout_ms: u16) -> Result<u64> {
        let path = format!(
            "/proxies/{}/delay?timeout={timeout_ms}&url={}",
            path_segment(node),
            path_segment(url)
        );
        self.control("test proxy delay", move |controller| {
            Box::pin(async move {
                let reply = controller.get::<serde_json::Value>(&path).await?;
                reply["delay"]
                    .as_u64()
                    .ok_or_else(|| CoreError::other("没有延迟结果"))
            })
        })
        .await
    }

    pub(crate) async fn control<T: Send + 'static>(
        &self,
        action: &'static str,
        operation: impl FnOnce(Controller) -> BoxFuture<'static, Result<T>>,
    ) -> Result<T> {
        let controller = self.controller(action)?;
        tokio::time::timeout(REQUEST_TIMEOUT, operation(controller))
            .await
            .map_err(|_| CoreError::Timeout(action.into()))?
    }
}

impl Drop for InProcessCore {
    fn drop(&mut self) {
        let Some(running) = lock(&self.shared).running.take() else {
            return;
        };
        running.observer.stop.cancel();
        running.shutdown.cancel();
        // clash-lib's shutdown is quick unless something it waits on hangs.
        let deadline = Instant::now() + STOP_TIMEOUT;
        while !running.thread.is_finished() && Instant::now() < deadline {
            thread::sleep(POLL);
        }
    }
}

/// What the thread running the core is given.
struct CoreJob {
    yaml: String,
    cwd: String,
    shutdown: CancellationToken,
    #[cfg(windows)]
    pipe_sddl: Option<String>,
    /// Carries clash-lib's hold back once the core runs its config.
    handle: oneshot::Sender<Hold>,
}

/// Runs the core until it is asked to stop, then tells `exited` and calls
/// `on_exit` — also when the core panics.
fn run_core_thread(job: CoreJob, exited: watch::Sender<Exit>, on_exit: Box<dyn FnOnce() + Send>) {
    struct AtExit {
        exited: Option<watch::Sender<Exit>>,
        on_exit: Option<Box<dyn FnOnce() + Send>>,
        reported: bool,
    }

    impl Drop for AtExit {
        fn drop(&mut self) {
            // A panic unwinds past the report below: say what can be said.
            if !self.reported
                && let Some(exited) = self.exited.take()
            {
                let _ = exited.send(Exit::Crashed);
            }
            if let Some(on_exit) = self.on_exit.take() {
                on_exit();
            }
        }
    }

    let mut at_exit = AtExit {
        exited: Some(exited),
        on_exit: Some(on_exit),
        reported: false,
    };
    let exit = match catch_unwind(AssertUnwindSafe(|| run_core(job))) {
        Ok(Ok(())) => Exit::Stopped(Ok(())),
        Ok(Err(error)) => Exit::Stopped(Err(error)),
        Err(_) => Exit::Crashed,
    };
    if let Some(exited) = at_exit.exited.take() {
        at_exit.reported = exited.send(exit).is_ok();
    }
}

fn run_core(job: CoreJob) -> Result<(), String> {
    let config = clash_lib::Config::Str(job.yaml)
        .try_parse()
        .map_err(|error| error.to_string())?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .thread_name("clash-core")
        .enable_all()
        .build()
        .map_err(|error| format!("cannot build the core's runtime: {error}"))?;
    let overrides = clash_lib::StartupOverrides {
        controller_ipc: None,
        compatibility: false,
        standalone: false,
        launch_dir: None,
        #[cfg(windows)]
        controller_pipe_sddl: job.pipe_sddl.clone(),
    };
    let result = runtime.block_on(clash_lib::start_with_handle(
        config,
        job.cwd,
        None,
        logging::log_sender(),
        job.shutdown,
        overrides,
        job.handle,
    ));
    runtime.shutdown_timeout(Duration::from_secs(1));
    result.map_err(|error| error.to_string())
}

/// Carries the core's log lines to the subscribers until `stopped` resolves.
async fn pump_logs<S, E>(
    mut logs: broadcast::Receiver<clash_lib::LogEvent>,
    mut stopped: S,
    mut emit: E,
) where
    S: Future<Output = ()> + Unpin,
    E: FnMut(LogEntry),
{
    loop {
        tokio::select! {
            _ = &mut stopped => return,
            event = logs.recv() => match event {
                Ok(event) => emit(logging::log_entry(event)),
                // A slow reader missed some lines; the next ones still come.
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return,
            },
        }
    }
}

/// The core went away and nobody asked for that: the UI has to hear.
fn on_unexpected_exit(shared: &Mutex<Shared>) {
    {
        let mut shared = lock(shared);
        if shared.state == CoreState::Stopping {
            return;
        }
        shared.state = CoreState::Stopped;
        shared.running = None;
    }
    emit(shared, &CoreEvent::Running(None));
    emit(shared, &CoreEvent::State(CoreState::Stopped));
}

#[derive(Deserialize)]
struct Configs {
    #[serde(default)]
    mode: Mode,
}

#[derive(Deserialize)]
struct Proxies {
    proxies: HashMap<String, ProxyEntry>,
}

#[derive(Deserialize)]
struct RawRule {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    payload: String,
    #[serde(default)]
    proxy: String,
}

#[derive(Deserialize)]
struct Rules {
    rules: Vec<RawRule>,
}

/// `text` as one URL path segment: everything but ASCII letters and digits is
/// percent-encoded.
pub(crate) fn path_segment(text: &str) -> String {
    text.bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() {
                (byte as char).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

impl CoreController for InProcessCore {
    fn state(&self) -> CoreState {
        self.state_of()
    }

    fn running(&self) -> Option<RunningInfo> {
        lock(&self.shared)
            .running
            .as_ref()
            .map(|running| running.info.clone())
    }

    fn subscribe(&self, sink: EventSink) -> Subscription {
        let id = NEXT_SINK_ID.fetch_add(1, Ordering::Relaxed);
        lock(&self.shared).sinks.push((id, sink.clone()));
        // Read after registering: what the sink is told is never older than
        // what it may already have heard.
        let (state, running) = {
            let shared = lock(&self.shared);
            (
                shared.state,
                shared.running.as_ref().map(|running| running.info.clone()),
            )
        };
        sink(&CoreEvent::State(state));
        if let Some(info) = running {
            sink(&CoreEvent::Running(Some(info)));
        }

        let shared = Arc::downgrade(&self.shared);
        Subscription::new(move || {
            if let Some(shared) = shared.upgrade() {
                lock(&shared).sinks.retain(|(sink, _)| *sink != id);
            }
        })
    }

    fn start(&self, config: EffectiveConfig) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let _one_at_a_time = self.changing.lock().await;
            if self.state_of() != CoreState::Stopped {
                return Err(wrong(self.state_of(), "start the core"));
            }
            self.start_instance(config).await
        })
    }

    fn reload(&self, config: EffectiveConfig) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let _one_at_a_time = self.changing.lock().await;
            if !self.state_of().is_running() {
                return Err(wrong(self.state_of(), "reload the core"));
            }
            self.reload_instance(config).await
        })
    }

    fn stop(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let _one_at_a_time = self.changing.lock().await;
            self.stop_instance().await
        })
    }

    fn version(&self) -> BoxFuture<'_, Result<String>> {
        Box::pin(self.control("read the version", |controller| {
            Box::pin(async move {
                controller
                    .get::<Version>("/version")
                    .await
                    .map(|version| version.version)
            })
        }))
    }

    fn mode(&self) -> BoxFuture<'_, Result<Mode>> {
        Box::pin(self.control("read the mode", |controller| {
            Box::pin(async move { controller.get::<Configs>("/configs").await.map(|c| c.mode) })
        }))
    }

    fn set_mode(&self, mode: Mode) -> BoxFuture<'_, Result<()>> {
        Box::pin(self.control("set the mode", move |controller| {
            Box::pin(async move {
                controller
                    .send(
                        Method::PATCH,
                        "/configs",
                        Some(json!({ "mode": mode }).to_string()),
                        StatusCode::ACCEPTED,
                    )
                    .await
            })
        }))
    }

    fn proxies(&self) -> BoxFuture<'_, Result<Vec<ProxyEntry>>> {
        Box::pin(self.control("list the proxies", |controller| {
            Box::pin(async move {
                let mut proxies: Vec<_> = controller
                    .get::<Proxies>("/proxies")
                    .await?
                    .proxies
                    .into_values()
                    .collect();
                proxies.sort_by(|a, b| a.name.cmp(&b.name));
                Ok(proxies)
            })
        }))
    }

    fn select(&self, group: &str, proxy: &str) -> BoxFuture<'_, Result<()>> {
        let group = path_segment(group);
        let body = json!({ "name": proxy }).to_string();
        Box::pin(self.control("select a proxy", move |controller| {
            Box::pin(async move {
                controller
                    .send(
                        Method::PUT,
                        &format!("/proxies/{group}"),
                        Some(body),
                        StatusCode::ACCEPTED,
                    )
                    .await
            })
        }))
    }

    fn connections(&self) -> BoxFuture<'_, Result<ConnectionsSnapshot>> {
        Box::pin(self.control("list the connections", |controller| {
            Box::pin(async move {
                let message = controller.get::<serde_json::Value>("/connections").await?;
                observer::connections(&message)
                    .ok_or_else(|| CoreError::Other("the core sent no connection snapshot".into()))
            })
        }))
    }

    fn close_connection(&self, id: &str) -> BoxFuture<'_, Result<()>> {
        let id = path_segment(id);
        Box::pin(self.control("close a connection", |controller| {
            Box::pin(async move {
                controller
                    .send(
                        Method::DELETE,
                        &format!("/connections/{id}"),
                        None,
                        StatusCode::OK,
                    )
                    .await
            })
        }))
    }

    fn close_all_connections(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(self.control("close the connections", |controller| {
            Box::pin(async move {
                controller
                    .send(Method::DELETE, "/connections", None, StatusCode::OK)
                    .await
            })
        }))
    }

    fn rules(&self) -> BoxFuture<'_, Result<Vec<RuleInfo>>> {
        Box::pin(self.control("list the rules", |controller| {
            Box::pin(async move {
                Ok(controller
                    .get::<Rules>("/rules")
                    .await?
                    .rules
                    .into_iter()
                    .map(|rule| RuleInfo {
                        kind: rule.kind,
                        payload: rule.payload,
                        proxy: rule.proxy,
                    })
                    .collect())
            })
        }))
    }
}
