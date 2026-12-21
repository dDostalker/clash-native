//! Building the config the core runs: the profile's YAML, the override layers
//! over it, then the settings the app owns.

use core_model::telemetry::LogLevel;
use core_model::{EffectiveConfig, Mode, OverrideRules, ProfileRef};
use serde_yaml::{Mapping, Sequence, Value};

use crate::declarative::{self, OverrideError};

#[derive(Debug, thiserror::Error)]
pub enum PipelineError {
    #[error("the config is not valid YAML: {0}")]
    Parse(String),
    #[error("the config is not a mapping")]
    NotAMapping,
    #[error(transparent)]
    Override(#[from] OverrideError),
    #[error("cannot write the config: {0}")]
    Write(String),
}

/// Parse a config document, resolving `<<` merge keys. An empty document is an
/// empty config.
pub fn parse_config(yaml: &str) -> Result<Mapping, PipelineError> {
    let mut value: Value =
        serde_yaml::from_str(yaml).map_err(|error| PipelineError::Parse(error.to_string()))?;
    value
        .apply_merge()
        .map_err(|error| PipelineError::Parse(error.to_string()))?;
    match value {
        Value::Null => Ok(Mapping::new()),
        Value::Mapping(mapping) => Ok(mapping),
        _ => Err(PipelineError::NotAMapping),
    }
}

/// One layer of overrides.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OverrideSet {
    /// A document merged over the config: see [`merge`].
    pub merge: Mapping,
    /// Declarative rules, run once the merge is done.
    pub rules: OverrideRules,
}

impl OverrideSet {
    /// `merge_yaml` may be empty for no merge.
    pub fn new(merge_yaml: &str, rules: OverrideRules) -> Result<Self, PipelineError> {
        Ok(Self {
            merge: parse_config(merge_yaml)?,
            rules,
        })
    }
}

/// Merge `patch` over `config`. A key whose value is a mapping on both sides is
/// merged key by key; any other value replaces what was there. The keys
/// `prepend-<list>` and `append-<list>` add the items of their list to
/// `config[<list>]`, at the front or the end, skipping items already in it.
pub fn merge(config: &mut Mapping, patch: &Mapping) -> Result<(), OverrideError> {
    for (key, value) in patch {
        let Some(key) = key.as_str() else {
            continue;
        };
        if let Some(list) = key
            .strip_prefix("prepend-")
            .or_else(|| key.strip_prefix("append-"))
        {
            insert_list(config, key, list, value, key.starts_with("prepend-"))?;
        } else {
            merge_key(config, key, value)?;
        }
    }
    Ok(())
}

fn insert_list(
    config: &mut Mapping,
    key: &str,
    list: &str,
    items: &Value,
    front: bool,
) -> Result<(), OverrideError> {
    let Some(items) = items.as_sequence() else {
        return Err(OverrideError::NotAListInPatch(key.into()));
    };
    let list: &mut Sequence = declarative::list_mut(config, list)?;
    let mut fresh: Vec<Value> = Vec::new();
    for item in items {
        if !list.contains(item) && !fresh.contains(item) {
            fresh.push(item.clone());
        }
    }
    if front {
        list.splice(0..0, fresh);
    } else {
        list.extend(fresh);
    }
    Ok(())
}

fn merge_key(config: &mut Mapping, key: &str, value: &Value) -> Result<(), OverrideError> {
    if let (Some(Value::Mapping(target)), Some(patch)) = (config.get_mut(key), value.as_mapping()) {
        return merge(target, patch);
    }
    config.insert(Value::from(key), value.clone());
    Ok(())
}

/// Settings the app owns. They are applied last, so no profile can change what
/// listens where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoreSettings {
    pub mode: Mode,
    pub log_level: LogLevel,
    /// The port HTTP and SOCKS proxies are served on; `None` serves neither.
    pub mixed_port: Option<u16>,
    pub allow_lan: bool,
    pub bind_address: String,
    /// Whether the core brings up a TUN device.
    pub tun_enabled: bool,
    /// Named pipe (Windows) or socket path (Unix) of the core's controller.
    /// Cores that run at the same time need one each.
    pub controller_ipc: String,
}

impl Default for CoreSettings {
    fn default() -> Self {
        Self {
            mode: Mode::Rule,
            log_level: Self::DEFAULT_LOG_LEVEL,
            mixed_port: Some(7890),
            allow_lan: false,
            bind_address: "*".into(),
            tun_enabled: false,
            controller_ipc: if cfg!(windows) {
                r"\\.\pipe\clash-native".into()
            } else {
                "/tmp/clash-native.sock".into()
            },
        }
    }
}

