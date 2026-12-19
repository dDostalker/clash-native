//! Checking a config the way the core would, and switching configs without
//! leaving the core and the record of what it runs at odds.

use core_model::{CoreController, CoreError, CoreState, EffectiveConfig, ProfileRef, Result};

/// Checks configs as the core would parse them, without running anything.
pub trait ConfigValidator: Send + Sync {
    /// `Err` carries the core's reason when it would refuse `yaml`.
    fn validate(&self, yaml: &str) -> std::result::Result<(), String>;
}

/// Switches a core to a config in an order that can be undone.
pub struct Activator<'a> {
    pub controller: &'a dyn CoreController,
    pub validator: &'a dyn ConfigValidator,
}

impl Activator<'_> {
    /// Make the core run `next`, validating it first. A stopped core is
    /// started, a running one reloaded.
    ///
    /// `record` hears of the switch once the core has accepted it. If
    /// recording fails, the core is put back on `previous`, or stopped when it
    /// was stopped before or `previous` is unknown, and the error is returned.
    pub async fn activate(
        &self,
        next: EffectiveConfig,
        previous: Option<&EffectiveConfig>,
        record: &mut (dyn FnMut(&ProfileRef) -> Result<(), String> + Send),
    ) -> Result<ProfileRef> {
        self.validator
            .validate(&next.yaml)
            .map_err(CoreError::InvalidConfig)?;
        let was_stopped = self.controller.state() == CoreState::Stopped;
        if was_stopped {
            self.controller.start(next.clone()).await?;
        } else {
            self.controller.reload(next.clone()).await?;
        }

        let source = next.source.clone();
        let Err(error) = record(&source) else {
            return Ok(source);
        };

        // The core switched but the record did not: undo the switch.
        let undone = match (was_stopped, previous) {
            (true, _) | (false, None) => self.controller.stop().await,
            (false, Some(previous)) => self.controller.reload(previous.clone()).await,
        };
        let message = match undone {
            Ok(()) => format!(
                "recording {} failed: {error}; the core is back on its previous config",
                source.name
            ),
            Err(undo) => format!(
                "recording {} failed: {error}, and putting the core back failed too: {undo}",
                source.name
            ),
        };
        Err(CoreError::Other(message))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use core_model::telemetry::{ConnectionsSnapshot, ProxyEntry, RuleInfo};
    use core_model::{BoxFuture, EventSink, Mode, RunningInfo, Subscription};

    use super::*;

    #[derive(Default)]
    struct Inner {
        state: CoreState,
        config: Option<EffectiveConfig>,
        calls: Vec<String>,
        /// Configs by profile name that a reload refuses.
        refuses: Vec<String>,
    }

    /// A core that only remembers what it was asked to do.
    #[derive(Default)]
    struct FakeCore(Mutex<Inner>);

    impl FakeCore {
        fn calls(&self) -> Vec<String> {
            self.0.lock().unwrap().calls.clone()
        }

        fn running_name(&self) -> Option<String> {
            self.0
                .lock()
                .unwrap()
                .config
                .as_ref()
                .map(|config| config.source.name.clone())
        }
    }

    impl CoreController for FakeCore {
        fn state(&self) -> CoreState {
            self.0.lock().unwrap().state
        }

        fn running(&self) -> Option<RunningInfo> {
            self.0
                .lock()
                .unwrap()
                .config
                .as_ref()
                .map(|config| RunningInfo {
                    source: config.source.clone(),
                })
        }

        fn subscribe(&self, _: EventSink) -> Subscription {
            Subscription::new(|| {})
        }

        fn start(&self, config: EffectiveConfig) -> BoxFuture<'_, Result<()>> {
            Box::pin(async move {
                let mut inner = self.0.lock().unwrap();
                inner.calls.push("start".into());
                inner.state = CoreState::Running;
                inner.config = Some(config);
                Ok(())
            })
        }

        fn reload(&self, config: EffectiveConfig) -> BoxFuture<'_, Result<()>> {
            Box::pin(async move {
                let mut inner = self.0.lock().unwrap();
                inner.calls.push("reload".into());
                if inner.refuses.contains(&config.source.name) {
                    return Err(CoreError::Rejected("no".into()));
                }
                inner.config = Some(config);
                Ok(())
            })
        }

        fn stop(&self) -> BoxFuture<'_, Result<()>> {
            Box::pin(async move {
                let mut inner = self.0.lock().unwrap();
                inner.calls.push("stop".into());
                inner.state = CoreState::Stopped;
                inner.config = None;
                Ok(())
            })
        }

        fn version(&self) -> BoxFuture<'_, Result<String>> {
            unused()
        }

        fn mode(&self) -> BoxFuture<'_, Result<Mode>> {
            unused()
        }

        fn set_mode(&self, _: Mode) -> BoxFuture<'_, Result<()>> {
            unused()
        }

        fn proxies(&self) -> BoxFuture<'_, Result<Vec<ProxyEntry>>> {
            unused()
        }

        fn select(&self, _: &str, _: &str) -> BoxFuture<'_, Result<()>> {
            unused()
        }

        fn connections(&self) -> BoxFuture<'_, Result<ConnectionsSnapshot>> {
            unused()
        }

        fn close_connection(&self, _: &str) -> BoxFuture<'_, Result<()>> {
            unused()
        }

        fn close_all_connections(&self) -> BoxFuture<'_, Result<()>> {
            unused()
        }

        fn rules(&self) -> BoxFuture<'_, Result<Vec<RuleInfo>>> {
            unused()
        }
    }

    fn unused<T>() -> BoxFuture<'static, Result<T>> {
        Box::pin(async { Err(CoreError::Other("not used by these tests".into())) })
    }

    /// Refuses any config that says `bad`.
    struct Validator;

    impl ConfigValidator for Validator {
        fn validate(&self, yaml: &str) -> std::result::Result<(), String> {
            if yaml.contains("bad") {
                Err("the core would refuse this".into())
            } else {
                Ok(())
            }
        }
    }

    fn config(name: &str, yaml: &str) -> EffectiveConfig {
        EffectiveConfig {
            source: ProfileRef {
                id: name.into(),
                name: name.into(),
            },
            yaml: yaml.into(),
        }
    }

    fn activator(core: &FakeCore) -> Activator<'_> {
        Activator {
            controller: core,
            validator: &Validator,
        }
    }

    fn core_running(name: &str, refuses: Vec<String>) -> FakeCore {
        FakeCore(Mutex::new(Inner {
            state: CoreState::Running,
            config: Some(config(name, "")),
            refuses,
            calls: Vec::new(),
        }))
    }

    fn running(name: &str) -> FakeCore {
        core_running(name, Vec::new())
    }

    #[tokio::test]
    async fn a_stopped_core_is_started_and_the_switch_recorded() {
        let core = FakeCore::default();
        let next = config("A", "mode: rule");
        let mut recorded = Vec::new();

        let source = activator(&core)
            .activate(next.clone(), None, &mut |profile| {
                recorded.push(profile.clone());
                Ok(())
            })
            .await
            .expect("activated");

        assert_eq!(source, next.source);
        assert_eq!(recorded, [next.source]);
        assert_eq!(core.calls(), ["start"]);
        assert_eq!(core.running_name().as_deref(), Some("A"));
    }

    #[tokio::test]
    async fn a_running_core_is_reloaded() {
        let core = running("A");
        let next = config("B", "");
        let mut recorded = Vec::new();

        activator(&core)
            .activate(next, Some(&config("A", "")), &mut |profile| {
                recorded.push(profile.clone());
                Ok(())
            })
            .await
            .expect("activated");

        assert_eq!(core.calls(), ["reload"]);
        assert_eq!(core.running_name().as_deref(), Some("B"));
        assert_eq!(recorded.len(), 1);
    }

    #[tokio::test]
    async fn a_config_the_core_would_refuse_never_reaches_it() {
        let core = running("A");
        let mut recorded = Vec::new();

        let error = activator(&core)
            .activate(config("B", "bad"), None, &mut |profile| {
                recorded.push(profile.clone());
                Ok(())
            })
            .await
            .expect_err("invalid config");

        assert!(
            matches!(error, CoreError::InvalidConfig(reason) if reason.contains("would refuse"))
        );
        assert!(core.calls().is_empty());
        assert!(recorded.is_empty());
        assert_eq!(core.running_name().as_deref(), Some("A"));
    }

    #[tokio::test]
    async fn a_refused_switch_is_reported_and_not_recorded() {
        let core = core_running("A", vec!["B".into()]);
        let mut recorded = Vec::new();

        let error = activator(&core)
            .activate(config("B", ""), None, &mut |profile| {
                recorded.push(profile.clone());
                Ok(())
            })
            .await
            .expect_err("refused");

        assert!(matches!(error, CoreError::Rejected(_)));
        assert!(recorded.is_empty());
        assert_eq!(core.running_name().as_deref(), Some("A"));
    }

    #[tokio::test]
    async fn a_failed_record_puts_a_running_core_back_on_its_previous_config() {
        let core = running("A");
        let previous = config("A", "");

        let error = activator(&core)
            .activate(config("B", ""), Some(&previous), &mut |_| {
                Err("disk full".into())
            })
            .await
            .expect_err("recording failed");

        let message = error.to_string();
        assert!(message.contains("disk full"), "{message}");
        assert!(message.contains("back on its previous config"), "{message}");
        assert_eq!(core.calls(), ["reload", "reload"]);
        assert_eq!(core.running_name().as_deref(), Some("A"));
    }

    #[tokio::test]
    async fn a_failed_record_stops_a_core_that_was_stopped() {
        let core = FakeCore::default();

        activator(&core)
            .activate(config("A", ""), None, &mut |_| Err("disk full".into()))
            .await
            .expect_err("recording failed");

        assert_eq!(core.calls(), ["start", "stop"]);
        assert_eq!(core.state(), CoreState::Stopped);
        assert!(core.running_name().is_none());
    }

    #[tokio::test]
    async fn a_running_core_with_no_known_previous_config_is_stopped() {
        let core = running("A");

        activator(&core)
            .activate(config("B", ""), None, &mut |_| Err("disk full".into()))
            .await
            .expect_err("recording failed");

        assert_eq!(core.calls(), ["reload", "stop"]);
        assert_eq!(core.state(), CoreState::Stopped);
    }

    #[tokio::test]
    async fn an_undo_that_fails_says_so() {
        // The core already runs A, and refuses to go back to it.
        let core = core_running("A", vec!["A".into()]);
        let previous = config("A", "");

        let error = activator(&core)
            .activate(config("B", ""), Some(&previous), &mut |_| {
                Err("disk full".into())
            })
            .await
            .expect_err("recording failed");

        let message = error.to_string();
        assert!(message.contains("disk full"), "{message}");
        assert!(
            message.contains("putting the core back failed too"),
            "{message}"
        );
        // The core is left on the new config, which the error must have said.
        assert_eq!(core.running_name().as_deref(), Some("B"));
    }
}
