//! The core's log lines reach this process without a socket. The core logs
//! through `tracing`; one subscriber per process forwards what passes its
//! filter to the sender [`log_sender`] hands out.

use std::sync::{LazyLock, OnceLock};

use clash_lib::EventCollector;
use core_model::{CoreError, LogEntry, LogLevel, Result};
use tokio::sync::broadcast;
use tracing_subscriber::{EnvFilter, layer::SubscriberExt, reload};

/// How many lines may wait for a slow reader before it misses some.
const CAPACITY: usize = 1024;

static SENDER: LazyLock<broadcast::Sender<clash_lib::LogEvent>> =
    LazyLock::new(|| broadcast::channel(CAPACITY).0);

enum Installed {
    Filter(reload::Handle<EnvFilter, tracing_subscriber::Registry>),
    Failed(String),
}

static INSTALLED: OnceLock<Installed> = OnceLock::new();

/// Have the core's lines at `level` and above reach [`log_sender`]. The first
/// call installs the process's `tracing` subscriber; later calls only move
/// the level.
pub fn init(level: LogLevel) -> Result<()> {
    match INSTALLED.get_or_init(install) {
        Installed::Filter(handle) => handle.reload(filter(level)?).map_err(CoreError::other),
        Installed::Failed(reason) => Err(CoreError::other(reason.clone())),
    }
}

fn install() -> Installed {
    let (layer, handle) = reload::Layer::new(match filter(LogLevel::Info) {
        Ok(filter) => filter,
        Err(error) => return Installed::Failed(error.to_string()),
    });
    let subscriber = tracing_subscriber::registry()
        .with(layer)
        .with(EventCollector::new(vec![SENDER.clone()]));
    // Dependencies that log through `log` reach tracing by this bridge. It is
    // set here rather than by `try_init`, which cannot tell that it is done.
    let _ = tracing_log::LogTracer::builder().init();
    match tracing::subscriber::set_global_default(subscriber) {
        Ok(()) => Installed::Filter(handle),
        Err(error) => Installed::Failed(format!("cannot install the log subscriber: {error}")),
    }
}

fn filter(level: LogLevel) -> Result<EnvFilter> {
    EnvFilter::try_new(format!("warn,clash={}", level_name(level))).map_err(CoreError::other)
}

fn level_name(level: LogLevel) -> &'static str {
    match level {
        LogLevel::Trace => "trace",
        LogLevel::Debug => "debug",
        LogLevel::Info => "info",
        LogLevel::Warning => "warn",
        LogLevel::Error => "error",
        LogLevel::Silent => "off",
    }
}

/// The channel the core's lines arrive on.
pub fn log_sender() -> broadcast::Sender<clash_lib::LogEvent> {
    SENDER.clone()
}

pub fn log_entry(event: clash_lib::LogEvent) -> LogEntry {
    let level = match event.level {
        clash_lib::LogLevel::Trace => LogLevel::Trace,
        clash_lib::LogLevel::Debug => LogLevel::Debug,
        clash_lib::LogLevel::Info => LogLevel::Info,
        clash_lib::LogLevel::Warning => LogLevel::Warning,
        clash_lib::LogLevel::Error => LogLevel::Error,
        clash_lib::LogLevel::Silent => LogLevel::Silent,
    };
    LogEntry {
        level,
        payload: event.msg,
    }
}