impl CoreSettings {
    pub const DEFAULT_LOG_LEVEL: LogLevel = LogLevel::Warning;

    /// What opens a port, serves files or controls the core. Only the app
    /// sets these; a profile's values are dropped.
    const OWNED_KEYS: [&'static str; 12] = [
        "port",
        "socks-port",
        "mixed-port",
        "redir-port",
        "tproxy-port",
        "listeners",
        "external-controller",
        "external-controller-pipe",
        "external-controller-unix",
        "external-controller-cors",
        "external-ui",
        "external-ui-download-url",
    ];

    pub fn apply(&self, config: &mut Mapping) {
        for key in Self::OWNED_KEYS {
            config.remove(key);
        }
        if let Some(dns) = config.get_mut("dns").and_then(Value::as_mapping_mut) {
            dns.remove("listen");
        }
        match config.get_mut("tun").and_then(Value::as_mapping_mut) {
            Some(tun) => {
                tun.insert(Value::from("enable"), Value::Bool(self.tun_enabled));
            }
            None if self.tun_enabled => {
                let mut tun = Mapping::new();
                tun.insert(Value::from("enable"), Value::Bool(true));
                config.insert(Value::from("tun"), Value::Mapping(tun));
            }
            None => {}
        }

        let mut set = |key: &str, value: Value| {
            config.insert(Value::from(key), value);
        };
        set(
            "mode",
            Value::from(match self.mode {
                Mode::Rule => "rule",
                Mode::Global => "global",
                Mode::Direct => "direct",
            }),
        );
        set(
            "log-level",
            Value::from(match self.log_level {
                LogLevel::Trace => "trace",
                LogLevel::Debug => "debug",
                LogLevel::Info => "info",
                LogLevel::Warning => "warning",
                LogLevel::Error => "error",
                LogLevel::Silent => "silent",
            }),
        );
        set("allow-lan", Value::Bool(self.allow_lan));
        set("bind-address", Value::from(self.bind_address.as_str()));
        if let Some(port) = self.mixed_port {
            set("mixed-port", port.into());
        }
        set(
            "external-controller-ipc",
            Value::from(self.controller_ipc.as_str()),
        );
    }
}

/// What a config is built from.
pub struct Input<'a> {
    pub profile: &'a ProfileRef,
    /// The profile as it was downloaded or saved.
    pub raw_yaml: &'a str,
    /// Overrides every profile gets.
    pub global: &'a OverrideSet,
    /// Overrides for this profile.
    pub profile_overrides: &'a OverrideSet,
    pub settings: &'a CoreSettings,
}

/// Build the config the core runs for a profile.
pub fn build(input: &Input<'_>) -> Result<EffectiveConfig, PipelineError> {
    let mut config = parse_config(input.raw_yaml)?;
    for layer in [input.global, input.profile_overrides] {
        merge(&mut config, &layer.merge)?;
        declarative::apply(&mut config, &layer.rules)?;
    }
    input.settings.apply(&mut config);
    let yaml =
        serde_yaml::to_string(&config).map_err(|error| PipelineError::Write(error.to_string()))?;
    Ok(EffectiveConfig {
        source: input.profile.clone(),
        yaml,
    })
}

#[cfg(test)]
mod tests {
    use core_model::OverrideOp;

    use super::*;

    fn parse(yaml: &str) -> Mapping {
        parse_config(yaml).expect("config parses")
    }

    fn text(value: &Value) -> &str {
        value.as_str().expect("a string")
    }

    #[test]
    fn merge_joins_mappings_and_replaces_the_rest() {
        let mut config = parse("dns:\n  enable: false\n  nameserver: [1.1.1.1]\nmode: rule\n");
        merge(
            &mut config,
            &parse("dns:\n  enable: true\n  nameserver: [8.8.8.8]\nipv6: true\n"),
        )
        .expect("merge");

        let dns = config["dns"].as_mapping().expect("dns stays a mapping");
        assert_eq!(dns["enable"], Value::Bool(true));
        // A list is replaced as a whole.
        assert_eq!(
            dns["nameserver"],
            serde_yaml::from_str::<Value>("[8.8.8.8]").expect("yaml")
        );
        assert_eq!(config["mode"], Value::from("rule"));
        assert_eq!(config["ipv6"], Value::Bool(true));
    }

