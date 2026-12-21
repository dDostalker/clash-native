// All edits use an isolated GIO keyfile backend, even in the subprocess.
use super::*;
use std::{
    process::Command,
    time::{Duration, Instant},
};

fn proxy(dir: &Path) -> DesktopProxy {
    DesktopProxy {
        dir: Some(dir.to_owned()),
        session: None,
    }
}

#[test]
fn restores_explicit_settings_and_defaults_but_preserves_manual_changes() {
    let dir = tempfile::tempdir().unwrap();
    let mut owner = proxy(dir.path());
    let path = owner.path().unwrap();
    let session = Session::acquire(&path).unwrap().unwrap();
    let http = session.settings((HTTP, "host")).unwrap();
    Session::write(&http, "host", Some(&"previous".to_variant())).unwrap();
    drop(session);
    owner.enable(17891).unwrap();
    let session = owner.session.as_ref().unwrap();
    for (key, value) in targets(17891) {
        assert_eq!(session.settings(key).unwrap().value(key.1), value);
    }
    let mut other = proxy(dir.path());
    other.recover().unwrap();
    assert!(!other.active());
    assert!(other.enable(18000).is_err());
    let h = session.settings((HTTP, "port")).unwrap();
    Session::write(&h, "port", Some(&8100i32.to_variant())).unwrap();
    drop(owner);
    assert!(!path.exists());
    let session = Session::acquire(&path).unwrap().unwrap();
    let http = session.settings((HTTP, "host")).unwrap();
    assert_eq!(http.string("host"), "previous");
    assert_eq!(http.int("port"), 8100);
    assert_eq!(session.settings(MODE).unwrap().user_value("mode"), None);
}

#[test]
fn corrupt_journal_is_retained() {
    let dir = tempfile::tempdir().unwrap();
    let mut p = proxy(dir.path());
    let path = p.path().unwrap();
    fs::write(&path, b"bad").unwrap();
    assert!(p.recover().is_err());
    assert_eq!(fs::read(&path).unwrap(), b"bad");
    assert!(p.active());
    fs::remove_file(path).unwrap();
    p.restore().unwrap();
    assert!(!p.active());
}

const TEST_DIR: &str = "CLASH_NATIVE_ISOLATED_PROXY_TEST";

#[test]
fn signal_target() {
    let Some(root) = std::env::var_os(TEST_DIR) else {
        return;
    };
    let root = Path::new(&root);
    let mut p = proxy(root);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    crate::listen_for_shutdown(&runtime, move || tx.send(()).unwrap()).unwrap();
    p.enable(18990).unwrap();
    fs::write(root.join("ready"), "").unwrap();
    rx.recv_timeout(Duration::from_secs(15)).unwrap();
    p.restore().unwrap();
}

#[test]
fn termination_and_kill_recovery() {
    for signal in ["TERM", "INT", "HUP", "KILL"] {
        let dir = tempfile::tempdir().unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "proxy::linux::tests::signal_target"])
            .env(TEST_DIR, dir.path())
            .spawn()
            .unwrap();
        let start = Instant::now();
        while !dir.path().join("ready").exists() {
            assert!(
                child.try_wait().unwrap().is_none(),
                "test process exited before enabling proxy"
            );
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(15));
        }
        let mut next = proxy(dir.path());
        let path = next.path().unwrap();
        assert!(path.exists());
        assert!(
            Command::new("kill")
                .args(["-s", signal, &child.id().to_string()])
                .status()
                .unwrap()
                .success()
        );
        let exit = child.wait().unwrap();
        assert_eq!(exit.success(), signal != "KILL");
        assert_eq!(path.exists(), signal == "KILL");
        next.recover().unwrap();
        assert!(!path.exists());
        let session = Session::acquire(&path).unwrap().unwrap();
        for (key, _) in targets(18990) {
            assert_eq!(session.settings(key).unwrap().user_value(key.1), None);
        }
    }
}

#[test]
fn watchdog_restores_while_worker_is_idle() {
    let dir = tempfile::tempdir().unwrap();
    let mut desktop = proxy(dir.path());
    desktop.enable(18999).unwrap();
    let path = desktop.path().unwrap();
    let app = rune::App::new(rune::AppSpec::new(
        "watchdog-test",
        (420., 548.),
        crate::State::default,
        crate::view::render,
    ));
    let core = std::sync::Arc::new(crate::InProcessCore::new(dir.path()));
    let (shared, guard) = crate::watchdog::start(desktop, core, app.handle()).unwrap();
    let start = Instant::now();
    while shared.active() && start.elapsed() < Duration::from_secs(6) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!shared.active());
    assert!(!path.exists());
    drop(guard);
}
