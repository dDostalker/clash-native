//! Fifty hot reloads in a row, each while a proxied connection is open, and
//! what the process looks like afterwards: the port answers every time, the
//! connection the old config was serving is dropped, and memory holds.

mod common;

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use common::{
    PROXIES, RULES, committed_memory, config, endpoint, fetch_via_proxy, free_port,
    hold_a_connection, origin, resident_memory,
};
use core_clash::InProcessCore;
use core_model::{CoreController, CoreEvent, CoreState};

/// Reloads before measuring: they fill what a core keeps whatever it runs.
const WARM_UP: usize = 5;
/// Reloads measured after those. `CLASH_NATIVE_STRESS_ROUNDS` raises the
/// count, to see where memory goes over more reloads than a test run waits for.
fn measured() -> usize {
    std::env::var("CLASH_NATIVE_STRESS_ROUNDS")
        .ok()
        .and_then(|rounds| rounds.parse().ok())
        .unwrap_or(50)
}
/// How long a reload may take; the warm ones took two milliseconds.
const RELOAD_LIMIT: Duration = Duration::from_secs(5);

/// The second config: more groups, another first rule. No `url-test` group:
/// it would send health checks out to the network.
const OTHER_PROXIES: &str = "proxies: []\nproxy-groups:\n  - {name: PROXY, type: select, proxies: [DIRECT]}\n  - {name: EXTRA, type: select, proxies: [DIRECT]}\n  - {name: SPARE, type: select, proxies: [DIRECT, REJECT]}\n";
const OTHER_RULES: &[&str] = &[
    "DOMAIN,example.com,EXTRA",
    "IP-CIDR,127.0.0.1/32,DIRECT,no-resolve",
    "MATCH,PROXY",
];

/// How much the process may grow over the measured reloads besides what each
/// one may leave: thread stacks commit as deep as a call has gone, and the
/// allocator keeps freed memory for reuse. Over five hundred reloads in a row
/// the process settled two and a half mebibytes above the warm-up, all of it
/// within the first two hundred and fifty. A config that stayed behind would
/// show in fifty: its resolver, groups and rules alone outweigh this several
/// times over.
const LEAK_BASE: u64 = 4 * 1024 * 1024;
/// What each reload may leave: the core's cache writer of a replaced config
/// ends at its next tick, ten seconds later, and holds a little until then.
const LEAK_PER_ROUND: u64 = 8 * 1024;

fn leak_limit(rounds: usize) -> u64 {
    LEAK_BASE + LEAK_PER_ROUND * rounds as u64
}

fn mb(bytes: u64) -> f64 {
    bytes as f64 / 1_048_576.0
}

/// What one round left the process like.
#[derive(Clone, Copy)]
struct Sample {
    reload: Duration,
    /// The memory this process holds.
    resident: u64,
    /// What it has committed and not released: heaps and stacks.
    committed: u64,
}

#[test]
fn fifty_reloads_in_a_row() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let measured = measured();
        let dir = tempfile::tempdir().expect("dir");
        let core = InProcessCore::new(dir.path());
        let proxy_port = free_port();
        // One origin answers at once, to ask whether the port serves; the
        // other holds every request, so a connection stays open until the
        // app closes it.
        let origin_port = origin(Duration::ZERO);
        let held_origin_port = origin(Duration::from_secs(120));
        let ipc = endpoint();

        let states = Arc::new(Mutex::new(Vec::new()));
        let counted = states.clone();
        let _keep = core.subscribe(Arc::new(move |event| {
            if let CoreEvent::State(state) = event {
                counted.lock().unwrap().push(*state);
            }
        }));

        core.start(config("A", proxy_port, &ipc, PROXIES, RULES))
            .await
            .expect("start");
        assert!(
            fetch_via_proxy(proxy_port, origin_port).starts_with("HTTP/1.1 200")
        );
        let started = resident_memory().expect("memory stats");

        let mut samples = Vec::new();
        for round in 0..WARM_UP + measured {
            let other = round % 2 == 0;
            let (name, proxies, rules) = if other {
                ("B", OTHER_PROXIES, OTHER_RULES)
            } else {
                ("A", PROXIES, RULES)
            };

            // A connection the current config is serving.
            let held = hold_a_connection(&core, proxy_port, held_origin_port).await;

            let began = Instant::now();
            core.reload(config(name, proxy_port, &ipc, proxies, rules))
                .await
                .unwrap_or_else(|error| panic!("reload {round} failed: {error}"));
            let reload = began.elapsed();
            assert!(reload < RELOAD_LIMIT, "reload {round} took {reload:?}");
            assert_eq!(core.state(), CoreState::Running);
            assert!(
                core.running().expect("running").source.name == name,
                "the core is not on {name}"
            );

            // The port came back with the new config.
            let answer = fetch_via_proxy(proxy_port, origin_port);
            assert!(answer.starts_with("HTTP/1.1 200"), "round {round}: {answer}");
            let proxies = core.proxies().await.expect("proxies");
            assert_eq!(
                proxies.iter().any(|proxy| proxy.name == "EXTRA"),
                other,
                "round {round}: the groups are not {name}'s"
            );

            // A reload does not end the connections the previous config was
            // serving; the app closes them when it switches profiles, and
            // then they are gone.
            core.close_all_connections().await.expect("close all");
            assert!(
                common::closed(&held, Duration::from_secs(10)),
                "round {round}: the connection was answered, not dropped"
            );

            tokio::time::sleep(Duration::from_millis(100)).await;
            let sample = Sample {
                reload,
                resident: resident_memory().expect("memory stats"),
                committed: committed_memory().expect("memory stats"),
            };
            let is_measured = round >= WARM_UP;
            if !is_measured || (round - WARM_UP) % 10 == 9 || round == WARM_UP + measured - 1 {
                eprintln!(
                    "reload {round:>2}: {:>8.2?}  resident {:.1} MiB  committed {:.1} MiB",
                    sample.reload,
                    mb(sample.resident),
                    mb(sample.committed)
                );
            }
            samples.push(sample);
        }

        core.stop().await.expect("stop");
        assert_eq!(core.state(), CoreState::Stopped);

        let states = states.lock().unwrap();
        let reloads = states
            .iter()
            .filter(|state| **state == CoreState::Reloading)
            .count();
        assert_eq!(reloads, WARM_UP + measured, "every reload was announced");

        let first = samples[WARM_UP - 1];
        let last = samples[WARM_UP + measured - 1];
        let peak = samples[WARM_UP..]
            .iter()
            .map(|sample| sample.committed)
            .max()
            .unwrap();
        let slowest = samples.iter().map(|sample| sample.reload).max().unwrap();
        eprintln!(
            "after the warm-up: {:.1} MiB resident, {:.1} committed; after {measured} more reloads: \
             {:.1} resident, {:.1} committed (peak {:.1}); slowest reload {slowest:?}; \
             {:.1} MiB resident at start, before the core ran",
            mb(first.resident),
            mb(first.committed),
            mb(last.resident),
            mb(last.committed),
            mb(peak),
            mb(started)
        );
        let limit = leak_limit(measured);
        let grown = last.committed.saturating_sub(first.committed);
        assert!(
            grown < limit,
            "the process grew {:.1} MiB over {measured} reloads, more than the {:.1} MiB allowed",
            mb(grown),
            mb(limit)
        );
    });
}