    #[test]
    fn merge_replaces_a_value_whose_shape_changed() {
        let mut config = parse("dns: false\n");
        merge(&mut config, &parse("dns:\n  enable: true\n")).expect("merge");
        assert!(config["dns"].is_mapping());

        merge(&mut config, &parse("dns: null\n")).expect("merge");
        assert!(config["dns"].is_null());
    }

    #[test]
    fn merge_prepends_and_appends_lists_without_duplicates() {
        let mut config = parse("rules: ['MATCH,PROXY']\nproxies:\n  - {name: A, type: ss}\n");
        merge(
            &mut config,
            &parse(
                // Rule lines are quoted: in a flow list a comma separates items.
                "prepend-rules: ['DOMAIN,a.example,DIRECT', 'MATCH,PROXY']\n\
                 append-rules: ['DOMAIN,b.example,DIRECT']\n\
                 append-proxies:\n  - {name: B, type: ss}\n\
                 prepend-proxies:\n  - {name: A, type: ss}\n",
            ),
        )
        .expect("merge");

        let lines = |value: &Value| -> Vec<String> {
            value
                .as_sequence()
                .expect("a list")
                .iter()
                .map(|item| text(item).to_owned())
                .collect()
        };
        assert_eq!(
            lines(&config["rules"]),
            [
                "DOMAIN,a.example,DIRECT",
                "MATCH,PROXY",
                "DOMAIN,b.example,DIRECT"
            ]
        );
        assert_eq!(
            names(&config, "proxies"),
            ["A", "B"],
            "an item already in the list is not added again"
        );
    }

