use crate::{AppHandle, Command, InProcessCore, Preferences, State};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
use tokio::{sync::watch, task::JoinSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    pub median: Option<u64>,
    pub successes: usize,
}

impl Reading {
    fn from_samples(mut samples: Vec<u64>) -> Self {
        samples.sort_unstable();
        let n = samples.len();
        let median = if n == 0 {
            None
        } else {
            Some(samples[(n - 1) / 2].midpoint(samples[n / 2]))
        };
        Self {
            median,
            successes: n,
        }
    }
}

#[derive(Default)]
pub struct Measurements {
    pub results: HashMap<String, Reading>,
    pub pending: HashSet<String>,
    pub total: usize,
    // Dropping the only sender cancels outstanding requests and invalidates queued UI callbacks.
    cancel: Option<watch::Sender<()>>,
}

impl Measurements {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn stop(&mut self) {
        self.cancel = None;
        self.pending.clear();
    }

    pub fn start(s: &mut State, nodes: Vec<String>) {
        if !s.status.is_running()
            || s.pending.is_some()
            || !s.latency.pending.is_empty()
            || nodes.is_empty()
        {
            return;
        }
        let url = s
            .speed
            .custom
            .clone()
            .unwrap_or_else(|| s.prefs.probe.url().into());
        let (tx, rx) = watch::channel(());
        let pending: HashSet<_> = nodes.iter().cloned().collect();
        if s.commands
            .as_ref()
            .is_some_and(|c| c.send(Command::Delay(nodes, url, rx)).is_ok())
        {
            s.latency.cancel = Some(tx);
            s.latency.total = pending.len();
            s.latency.pending = pending;
            s.error = None;
        } else {
            s.error = Some("内核管理线程不可用".into());
        }
    }

    fn finish(&mut self, token: &watch::Receiver<()>, node: String, delay: Reading) {
        if token.has_changed().is_err() || !self.pending.remove(&node) {
            return;
        }
        self.results.insert(node, delay);
        if self.pending.is_empty() {
            self.stop();
        }
    }
}

pub async fn measure(
    core: Arc<InProcessCore>,
    ui: AppHandle<State>,
    prefs: Preferences,
    url: String,
    nodes: Vec<String>,
    mut cancel: watch::Receiver<()>,
) {
    let mut tasks = JoinSet::new();
    let mut nodes = nodes.into_iter();
    while cancel.has_changed().is_ok() {
        while tasks.len() < usize::from(prefs.concurrency) {
            let Some(node) = nodes.next() else { break };
            let core = core.clone();
            let url = url.clone();
            tasks.spawn(async move {
                let mut samples = Vec::new();
                for _ in 0..prefs.rounds {
                    let timeout = u16::from(prefs.timeout_secs) * 1000;
                    if let Ok(ms) = core.delay_with_timeout(&node, &url, timeout).await {
                        samples.push(ms);
                    }
                }
                (node, Reading::from_samples(samples))
            });
        }
        tokio::select! {
            biased;
            _ = cancel.changed() => return,
            result = tasks.join_next() => {
                let token = cancel.clone();
                match result {
                    Some(Ok((node, delay))) => ui.update(move |s,_| s.latency.finish(&token,node,delay)),
                    Some(Err(_)) => {
                        ui.update(move |s,_| {
                            if token.has_changed().is_ok() {
                                s.latency.stop();
                                s.error = Some("测速任务中断".into());
                            }
                        });
                        return;
                    }
                    None => return,
                };
            }
        }
    }
}

#[test]
fn canceled_measurements_cannot_replace_new_results() {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut s = State {
        status: core_model::CoreState::Running,
        commands: Some(tx),
        ..Default::default()
    };
    let start = |s: &mut State| {
        Measurements::start(s, vec!["A".into(), "B".into()]);
        let Command::Delay(_, _, token) = rx.try_recv().unwrap() else {
            panic!()
        };
        token
    };
    let old = start(&mut s);
    s.latency.stop();
    let new = start(&mut s);
    s.latency
        .finish(&old, "A".into(), Reading::from_samples(vec![999]));
    assert_eq!(s.latency.pending.len(), 2);
    s.latency
        .finish(&new, "A".into(), Reading::from_samples(vec![20]));
    s.latency
        .finish(&new, "B".into(), Reading::from_samples(vec![]));
    assert!(s.latency.pending.is_empty());
    assert_eq!(s.latency.results["A"], Reading::from_samples(vec![20]));
    assert_eq!(s.latency.results["B"].median, None);
}

#[test]
fn median_includes_sub_millisecond_successes() {
    assert_eq!(Reading::from_samples(vec![0, 1200, 30]).median, Some(30));
    assert_eq!(
        Reading::from_samples(vec![30, 10]),
        Reading {
            median: Some(20),
            successes: 2
        }
    );
    assert_eq!(Reading::from_samples(vec![]).median, None);
}
