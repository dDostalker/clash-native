//! Independent of the UI loop and the worker's command queue.
use crate::{
    AppHandle, CoreController, CoreState, InProcessCore, State, proxy::DesktopProxy, tray,
};
use std::{
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

const INTERVAL: Duration = Duration::from_secs(2);
const TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Default)]
struct Health {
    missed: u8,
}

impl Health {
    fn failed(&mut self, missed: bool) -> bool {
        self.missed = if missed { self.missed + 1 } else { 0 };
        if self.missed < 3 {
            return false;
        }
        self.missed = 0;
        true
    }
}

#[derive(Clone)]
pub struct Proxy {
    inner: Arc<Mutex<DesktopProxy>>,
    revision: Arc<AtomicU64>,
    tun: Arc<AtomicBool>,
}

impl Proxy {
    fn lock(&self) -> MutexGuard<'_, DesktopProxy> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn set_tun(&self, active: bool) {
        self.tun.store(active, Ordering::SeqCst);
        self.revision.fetch_add(1, Ordering::SeqCst);
    }
    pub fn active(&self) -> bool {
        self.lock().active()
    }
    pub fn enable(&self, port: u16) -> core_model::Result<()> {
        let mut proxy = self.lock();
        self.revision.fetch_add(1, Ordering::SeqCst);
        proxy.enable(port)
    }
    pub fn restore(&self) -> core_model::Result<()> {
        self.lock().restore()
    }
}

pub struct Watchdog {
    done: mpsc::Sender<()>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        let _ = self.done.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn start(
    desktop: DesktopProxy,
    core: Arc<InProcessCore>,
    ui: AppHandle<State>,
) -> std::io::Result<(Proxy, Watchdog)> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let revision = Arc::new(AtomicU64::new(0));
    let changes = revision.clone();
    let subscription = core.subscribe(Arc::new(move |event| {
        if matches!(event, crate::CoreEvent::State(_)) {
            changes.fetch_add(1, Ordering::SeqCst);
        }
    }));
    let proxy = Proxy {
        inner: Arc::new(Mutex::new(desktop)),
        revision: revision.clone(),
        tun: Arc::new(AtomicBool::new(false)),
    };
    let watch = proxy.clone();
    let (done, stop) = mpsc::channel();
    let thread = thread::Builder::new()
        .name("network-watchdog".into())
        .spawn(move || {
            let _subscription = subscription;
            let mut health = Health::default();
            let mut generation = 0;
            while matches!(
                stop.recv_timeout(INTERVAL),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                let current = revision.load(Ordering::SeqCst);
                if current != generation {
                    generation = current;
                    health = Health::default();
                }
                let tun = watch.tun.load(Ordering::SeqCst);
                if !watch.active() && !tun {
                    health.failed(false);
                    continue;
                }
                let state = core.state();
                let failed = match state {
                    CoreState::Stopped => true,
                    CoreState::Running => {
                        let alive = runtime.block_on(async {
                            matches!(
                                tokio::time::timeout(TIMEOUT, core.version()).await,
                                Ok(Ok(_))
                            )
                        });
                        health.failed(!alive && core.state() == CoreState::Running)
                    }
                    _ => {
                        health.failed(false);
                        continue;
                    }
                };
                if !failed {
                    continue;
                }
                let mut session = watch.lock();
                if (!session.active() && !tun)
                    || state != core.state()
                    || generation != revision.load(Ordering::SeqCst)
                {
                    continue;
                }
                let result = session.restore();
                drop(session);
                let shutdown = tun && state == CoreState::Running && core.request_shutdown();
                let observed = watch.clone();
                ui.update(move |s, _| {
                    s.system_proxy = observed.active();
                    if observed.revision.load(Ordering::SeqCst) != current && !shutdown {
                        return;
                    }
                    s.error = Some(match result {
                        Ok(()) if shutdown => "内核无响应，已请求停止内核并释放 TUN".into(),
                        Ok(()) => "内核不可用，已恢复系统代理".into(),
                        Err(e) => format!("恢复系统代理失败 · {e}"),
                    });
                    tray::refresh(s);
                });
            }
            // This also runs if the worker unwinds before its normal cleanup.
            if watch.tun.load(Ordering::SeqCst) {
                core.request_shutdown();
            }
            if let Err(error) = watch.restore() {
                eprintln!("系统代理恢复失败：{error}");
            }
        })?;
    Ok((
        proxy,
        Watchdog {
            done,
            thread: Some(thread),
        },
    ))
}

#[test]
fn requires_consecutive_failed_checks() {
    let mut health = Health::default();
    for miss in [true, true, false, true, true] {
        assert!(!health.failed(miss));
    }
    assert!(health.failed(true));
    assert!(!health.failed(true));
}