    fn names(config: &Mapping, key: &str) -> Vec<String> {
        config[key]
            .as_sequence()
            .expect("a list")
            .iter()
            .map(|item| item["name"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn merge_makes_a_list_that_did_not_exist() {
        let mut config = parse("{}\n");
        merge(&mut config, &parse("prepend-rules: ['MATCH,DIRECT']\n")).expect("merge");
        assert_eq!(text(&config["rules"][0]), "MATCH,DIRECT");
    }

    #[test]
    fn merge_rejects_a_non_list_for_a_list_key() {
        let mut config = parse("rules: ['MATCH,PROXY']\n");
        let error = merge(&mut config, &parse("prepend-rules: nope\n")).expect_err("not a list");
        assert!(matches!(error, OverrideError::NotAListInPatch(key) if key == "prepend-rules"));
    }

    #[test]
    fn parse_resolves_merge_keys_and_accepts_an_empty_document() {
        let config = parse(
            "node: &node\n  type: ss\n  udp: true\nproxies:\n  - <<: *node\n    name: A\n  - <<: *node\n    name: B\n    udp: false\n",
        );
        let proxies = config["proxies"].as_sequence().expect("proxies");
        assert_eq!(proxies[0]["type"], Value::from("ss"));
        assert_eq!(proxies[0]["udp"], Value::Bool(true));
        // A key of the node's own wins over the merged one.
        assert_eq!(proxies[1]["udp"], Value::Bool(false));
        assert!(parse("").is_empty());
        assert!(parse_config("- just\n- a list\n").is_err());
    }

    #[test]
    fn parse_keeps_an_unquoted_ipv6_address_that_ends_in_colons() {
        // A plain scalar ending in `:` inside a flow collection: what the
        // libyaml-rs fork clash-lib builds against fixes.
        let config = parse(
            "dns:\n  nameserver: [2400:3200::1, 2400:3200::]\nproxies:\n  - {name: A, server: 2001:db8::, port: 443}\n",
        );
        assert_eq!(config["dns"]["nameserver"][1], Value::from("2400:3200::"));
        assert_eq!(config["proxies"][0]["server"], Value::from("2001:db8::"));
        assert_eq!(config["proxies"][0]["port"], Value::from(443));
    }

    #[test]
    fn the_app_owns_every_listener() {
        let mut config = parse(
            "port: 7890\nsocks-port: 7891\nredir-port: 7892\ntproxy-port: 7893\nmixed-port: 7894\n\
             listeners:\n  - {name: in, type: mixed, port: 7895}\n\
             external-controller: 0.0.0.0:9090\nexternal-ui: ui\n\
             tun: {enable: true, device: utun9}\ndns: {enable: true, listen: 0.0.0.0:53, nameserver: [1.1.1.1]}\n",
        );
        let settings = CoreSettings {
            mode: Mode::Global,
            mixed_port: Some(17_890),
            allow_lan: true,
            controller_ipc: r"\\.\pipe\test".into(),
            ..CoreSettings::default()
        };
        settings.apply(&mut config);

        for key in [
            "port",
            "socks-port",
            "redir-port",
            "tproxy-port",
            "listeners",
            "external-controller",
            "external-ui",
        ] {
            assert!(config.get(key).is_none(), "{key} survived");
        }
        assert_eq!(config["mixed-port"], Value::from(17_890));
        assert_eq!(
            config["external-controller-ipc"],
            Value::from(r"\\.\pipe\test")
        );
        assert_eq!(config["mode"], Value::from("global"));
        assert_eq!(config["allow-lan"], Value::Bool(true));
        // The profile's TUN settings stay, switched off; so do its resolvers.
        assert_eq!(config["tun"]["enable"], Value::Bool(false));
        assert_eq!(config["tun"]["device"], Value::from("utun9"));
        assert!(config["dns"].get("listen").is_none());
        assert_eq!(config["dns"]["nameserver"][0], Value::from("1.1.1.1"));
    }

    #[test]
    fn settings_without_a_proxy_port_serve_none() {
        let mut config = parse("mixed-port: 7890\n");
        CoreSettings {
            mixed_port: None,
            ..CoreSettings::default()
        }
        .apply(&mut config);
        assert!(config.get("mixed-port").is_none());
    }

    #[test]
    fn build_applies_global_then_profile_then_settings() {
        let profile = ProfileRef {
            id: "sub-1".into(),
            name: "Airport".into(),
        };
        let global = OverrideSet::new(
            "dns:\n  enable: true\n",
            OverrideRules {
                ops: vec![OverrideOp::FilterProxies {
                    include: None,
                    exclude: Some("剩余".into()),
                    exclude_types: vec![],
                }],
            },
        )
        .expect("global");
        let own = OverrideSet::new(
            "dns:\n  enable: false\nprepend-rules: ['DOMAIN,own.example,DIRECT']\n",
            OverrideRules {
                ops: vec![OverrideOp::PatchProxies {
                    matcher: Default::default(),
                    set: [(
                        "udp".to_owned(),
                        Some(core_model::config::Scalar::Bool(true)),
                    )]
                    .into_iter()
                    .collect(),
                }],
            },
        )
        .expect("own");
        let settings = CoreSettings {
            mixed_port: Some(17_890),
            controller_ipc: "/tmp/core.sock".into(),
            ..CoreSettings::default()
        };

        let built = build(&Input {
            profile: &profile,
            raw_yaml: "proxies:\n  - {name: HK-1, type: ss}\n  - {name: 剩余流量, type: ss}\n\
                       rules: ['MATCH,PROXY']\nexternal-controller: 0.0.0.0:9090\n",
            global: &global,
            profile_overrides: &own,
            settings: &settings,
        })
        .expect("build");

        assert_eq!(built.source, profile);
        let config = parse_config(&built.yaml).expect("the result parses");
        assert_eq!(names(&config, "proxies"), ["HK-1"]);
        assert_eq!(config["proxies"][0]["udp"], Value::Bool(true));
        // A profile's override wins over the global one.
        assert_eq!(config["dns"]["enable"], Value::Bool(false));
        assert_eq!(text(&config["rules"][0]), "DOMAIN,own.example,DIRECT");
        assert_eq!(config["mixed-port"], Value::from(17_890));
        assert!(config.get("external-controller").is_none());
        assert_eq!(
            config["external-controller-ipc"],
            Value::from("/tmp/core.sock")
        );
    }

    #[test]
    fn build_reports_what_an_override_rejected() {
        let profile = ProfileRef {
            id: "sub-1".into(),
            name: "Airport".into(),
        };
        let global = OverrideSet::new(
            "",
            OverrideRules {
                ops: vec![OverrideOp::AutoRegionGroups(
                    core_model::config::AutoRegionGroups {
                        target: Some("Missing".into()),
                        ..Default::default()
                    },
                )],
            },
        )
        .expect("global");
        let error = build(&Input {
            profile: &profile,
            raw_yaml: "",
            global: &global,
            profile_overrides: &OverrideSet::default(),
            settings: &CoreSettings::default(),
        })
        .expect_err("unknown target");
        assert!(
            error.to_string().contains("no group named \"Missing\""),
            "{error}"
        );
    }
}
