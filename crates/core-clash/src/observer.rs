//! Watches what the core has open and turns it into telemetry: the totals,
//! the rates and the connections, once a second.

use std::{
    future::Future,
    time::{Duration, Instant},
};

use core_model::{Connection, ConnectionsSnapshot, TelemetrySnapshot, Traffic};
use serde_json::Value;

use crate::controller::Controller;

/// How long to let a stream open before trying again.
const OPEN_TIMEOUT: Duration = Duration::from_secs(5);
const RECONNECT_DELAY: Duration = Duration::from_secs(1);

/// Streams telemetry into `emit` until `stopped` resolves. A stream that ends
/// is reopened: the core closes it while it swaps configs.
pub async fn run<S, E>(controller: Controller, mut stopped: S, mut emit: E)
where
    S: Future<Output = ()> + Unpin,
    E: FnMut(TelemetrySnapshot),
{
    let mut rates = Rates::default();
    loop {
        let stream = tokio::select! {
            _ = &mut stopped => return,
            stream = tokio::time::timeout(
                OPEN_TIMEOUT,
                controller.stream("/ws/connections?interval=1"),
            ) => match stream {
                Ok(Ok(stream)) => stream,
                _ => {
                    pause(&mut stopped).await;
                    continue;
                }
            },
        };
        let mut stream = stream;
        loop {
            tokio::select! {
                _ = &mut stopped => return,
                message = stream.next() => match message {
                    Some(message) => {
                        if let Some(snapshot) = telemetry(message, &mut rates) {
                            emit(snapshot);
                        }
                    }
                    None => break,
                },
            }
        }
        pause(&mut stopped).await;
    }
}

async fn pause<S: Future<Output = ()> + Unpin>(stopped: &mut S) {
    tokio::select! {
        _ = &mut *stopped => {},
        _ = tokio::time::sleep(RECONNECT_DELAY) => {},
    }
}

/// The connections and totals of one snapshot the core sent.
pub fn connections(message: &Value) -> Option<ConnectionsSnapshot> {
    Some(ConnectionsSnapshot {
        upload_total: message.get("uploadTotal")?.as_u64()?,
        download_total: message.get("downloadTotal")?.as_u64()?,
        memory: message.get("memory")?.as_u64()?,
        connections: message
            .get("connections")?
            .as_array()?
            .iter()
            .filter_map(connection)
            .collect(),
    })
}

fn telemetry(message: Value, rates: &mut Rates) -> Option<TelemetrySnapshot> {
    let connections = connections(&message)?;
    let (up, down) = rates.measure(connections.upload_total, connections.download_total);
    Some(TelemetrySnapshot {
        traffic: Traffic {
            up,
            down,
            upload_total: connections.upload_total,
            download_total: connections.download_total,
        },
        connections,
    })
}

#[derive(Default)]
struct Rates {
    last: Option<(Instant, u64, u64)>,
}

impl Rates {
    fn measure(&mut self, upload: u64, download: u64) -> (u64, u64) {
        let now = Instant::now();
        let rates = match self.last {
            // Totals that went back mean the core started counting over:
            // there is no rate to take from that.
            Some((at, up, down)) if upload >= up && download >= down => {
                let seconds = now.duration_since(at).as_secs_f64().max(f64::EPSILON);
                (
                    ((upload - up) as f64 / seconds) as u64,
                    ((download - down) as f64 / seconds) as u64,
                )
            }
            _ => (0, 0),
        };
        self.last = Some((now, upload, download));
        rates
    }
}

