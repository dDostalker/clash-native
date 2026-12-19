//! The contract between the UI and a core, whichever process it lives in.

use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};

use serde::{Deserialize, Serialize};

use crate::{
    config::{EffectiveConfig, Mode, ProfileRef},
    error::Result,
    telemetry::{ConnectionsSnapshot, LogEntry, ProxyEntry, RuleInfo, TelemetrySnapshot},
};

/// The core's lifecycle. `start` goes `Stopped → Starting → Running`, `reload`
/// goes `Running → Reloading → Running`, `stop` goes `Running → Stopping →
/// Stopped`. A failed start or reload returns to where it began, with the
/// previous config running after a failed reload.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoreState {
    #[default]
    Stopped,
    Starting,
    Running,
    Reloading,
    Stopping,
}

impl CoreState {
    /// Whether the core is serving traffic on some config.
    pub fn is_running(self) -> bool {
        matches!(self, CoreState::Running | CoreState::Reloading)
    }
}

/// What the core is running.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningInfo {
    pub source: ProfileRef,
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CoreEvent {
    State(CoreState),
    /// The config in use changed; `None` once the core has stopped.
    Running(Option<RunningInfo>),
    Log(LogEntry),
    Telemetry(TelemetrySnapshot),
}

/// Receives [`CoreEvent`]s. Called synchronously on the core's threads, so it
/// must return at once.
pub type EventSink = Arc<dyn Fn(&CoreEvent) + Send + Sync>;

/// Unsubscribes its sink when dropped.
pub struct Subscription(Mutex<Option<Box<dyn FnOnce() + Send>>>);

impl Subscription {
    pub fn new(unsubscribe: impl FnOnce() + Send + 'static) -> Self {
        Self(Mutex::new(Some(Box::new(unsubscribe))))
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(unsubscribe) = self.0.lock().unwrap_or_else(|e| e.into_inner()).take() {
            unsubscribe();
        }
    }
}

impl std::fmt::Debug for Subscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Subscription")
    }
}

/// A core the UI can drive. Methods that need a running core fail with
/// [`crate::CoreError::WrongState`] otherwise.
///
/// Futures are boxed so the trait can be used as `dyn CoreController`, which
/// lets the UI switch between an in-process and a remote core at run time.
pub trait CoreController: Send + Sync {
    fn state(&self) -> CoreState;

    fn running(&self) -> Option<RunningInfo>;

    /// Have `sink` receive events from now on. It is told the current state at
    /// once, so a late subscriber is never behind.
    fn subscribe(&self, sink: EventSink) -> Subscription;

    /// Start a stopped core on `config`.
    fn start(&self, config: EffectiveConfig) -> BoxFuture<'_, Result<()>>;

    /// Replace the running config. The previous one keeps serving until the
    /// new one is up; on `Err` it keeps running.
    fn reload(&self, config: EffectiveConfig) -> BoxFuture<'_, Result<()>>;

    /// Stop the core, dropping its connections and releasing its ports and
    /// TUN device.
    fn stop(&self) -> BoxFuture<'_, Result<()>>;

    /// The core's version string.
    fn version(&self) -> BoxFuture<'_, Result<String>>;

    fn mode(&self) -> BoxFuture<'_, Result<Mode>>;

    fn set_mode(&self, mode: Mode) -> BoxFuture<'_, Result<()>>;

    /// Every proxy node and group, in no particular order.
    fn proxies(&self) -> BoxFuture<'_, Result<Vec<ProxyEntry>>>;

    /// Choose the member `proxy` of the selector group `group`.
    fn select(&self, group: &str, proxy: &str) -> BoxFuture<'_, Result<()>>;

    fn connections(&self) -> BoxFuture<'_, Result<ConnectionsSnapshot>>;

    /// Close one connection. Fails when the id is not one the core issued.
    fn close_connection(&self, id: &str) -> BoxFuture<'_, Result<()>>;

    fn close_all_connections(&self) -> BoxFuture<'_, Result<()>>;

    fn rules(&self) -> BoxFuture<'_, Result<Vec<RuleInfo>>>;
}
