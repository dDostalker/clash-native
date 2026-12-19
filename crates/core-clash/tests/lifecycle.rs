//! The core, running for real through [`InProcessCore`], with clash-lib
//! linked in: started, asked for traffic, reloaded, watched and stopped.
//!
//! Every config here comes out of `profile_engine::build`, as the app's will.

mod common;

use std::{
    net::TcpStream,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use common::{
    PROXIES, RULES, config, endpoint, fetch_in_background, fetch_via_proxy, free_port, origin,
};
use core_clash::{CoreValidator, InProcessCore, SocketProtector, set_socket_protector};
use core_model::{
    CoreController, CoreError, CoreEvent, CoreState, Mode, ProxyEntry, RuleInfo, RunningInfo,
};
use profile_engine::{ConfigValidator, CoreSettings, OverrideSet, build};

type Events = Arc<Mutex<Vec<CoreEvent>>>;

fn info(name: &str) -> RunningInfo {
    RunningInfo {
        source: common::profile(name),
    }
}

fn subscribe(core: &InProcessCore) -> (Events, core_model::Subscription) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let subscription = core.subscribe(Arc::new(move |event| {
        sink.lock().unwrap().push(event.clone())
    }));
    (events, subscription)
}

/// Waits until an event of `events` satisfies `matches`, and says how long.
async fn wait_for(events: &Events, mut matches: impl FnMut(&CoreEvent) -> bool) -> Duration {
    let started = Instant::now();
    loop {
        if events.lock().unwrap().iter().any(&mut matches) {
            return started.elapsed();
        }
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "no such event in 15s; got {:#?}",
            events.lock().unwrap()
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// The states the core went through. Subscribing reports the state it is in
/// at once, so the first one is where the core was.
fn states(events: &Events) -> Vec<CoreState> {
    events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match event {
            CoreEvent::State(state) => Some(*state),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn the_core_starts_serves_and_stops() {
    let dir = tempfile::tempdir().expect("dir");
    let core = InProcessCore::new(dir.path());
    let proxy_port = free_port();
    let origin_port = origin(Duration::ZERO);
    let (events, _tap) = subscribe(&core);

    core.start(config("A", proxy_port, &endpoint(), PROXIES, RULES))
        .await
        .expect("start");

    assert_eq!(core.state(), CoreState::Running);
    assert_eq!(core.running(), Some(info("A")));
    assert!(!core.version().await.expect("version").is_empty());
    assert!(
        fetch_via_proxy(proxy_port, origin_port).starts_with("HTTP/1.1 200"),
        "the core did not proxy the request"
    );

    core.set_mode(Mode::Global).await.expect("set the mode");
    assert_eq!(core.mode().await.expect("mode"), Mode::Global);

    let proxies = core.proxies().await.expect("proxies");
    for name in ["DIRECT", "PROXY"] {
        assert!(
            proxies.iter().any(|proxy: &ProxyEntry| proxy.name == name),
            "no {name} in {proxies:?}"
        );
    }
    let rules = core.rules().await.expect("rules");
    assert_eq!(
        rules.last(),
        Some(&RuleInfo {
            kind: "Match".into(),
            payload: "".into(),
            proxy: "PROXY".into(),
        }),
        "{rules:?}"
    );

    core.stop().await.expect("stop");
    assert_eq!(core.state(), CoreState::Stopped);
    assert!(core.running().is_none());
    assert!(
        TcpStream::connect(("127.0.0.1", proxy_port)).is_err(),
        "the port is still open"
    );
    assert_eq!(
        states(&events),
        [
            CoreState::Stopped,
            CoreState::Starting,
            CoreState::Running,
            CoreState::Stopping,
            CoreState::Stopped
        ]
    );
}

#[tokio::test]
async fn a_running_core_takes_a_new_config() {
    let dir = tempfile::tempdir().expect("dir");
    let core = InProcessCore::new(dir.path());
    let proxy_port = free_port();
    let origin_port = origin(Duration::ZERO);
    let ipc = endpoint();
    let (events, _tap) = subscribe(&core);
    core.start(config("A", proxy_port, &ipc, PROXIES, RULES))
        .await
        .expect("start");

    let with_extra = format!("{PROXIES}  - {{name: EXTRA, type: select, proxies: [DIRECT]}}\n");
    core.start(config("B", proxy_port, &ipc, &with_extra, &["MATCH,EXTRA"]))
        .await
        .expect_err("a running core cannot be started again");

    let started = Instant::now();
    core.reload(config("B", proxy_port, &ipc, &with_extra, &["MATCH,EXTRA"]))
        .await
        .expect("reload");
    let reload = started.elapsed();

    assert_eq!(core.state(), CoreState::Running);
    assert_eq!(core.running(), Some(info("B")));
    let proxies = core.proxies().await.expect("proxies");
    assert!(
        proxies.iter().any(|proxy| proxy.name == "EXTRA"),
        "{proxies:?}"
    );
    let rules = core.rules().await.expect("rules");
    assert_eq!(rules[0].proxy, "EXTRA", "{rules:?}");
    assert!(
        fetch_via_proxy(proxy_port, origin_port).starts_with("HTTP/1.1 200"),
        "the core did not proxy the request after the reload"
    );
    assert_eq!(
        states(&events),
        [
            CoreState::Stopped,
            CoreState::Starting,
            CoreState::Running,
            CoreState::Reloading,
            CoreState::Running
        ]
    );
    eprintln!("reload took {reload:?}");
}

#[tokio::test]
async fn a_config_the_core_refuses_leaves_the_old_one_running() {
    let dir = tempfile::tempdir().expect("dir");
    let core = InProcessCore::new(dir.path());
    let proxy_port = free_port();
    let origin_port = origin(Duration::ZERO);
    let ipc = endpoint();
    core.start(config("A", proxy_port, &ipc, PROXIES, RULES))
        .await
        .expect("start");

    // A rule that sends traffic to a group the config does not have.
    let error = core
        .reload(config(
            "B",
            proxy_port,
            &ipc,
            PROXIES,
            &["MATCH,NO-SUCH-GROUP"],
        ))
        .await
        .expect_err("the core refuses this config");
    eprintln!("refused: {error}");
    assert!(matches!(error, CoreError::Rejected(_)), "{error}");

    assert_eq!(core.state(), CoreState::Running);
    assert_eq!(core.running(), Some(info("A")));
    assert!(
        fetch_via_proxy(proxy_port, origin_port).starts_with("HTTP/1.1 200"),
        "the old config is not serving"
    );
    assert_eq!(core.rules().await.expect("rules")[1].proxy, "PROXY");
}

#[tokio::test]
async fn a_config_that_cannot_be_reached_is_refused() {
    let dir = tempfile::tempdir().expect("dir");
    let core = InProcessCore::new(dir.path());
    let without_endpoint = CoreSettings {
        controller_ipc: String::new(),
        ..CoreSettings::default()
    };
    let config = build(&profile_engine::Input {
        profile: &info("A").source,
        raw_yaml: "",
        global: &OverrideSet::default(),
        profile_overrides: &OverrideSet::default(),
        settings: &without_endpoint,
    })
    .expect("the config builds");

    let error = core.start(config).await.expect_err("no endpoint");
    assert!(matches!(error, CoreError::InvalidConfig(_)), "{error}");
    assert_eq!(core.state(), CoreState::Stopped);
}

#[tokio::test]
async fn a_failed_start_leaves_the_core_stopped_and_able_to_start() {
    let dir = tempfile::tempdir().expect("dir");
    let core = InProcessCore::new(dir.path());
    let (events, _tap) = subscribe(&core);

    // The core refuses this one as it reads it. (A busy port does not do:
    // the core listens on every address, which coexists with one taken.)
    let refused = config(
        "A",
        free_port(),
        &endpoint(),
        PROXIES,
        &["MATCH,NO-SUCH-GROUP"],
    );
    let error = core
        .start(refused)
        .await
        .expect_err("the core refuses this config");
    eprintln!("start failed with: {error}");
    assert!(matches!(error, CoreError::Unreachable(_)), "{error}");
    assert!(error.to_string().contains("NO-SUCH-GROUP"), "{error}");

    assert_eq!(core.state(), CoreState::Stopped);
    assert!(core.running().is_none());
    assert!(core.proxies().await.is_err(), "nothing is running to ask");
    assert_eq!(
        states(&events),
        [CoreState::Stopped, CoreState::Starting, CoreState::Stopped]
    );

    let port = free_port();
    core.start(config("A", port, &endpoint(), PROXIES, RULES))
        .await
        .expect("the core starts after a failed start");
    assert_eq!(core.state(), CoreState::Running);
    assert!(!core.proxies().await.expect("proxies").is_empty());
    core.stop().await.expect("stop");
    assert!(
        TcpStream::connect(("127.0.0.1", port)).is_err(),
        "the port is still open"
    );
}

#[tokio::test]
async fn the_core_stops_and_starts_again_on_the_same_port_and_pipe() {
    let dir = tempfile::tempdir().expect("dir");
    let core = InProcessCore::new(dir.path());
    let proxy_port = free_port();
    let origin_port = origin(Duration::ZERO);
    let ipc = endpoint();

    for _ in 0..10 {
        core.start(config("A", proxy_port, &ipc, PROXIES, RULES))
            .await
            .expect("start");
        assert!(
            fetch_via_proxy(proxy_port, origin_port).starts_with("HTTP/1.1 200"),
            "the core did not proxy the request"
        );
        core.stop().await.expect("stop");
        assert!(
            TcpStream::connect(("127.0.0.1", proxy_port)).is_err(),
            "the port is still open"
        );
    }
}

/// Puts the socket protector back when the test ends, however it ends.
struct Restore(Option<SocketProtector>);

impl Drop for Restore {
    fn drop(&mut self) {
        set_socket_protector(self.0.take());
    }
}

#[tokio::test]
async fn the_socket_protector_sees_the_cores_sockets_before_they_connect() {
    let seen = Arc::new(AtomicUsize::new(0));
    let already_connected = Arc::new(AtomicBool::new(false));
    let (count, too_late) = (seen.clone(), already_connected.clone());
    let protector: SocketProtector = Arc::new(move |socket: &clash_lib::socket2::Socket| {
        count.fetch_add(1, Ordering::Relaxed);
        // A socket on its way to connect has no peer yet.
        if socket.peer_addr().is_ok() {
            too_late.store(true, Ordering::Relaxed);
        }
        Ok(())
    });
    let _restore = Restore(set_socket_protector(Some(protector)));

    let dir = tempfile::tempdir().expect("dir");
    let core = InProcessCore::new(dir.path());
    let proxy_port = free_port();
    let origin_port = origin(Duration::ZERO);
    core.start(config("A", proxy_port, &endpoint(), PROXIES, RULES))
        .await
        .expect("start");

    assert!(
        fetch_via_proxy(proxy_port, origin_port).starts_with("HTTP/1.1 200"),
        "the core did not proxy the request"
    );

    assert!(
        seen.load(Ordering::Relaxed) > 0,
        "the core's connection skipped the protector"
    );
    assert!(
        !already_connected.load(Ordering::Relaxed),
        "the protector saw a socket that had already connected"
    );
    core.stop().await.expect("stop");
}

#[tokio::test]
async fn the_core_log_lines_arrive_without_a_socket() {
    let dir = tempfile::tempdir().expect("dir");
    let core = InProcessCore::new(dir.path());
    let (events, _tap) = subscribe(&core);
    core.start(config("A", free_port(), &endpoint(), PROXIES, RULES))
        .await
        .expect("start");

    // A line from the core's own start-up is already there.
    wait_for(&events, |event| matches!(event, CoreEvent::Log(_))).await;
    let lines: Vec<String> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match event {
            CoreEvent::Log(entry) => Some(format!("{:?} {}", entry.level, entry.payload)),
            _ => None,
        })
        .collect();
    eprintln!("first log lines: {:#?}", &lines[..lines.len().min(5)]);
}

/// The first telemetry snapshot after now that satisfies `what`.
async fn wait_snapshot(
    events: &Events,
    what: impl Fn(&core_model::TelemetrySnapshot) -> bool,
) -> core_model::TelemetrySnapshot {
    let before = events.lock().unwrap().len();
    let started = Instant::now();
    loop {
        let found = events
            .lock()
            .unwrap()
            .iter()
            .skip(before)
            .find_map(|event| match event {
                CoreEvent::Telemetry(snapshot) if what(snapshot) => Some(snapshot.clone()),
                _ => None,
            });
        match found {
            Some(snapshot) => return snapshot,
            None if started.elapsed() < Duration::from_secs(15) => {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            None => panic!("no such snapshot in 15s; got {:#?}", events.lock().unwrap()),
        }
    }
}

#[tokio::test]
async fn telemetry_reports_the_connections_and_their_traffic() {
    let dir = tempfile::tempdir().expect("dir");
    let core = InProcessCore::new(dir.path());
    let proxy_port = free_port();
    // Snapshots come once a second: the origin holds the request, so the
    // connection is still open when the next one is taken.
    let origin_port = origin(Duration::from_secs(20));
    let (events, _tap) = subscribe(&core);
    core.start(config("A", proxy_port, &endpoint(), PROXIES, RULES))
        .await
        .expect("start");
    wait_snapshot(&events, |_| true).await;

    let held = fetch_in_background(proxy_port, origin_port);

    let seen = wait_snapshot(&events, |snapshot| {
        !snapshot.connections.connections.is_empty()
    })
    .await;
    let connection = &seen.connections.connections[0];
    eprintln!("reported connection: {connection:#?}");
    // The target was given as an address, which is then the name shown.
    assert_eq!(connection.host, "127.0.0.1");
    assert_eq!(connection.destination_ip, "127.0.0.1");
    assert_eq!(connection.destination_port, origin_port);
    assert_eq!(connection.network, "tcp");
    assert_eq!(connection.source, "127.0.0.1");
    assert_ne!(connection.source_port, 0);
    assert_eq!(connection.inbound, "http");
    assert!(
        connection.chain.contains(&"DIRECT".to_owned()),
        "{connection:?}"
    );
    assert_eq!(connection.rule, "IPCIDR");
    assert_eq!(connection.rule_payload, "127.0.0.1/32");

    // The snapshot on request says the same.
    let snapshot = core.connections().await.expect("connections");
    assert!(!snapshot.connections.is_empty(), "{snapshot:?}");

    core.close_all_connections().await.expect("close all");
    let closed = wait_snapshot(&events, |snapshot| {
        snapshot.connections.connections.is_empty()
    })
    .await;
    assert!(closed.connections.connections.is_empty());
    // The client's side of the connection went with it: the origin was still
    // holding the request, so no answer can have arrived.
    assert!(
        common::closed(&held, Duration::from_secs(10)),
        "the connection was answered, not closed"
    );
}

#[tokio::test]
async fn the_validator_agrees_with_what_the_core_takes() {
    let dir = tempfile::tempdir().expect("dir");
    let core = InProcessCore::new(dir.path());
    let good = config("A", free_port(), &endpoint(), PROXIES, RULES);
    CoreValidator
        .validate(&good.yaml)
        .expect("the core takes this");

    let bad = config(
        "B",
        free_port(),
        &endpoint(),
        PROXIES,
        &["MATCH,NO-SUCH-GROUP"],
    );
    let reason = CoreValidator.validate(&bad.yaml).expect_err("refused");
    eprintln!("the validator refuses: {reason}");

    // What the validator takes, the core runs.
    core.start(good).await.expect("start");
    core.stop().await.expect("stop");
}