/// Reads one connection record. The core writes the target's details under
/// `metadata`, with Clash's names for them.
fn connection(value: &Value) -> Option<Connection> {
    let metadata = value.get("metadata");
    let text = |key: &str| {
        metadata
            .and_then(|metadata| metadata.get(key))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let port = |key: &str| {
        metadata
            .and_then(|metadata| metadata.get(key))
            .and_then(Value::as_u64)
            .and_then(|port| u16::try_from(port).ok())
            .unwrap_or_default()
    };
    let words = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_array)
            .map(|words| {
                words
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    Some(Connection {
        id: value.get("id")?.as_str()?.to_owned(),
        network: text("network").unwrap_or_default().to_ascii_lowercase(),
        source: text("sourceIP").unwrap_or_default(),
        source_port: port("sourcePort"),
        host: text("host").unwrap_or_default(),
        // The core names the target's network in brackets: `203.0.113.7(AS64500)`.
        destination_ip: text("destinationIP")
            .map(|ip| ip.split('(').next().unwrap_or_default().trim().to_owned())
            .unwrap_or_default(),
        destination_port: port("destinationPort"),
        // The core writes the listener's kind as a word: `HttpConnect`, `Tun`.
        inbound: text("type").map(|kind| kebab(&kind)).unwrap_or_default(),
        chain: words("chains"),
        rule: text_at(value, "rule"),
        rule_payload: text_at(value, "rulePayload"),
        upload_total: value
            .get("upload")
            .and_then(Value::as_u64)
            .unwrap_or_default(),
        download_total: value
            .get("download")
            .and_then(Value::as_u64)
            .unwrap_or_default(),
        start: value
            .get("start")
            .and_then(Value::as_str)
            .and_then(|start| chrono::DateTime::parse_from_rfc3339(start).ok())
            .map(|start| start.timestamp_millis().max(0) as u64)
            .unwrap_or_default(),
    })
}

fn text_at(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn kebab(name: &str) -> String {
    let mut words = String::with_capacity(name.len() + 4);
    for (index, letter) in name.chars().enumerate() {
        if letter.is_ascii_uppercase() {
            if index > 0 {
                words.push('-');
            }
            words.push(letter.to_ascii_lowercase());
        } else {
            words.push(letter);
        }
    }
    words
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// What the core sends, with the names it uses.
    fn sample(upload: u64, download: u64, metadata: serde_json::Value) -> Value {
        json!({
            "uploadTotal": upload,
            "downloadTotal": download,
            "memory": 4096,
            "connections": [{
                "id": "6d1f3c2a-0000-4000-8000-000000000001",
                "metadata": metadata,
                "upload": 100,
                "download": 900,
                "start": "2026-12-19T02:00:00.500000Z",
                "chains": ["DIRECT"],
                "rule": "DomainSuffix",
                "rulePayload": "com"
            }]
        })
    }

    #[test]
    fn a_connection_to_a_name_is_read_from_the_core_record() {
        let message = sample(
            100,
            900,
            json!({
                "network": "TCP",
                "type": "HttpConnect",
                "sourceIP": "127.0.0.1",
                "sourcePort": 51000,
                "destinationIP": "203.0.113.7(AS64500 Example Telecom)",
                "destinationPort": 443,
                "host": "example.com"
            }),
        );
        let snapshot = connections(&message).expect("a snapshot");
        assert_eq!(snapshot.upload_total, 100);
        assert_eq!(snapshot.download_total, 900);
        assert_eq!(snapshot.memory, 4096);
        let connection = &snapshot.connections[0];
        assert_eq!(connection.id, "6d1f3c2a-0000-4000-8000-000000000001");
        assert_eq!(connection.network, "tcp");
        assert_eq!(connection.source, "127.0.0.1");
        assert_eq!(connection.source_port, 51000);
        assert_eq!(connection.host, "example.com");
        assert_eq!(connection.destination_ip, "203.0.113.7");
        assert_eq!(connection.destination_port, 443);
        assert_eq!(connection.inbound, "http-connect");
        assert_eq!(connection.chain, ["DIRECT"]);
        assert_eq!(connection.rule, "DomainSuffix");
        assert_eq!(connection.rule_payload, "com");
        assert_eq!(connection.upload_total, 100);
        assert_eq!(connection.download_total, 900);
        // 2026-12-19T02:00:00.500Z
        assert_eq!(connection.start, 1_797_645_600_500);
    }

    #[test]
    fn a_connection_to_an_address_is_shown_by_its_address() {
        let message = sample(
            0,
            0,
            json!({
                "network": "TCP",
                "type": "Http",
                "sourceIP": "127.0.0.1",
                "sourcePort": 51001,
                "destinationIP": "127.0.0.1",
                "destinationPort": 8080,
                "host": "127.0.0.1"
            }),
        );
        let connection = &connections(&message).expect("a snapshot").connections[0];
        assert_eq!(connection.host, "127.0.0.1");
        assert_eq!(connection.destination_ip, "127.0.0.1");
        assert_eq!(connection.destination_port, 8080);
        assert_eq!(connection.inbound, "http");
    }

    #[test]
    fn rates_are_per_second_and_reset_when_the_core_counts_over() {
        let mut rates = Rates::default();
        assert_eq!(rates.measure(0, 0), (0, 0), "nothing to compare with yet");

        // Pretend two seconds passed.
        rates.last = Some((Instant::now() - Duration::from_secs(2), 1000, 5000));
        let (up, down) = rates.measure(3000, 9000);
        // A few microseconds more than two seconds have really passed.
        assert!((1000 - up) <= 2, "up: {up}");
        assert!((2000 - down) <= 4, "down: {down}");

        rates.last = Some((Instant::now(), 9000, 9000));
        assert_eq!(rates.measure(10, 20), (0, 0), "the totals went back");
    }

    #[test]
    fn a_message_that_is_not_a_snapshot_is_skipped() {
        let mut rates = Rates::default();
        assert!(telemetry(json!({"up": 1}), &mut rates).is_none());
        assert!(telemetry(json!({}), &mut rates).is_none());
    }

    #[test]
    fn the_listener_kinds_are_written_as_words() {
        assert_eq!(kebab("Http"), "http");
        assert_eq!(kebab("HttpConnect"), "http-connect");
        assert_eq!(kebab("Socks5"), "socks5");
        assert_eq!(kebab("Tun"), "tun");
    }
}
