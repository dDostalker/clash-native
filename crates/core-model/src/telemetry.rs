//! What the core reports about itself: log lines, traffic, connections, proxies
//! and rules.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warning,
    Error,
    Silent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    pub level: LogLevel,
    pub payload: String,
}

/// Bytes per second, and since the core started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Traffic {
    pub up: u64,
    pub down: u64,
    pub upload_total: u64,
    pub download_total: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connection {
    pub id: String,
    /// `tcp` or `udp`.
    pub network: String,
    /// Where the connection came from.
    pub source: String,
    pub source_port: u16,
    /// The target's name, or its address when none was given.
    pub host: String,
    /// The target's address, as the core resolved it; empty when unknown.
    pub destination_ip: String,
    pub destination_port: u16,
    /// The kind of listener the connection came in on, e.g. `http`, `socks5`
    /// or `tun`.
    pub inbound: String,
    /// The proxies the connection goes through, innermost last.
    pub chain: Vec<String>,
    pub rule: String,
    pub rule_payload: String,
    pub upload_total: u64,
    pub download_total: u64,
    /// When the connection opened, in milliseconds since the Unix epoch.
    pub start: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionsSnapshot {
    pub connections: Vec<Connection>,
    pub upload_total: u64,
    pub download_total: u64,
    /// The memory the core holds, in bytes.
    pub memory: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetrySnapshot {
    pub traffic: Traffic,
    pub connections: ConnectionsSnapshot,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelaySample {
    /// When the node was last tested, as the core reports it.
    #[serde(default)]
    pub time: Option<String>,
    /// The delay in milliseconds; `0` when the test failed.
    pub delay: Option<u32>,
}

/// A proxy node or group as the core lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyEntry {
    pub name: String,
    /// The core's name for the kind, e.g. `Shadowsocks`, `Selector` or `URLTest`.
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub udp: Option<bool>,
    /// The member in use, for groups that have one.
    #[serde(default)]
    pub now: Option<String>,
    /// The members, for groups.
    #[serde(default)]
    pub all: Vec<String>,
    #[serde(default)]
    pub history: Vec<DelaySample>,
    #[serde(default)]
    pub hidden: bool,
}

impl ProxyEntry {
    /// The latest test result, `Some(0)` when that test failed.
    pub fn last_delay(&self) -> Option<u32> {
        self.history.last().and_then(|sample| sample.delay)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleInfo {
    /// The rule type, e.g. `DomainSuffix`.
    pub kind: String,
    pub payload: String,
    /// What matching traffic is sent to.
    pub proxy: String,
}
