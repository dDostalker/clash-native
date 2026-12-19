//! Checks configs with the core's own parser, and reads from a config what
//! this crate needs to run it.

use core_model::{CoreError, LogLevel, Result};
use serde_yaml::{Mapping, Value};

use profile_engine::ConfigValidator;

/// Refuses what the core would refuse.
pub struct CoreValidator;

impl ConfigValidator for CoreValidator {
    fn validate(&self, yaml: &str) -> std::result::Result<(), String> {
        clash_lib::Config::Str(yaml.to_owned())
            .try_parse()
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

/// What a config says that this crate needs in order to run it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigFacts {
    pub log_level: LogLevel,
    /// Where the core's controller will listen. Without one the core cannot
    /// be driven from this process, so [`crate::InProcessCore`] refuses such
    /// a config.
    pub controller_endpoint: Option<String>,
}

pub fn read_facts(yaml: &str) -> Result<ConfigFacts> {
    let config: Mapping = serde_yaml::from_str(yaml)
        .map_err(|error| CoreError::InvalidConfig(format!("not valid YAML: {error}")))?;
    let text = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| config.get(*key))
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };

    let log_level = match text(&["log-level"]) {
        Some(level) => match level {
            "trace" => LogLevel::Trace,
            "debug" => LogLevel::Debug,
            "info" => LogLevel::Info,
            "warning" | "warn" => LogLevel::Warning,
            "error" => LogLevel::Error,
            "silent" => LogLevel::Silent,
            other => {
                return Err(CoreError::InvalidConfig(format!(
                    "unknown log level {other:?}"
                )));
            }
        },
        // The core's own default.
        None => LogLevel::Info,
    };
    Ok(ConfigFacts {
        log_level,
        controller_endpoint: text(&[
            "external-controller-ipc",
            "external-controller-pipe",
            "external-controller-unix",
        ])
        .map(str::to_owned),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_facts_are_read_with_their_aliases_and_defaults() {
        let facts = read_facts("log-level: debug\nexternal-controller-pipe: \\\\.\\pipe\\x\n")
            .expect("facts");
        assert_eq!(facts.log_level, LogLevel::Debug);
        assert_eq!(facts.controller_endpoint.as_deref(), Some(r"\\.\pipe\x"));

        let facts = read_facts("proxies: []\n").expect("facts");
        assert_eq!(facts.log_level, LogLevel::Info);
        assert_eq!(facts.controller_endpoint, None);
    }

    #[test]
    fn what_is_not_a_config_is_said() {
        assert!(read_facts("log-level: loud\n").is_err());
        assert!(read_facts("proxies: [\n").is_err());
    }

    #[test]
    fn the_validator_refuses_what_the_core_refuses() {
        CoreValidator
            .validate("proxies:\n  - {name: A, type: no-such-protocol}\n")
            .expect_err("unknown protocol");
        CoreValidator
            .validate("proxies: [\n")
            .expect_err("not YAML");
        CoreValidator
            .validate("mixed-port: 17890\nrules: ['MATCH,DIRECT']\n")
            .expect("a config the core takes");
    }
}
