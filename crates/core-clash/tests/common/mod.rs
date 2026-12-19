//! What the integration tests share: a core config out of the real pipeline,
//! a local origin to proxy to, and ways to ask the core for traffic.
#![allow(dead_code)]

use std::{
    io::{ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use core_model::{CoreController, EffectiveConfig, LogLevel, ProfileRef};
use profile_engine::{CoreSettings, OverrideSet, build};

/// Proxies that need no server: the group is built on `DIRECT`.
pub const PROXIES: &str =
    "proxies: []\nproxy-groups:\n  - {name: PROXY, type: select, proxies: [DIRECT]}\n";

pub const RULES: &[&str] = &["IP-CIDR,127.0.0.1/32,DIRECT,no-resolve", "MATCH,PROXY"];

static ENDPOINT_ID: AtomicU64 = AtomicU64::new(0);

/// A controller endpoint no other core in this process uses.
pub fn endpoint() -> String {
    let id = ENDPOINT_ID.fetch_add(1, Ordering::Relaxed);
    if cfg!(windows) {
        format!(r"\\.\pipe\clash-native-test-{}-{id}", std::process::id())
    } else {
        format!("/tmp/clash-native-test-{}-{id}.sock", std::process::id())
    }
}

/// A port nothing is listening on right now.
pub fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.local_addr().expect("address").port()
}

/// A local HTTP origin: it answers `hi` to whatever it is asked, `hold`
/// after it was asked. The wait ends once the client is gone, so a request
/// it is holding keeps its connection open only as long as the client does.
pub fn origin(hold: Duration) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("address").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("accepted");
            let mut request = [0; 4096];
            let _ = stream.read(&mut request);
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_millis(20)));
                let until = Instant::now() + hold;
                while Instant::now() < until {
                    // Looking without taking tells whether the client is
                    // still there; the time to answer has not come yet.
                    match stream.peek(&mut [0]) {
                        Ok(0) => return,
                        Ok(_) => std::thread::sleep(Duration::from_millis(20)),
                        Err(error)
                            if matches!(
                                error.kind(),
                                ErrorKind::WouldBlock | ErrorKind::TimedOut
                            ) => {}
                        Err(_) => return,
                    }
                }
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi",
                );
            });
        }
    });
    port
}

/// `GET /` from `origin_port` through the proxy on `proxy_port`, read for at
/// most `timeout`.
pub fn fetch(proxy_port: u16, origin_port: u16, timeout: Duration) -> std::io::Result<String> {
    let mut stream = TcpStream::connect(("127.0.0.1", proxy_port))?;
    stream.set_read_timeout(Some(timeout))?;
    write!(
        stream,
        "GET http://127.0.0.1:{origin_port}/ HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\nConnection: close\r\n\r\n"
    )?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    Ok(response)
}

/// The same, in a thread of its own; the channel gets what was read.
pub fn fetch_in_background(
    proxy_port: u16,
    origin_port: u16,
) -> mpsc::Receiver<std::io::Result<String>> {
    let (done, answer) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(fetch(proxy_port, origin_port, Duration::from_secs(60)));
    });
    answer
}

/// `GET /` from `origin_port` through the proxy on `proxy_port`; panics when
/// that does not answer.
pub fn fetch_via_proxy(proxy_port: u16, origin_port: u16) -> String {
    fetch(proxy_port, origin_port, Duration::from_secs(10)).expect("the proxy answered")
}

/// Whether the connection a fetch thread asked through is closed, no answer
/// having come through. Panics when the thread is still waiting after `wait`:
/// nothing closed the connection.
pub fn closed(receiver: &mpsc::Receiver<std::io::Result<String>>, wait: Duration) -> bool {
    match receiver.recv_timeout(wait) {
        Ok(answer) => !answer.unwrap_or_default().contains("200 OK"),
        Err(still_waiting) => panic!("the connection was not closed: {still_waiting}"),
    }
}

/// A request that `origin_port` holds, asked through the proxy, waited for
/// until the core reports the connection, the way the app's connection list
/// would show it. The channel gets what was read once the connection ends.
pub async fn hold_a_connection(
    core: &impl CoreController,
    proxy_port: u16,
    held_origin_port: u16,
) -> mpsc::Receiver<std::io::Result<String>> {
    let started = Instant::now();
    // What an earlier round left may still be on its way out.
    while reported(core).await != 0 {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the core still reports a connection"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let held = fetch_in_background(proxy_port, held_origin_port);
    while reported(core).await == 0 {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the core does not report the connection"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    held
}

/// How many connections the core reports.
async fn reported(core: &impl CoreController) -> usize {
    core.connections()
        .await
        .expect("connections")
        .connections
        .len()
}

pub fn profile(name: &str) -> ProfileRef {
    ProfileRef {
        id: name.into(),
        name: name.into(),
    }
}

/// A config as the app would build it for a profile with these proxies and
/// rules, served on `proxy_port` and driven through `ipc`.
pub fn config(
    name: &str,
    proxy_port: u16,
    ipc: &str,
    proxies: &str,
    rules: &[&str],
) -> EffectiveConfig {
    let rules: String = rules.iter().map(|rule| format!("  - '{rule}'\n")).collect();
    build(&profile_engine::Input {
        profile: &profile(name),
        raw_yaml: &format!("{proxies}rules:\n{rules}"),
        global: &OverrideSet::default(),
        profile_overrides: &OverrideSet::default(),
        settings: &CoreSettings {
            mixed_port: Some(proxy_port),
            controller_ipc: ipc.into(),
            log_level: LogLevel::Debug,
            ..CoreSettings::default()
        },
    })
    .expect("the config builds")
}

/// The memory this process holds, in bytes.
pub fn resident_memory() -> Option<u64> {
    memory_stats::memory_stats().map(|memory| memory.physical_mem as u64)
}

/// What the process has committed and not released, heaps and stacks: code
/// pages are not part of it.
pub fn committed_memory() -> Option<u64> {
    memory_stats::memory_stats().map(|memory| memory.virtual_mem as u64)
}
