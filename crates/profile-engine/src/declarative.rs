//! The declarative override rules, applied to a parsed config.

use std::collections::{BTreeMap, HashSet};

use core_model::{
    OverrideOp, OverrideRules,
    config::{AutoRegionGroups, ProxyMatcher, Rule, RuleProvider, Scalar},
};
use regex::Regex;
use serde_yaml::{Mapping, Sequence, Value, mapping::Entry};

#[derive(Debug, thiserror::Error)]
pub enum OverrideError {
    #[error("{op}: invalid pattern: {source}")]
    Pattern {
        op: &'static str,
        #[source]
        source: regex::Error,
    },
    #[error("auto_region_groups: no group named {0:?} to add the generated groups to")]
    UnknownTarget(String),
    #[error("auto_region_groups: a group named {0:?} already exists")]
    DuplicateGroup(String),
    #[error("`{0}` is not a list")]
    NotAList(String),
    #[error("`{0}` in the override document is not a list")]
    NotAListInPatch(String),
    #[error("`{0}` is not a mapping")]
    NotAMapping(String),
    #[error("cannot write rule provider {0:?}: {1}")]
    Provider(String, String),
}

/// Apply `rules` to `config`, the top-level mapping of a config document.
pub fn apply(config: &mut Mapping, rules: &OverrideRules) -> Result<(), OverrideError> {
    for op in &rules.ops {
        match op {
            OverrideOp::FilterProxies {
                include,
                exclude,
                exclude_types,
            } => filter_proxies(
                config,
                include.as_deref(),
                exclude.as_deref(),
                exclude_types,
            ),
            OverrideOp::AutoRegionGroups(regions) => auto_region_groups(config, regions),
            OverrideOp::PatchProxies { matcher, set } => patch_proxies(config, matcher, set),
            OverrideOp::PrependRules { rules } => insert_rules(config, rules, true),
            OverrideOp::AppendRules { rules } => insert_rules(config, rules, false),
            OverrideOp::AddRuleProviders { providers } => add_rule_providers(config, providers),
        }?
    }
    Ok(())
}

/// Matches names by an optional `include` and an optional `exclude` pattern.
struct NameMatcher {
    include: Option<Regex>,
    exclude: Option<Regex>,
}

impl NameMatcher {
    fn new(
        op: &'static str,
        include: Option<&str>,
        exclude: Option<&str>,
    ) -> Result<Self, OverrideError> {
        let compile = |pattern: &str| {
            Regex::new(pattern).map_err(|source| OverrideError::Pattern { op, source })
        };
        Ok(Self {
            include: include.map(compile).transpose()?,
            exclude: exclude.map(compile).transpose()?,
        })
    }

    fn is_empty(&self) -> bool {
        self.include.is_none() && self.exclude.is_none()
    }

    fn matches(&self, name: &str) -> bool {
        if self.exclude.as_ref().is_some_and(|re| re.is_match(name)) {
            return false;
        }
        match &self.include {
            Some(re) => re.is_match(name),
            None => true,
        }
    }
}

fn field<'a>(item: &'a Value, key: &str) -> Option<&'a str> {
    item.as_mapping()?.get(key)?.as_str()
}

/// The list at `key` of `parent`, made when missing. A missing list is not an
/// error: prepending rules to a config that has none is meaningful.
pub(crate) fn list_mut<'a>(
    parent: &'a mut Mapping,
    key: &str,
) -> Result<&'a mut Sequence, OverrideError> {
    let slot = match parent.entry(Value::from(key)) {
        Entry::Occupied(mut entry) => {
            if entry.get().is_null() {
                entry.insert(Value::Sequence(Vec::new()));
            }
            entry.into_mut()
        }
        Entry::Vacant(entry) => entry.insert(Value::Sequence(Vec::new())),
    };
    slot.as_sequence_mut()
        .ok_or_else(|| OverrideError::NotAList(key.into()))
}

fn mapping_mut<'a>(parent: &'a mut Mapping, key: &str) -> Result<&'a mut Mapping, OverrideError> {
    let slot = match parent.entry(Value::from(key)) {
        Entry::Occupied(mut entry) => {
            if entry.get().is_null() {
                entry.insert(Value::Mapping(Mapping::new()));
            }
            entry.into_mut()
        }
        Entry::Vacant(entry) => entry.insert(Value::Mapping(Mapping::new())),
    };
    slot.as_mapping_mut()
        .ok_or_else(|| OverrideError::NotAMapping(key.into()))
}

fn filter_proxies(
    config: &mut Mapping,
    include: Option<&str>,
    exclude: Option<&str>,
    exclude_types: &[String],
) -> Result<(), OverrideError> {
    let matcher = NameMatcher::new("filter_proxies", include, exclude)?;
    if matcher.is_empty() && exclude_types.is_empty() {
        return Ok(());
    }
    let types: HashSet<String> = exclude_types
        .iter()
        .map(|kind| kind.to_ascii_lowercase())
        .collect();

    let Some(nodes) = config.get_mut("proxies").and_then(Value::as_sequence_mut) else {
        return Ok(());
    };
    let mut removed: HashSet<String> = HashSet::new();
    nodes.retain(|node| {
        let name = field(node, "name");
        // The matcher tells which names stay.
        let by_name = !matcher.is_empty() && !name.is_some_and(|name| matcher.matches(name));
        let by_type =
            field(node, "type").is_some_and(|kind| types.contains(&kind.to_ascii_lowercase()));
        let drop = by_name || by_type;
        if drop && let Some(name) = name {
            removed.insert(name.to_owned());
        }
        !drop
    });
    if removed.is_empty() {
        return Ok(());
    }

    let Some(groups) = config
        .get_mut("proxy-groups")
        .and_then(Value::as_sequence_mut)
    else {
        return Ok(());
    };
    for group in groups {
        let Some(members) = group
            .as_mapping_mut()
            .and_then(|group| group.get_mut("proxies"))
            .and_then(Value::as_sequence_mut)
        else {
            continue;
        };
        members.retain(|member| member.as_str().is_none_or(|name| !removed.contains(name)));
    }
    Ok(())
}

fn auto_region_groups(
    config: &mut Mapping,
    settings: &AutoRegionGroups,
) -> Result<(), OverrideError> {
    let regions: Vec<(&str, Regex)> = settings
        .regions
        .iter()
        .map(|region| {
            Regex::new(&region.include)
                .map(|re| (region.name.as_str(), re))
                .map_err(|source| OverrideError::Pattern {
                    op: "auto_region_groups",
                    source,
                })
        })
        .collect::<Result<_, _>>()?;

    // Owned: `config` is changed further down.
    let nodes: Vec<String> = config
        .get("proxies")
        .and_then(Value::as_sequence)
        .map(|nodes| {
            nodes
                .iter()
                .filter_map(|node| field(node, "name").map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();

    // A node joins the first region whose pattern fits it.
    let mut claimed: HashSet<&str> = HashSet::new();
    let mut built: Vec<(&str, Vec<String>)> = Vec::new();
    for (name, pattern) in &regions {
        let members: Vec<String> = nodes
            .iter()
            .filter(|node| pattern.is_match(node) && claimed.insert(node.as_str()))
            .cloned()
            .collect();
        if !members.is_empty() {
            built.push((name, members));
        }
    }
    if let Some(rest) = &settings.rest {
        let members: Vec<String> = nodes
            .iter()
            .filter(|node| !claimed.contains(node.as_str()))
            .cloned()
            .collect();
        if !members.is_empty() {
            built.push((rest.as_str(), members));
        }
    }

    // Checked before the early return: a wrong name is an error even when
    // there is nothing to add to it.
    if let Some(target) = &settings.target {
        let group = config
            .get_mut("proxy-groups")
            .and_then(Value::as_sequence_mut)
            .and_then(|groups| {
                groups
                    .iter_mut()
                    .filter_map(Value::as_mapping_mut)
                    .find(|group| {
                        group.get("name").and_then(Value::as_str) == Some(target.as_str())
                    })
            })
            .ok_or_else(|| OverrideError::UnknownTarget(target.clone()))?;
        let members: &mut Sequence = list_mut(group, "proxies")?;
        for (name, _) in &built {
            if !members.iter().any(|member| member.as_str() == Some(*name)) {
                members.push(Value::from(*name));
            }
        }
    }
    if built.is_empty() {
        return Ok(());
    }

    let existing = config
        .get("proxy-groups")
        .and_then(Value::as_sequence)
        .into_iter()
        .flatten()
        .filter_map(|group| field(group, "name"));
    for name in existing {
        if built.iter().any(|(built, _)| *built == name) {
            return Err(OverrideError::DuplicateGroup(name.to_owned()));
        }
    }

    let groups: &mut Sequence = list_mut(config, "proxy-groups")?;
    for (name, members) in built {
        let mut group = Mapping::new();
        group.insert(Value::from("name"), Value::from(name));
        group.insert(Value::from("type"), Value::from("url-test"));
        group.insert(Value::from("proxies"), Value::from(members));
        group.insert(Value::from("url"), Value::from(settings.url.as_str()));
        group.insert(
            Value::from("interval"),
            Value::Number(u64::from(settings.interval).into()),
        );
        group.insert(
            Value::from("tolerance"),
            Value::Number(u64::from(settings.tolerance).into()),
        );
        groups.push(Value::Mapping(group));
    }
    Ok(())
}

fn patch_proxies(
    config: &mut Mapping,
    matcher: &ProxyMatcher,
    set: &BTreeMap<String, Option<Scalar>>,
) -> Result<(), OverrideError> {
    let matcher = NameMatcher::new(
        "patch_proxies",
        matcher.include.as_deref(),
        matcher.exclude.as_deref(),
    )?;
    let Some(nodes) = config.get_mut("proxies").and_then(Value::as_sequence_mut) else {
        return Ok(());
    };
    for node in nodes.iter_mut().filter_map(Value::as_mapping_mut) {
        if !node
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|name| matcher.matches(name))
        {
            continue;
        }
        for (key, value) in set {
            match value {
                None => {
                    node.remove(key.as_str());
                }
                Some(value) => {
                    node.insert(Value::from(key.as_str()), yaml_value(value));
                }
            }
        }
    }
    Ok(())
}

fn yaml_value(scalar: &Scalar) -> Value {
    match scalar {
        Scalar::Bool(value) => Value::Bool(*value),
        Scalar::Int(value) => Value::Number((*value).into()),
        Scalar::Float(value) => Value::Number((*value).into()),
        Scalar::String(value) => Value::from(value.as_str()),
    }
}

fn insert_rules(config: &mut Mapping, rules: &[Rule], prepend: bool) -> Result<(), OverrideError> {
    let existing: &mut Sequence = list_mut(config, "rules")?;
    let present: HashSet<&str> = existing.iter().filter_map(Value::as_str).collect();
    let mut seen: HashSet<&str> = HashSet::new();
    // Collected before the list changes, so `present` no longer borrows it.
    let fresh: Vec<Value> = rules
        .iter()
        .filter_map(|rule| {
            let text = rule.0.trim();
            (!text.is_empty() && !present.contains(text) && seen.insert(text))
                .then(|| Value::from(text))
        })
        .collect();
    if prepend {
        existing.splice(0..0, fresh);
    } else {
        existing.extend(fresh);
    }
    Ok(())
}

fn add_rule_providers(
    config: &mut Mapping,
    providers: &BTreeMap<String, RuleProvider>,
) -> Result<(), OverrideError> {
    let target: &mut Mapping = mapping_mut(config, "rule-providers")?;
    for (name, provider) in providers {
        let value = serde_yaml::to_value(provider)
            .map_err(|error| OverrideError::Provider(name.clone(), error.to_string()))?;
        target.insert(Value::from(name.as_str()), value);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_model::config::{Region, RuleSetBehavior};

    fn config(yaml: &str) -> Mapping {
        serde_yaml::from_str(yaml).expect("config parses")
    }

    fn yaml(config: &Mapping) -> String {
        serde_yaml::to_string(config).expect("config serializes")
    }

    fn names(config: &Mapping, key: &str) -> Vec<String> {
        config
            .get(key)
            .and_then(Value::as_sequence)
            .into_iter()
            .flatten()
            .filter_map(|item| field(item, "name").map(str::to_owned))
            .collect()
    }

    fn rules(ops: Vec<OverrideOp>) -> OverrideRules {
        OverrideRules { ops }
    }

    const NODES: &str = "
proxies:
  - {name: HK-1, type: ss, server: a, port: 443}
  - {name: HK-2, type: ss, server: b, port: 443}
  - {name: JP-1, type: trojan, server: c, port: 443}
  - {name: US-1, type: ss, server: d, port: 443}
  - {name: 剩余流量：12G, type: ss, server: e, port: 443}
";

    #[test]
    fn filter_removes_nodes_and_their_group_references() {
        let mut config = config(&format!(
            "{NODES}proxy-groups:\n  - {{name: PROXY, type: select, proxies: [HK-1, 剩余流量：12G, JP-1, US-1]}}\n"
        ));
        apply(
            &mut config,
            &rules(vec![OverrideOp::FilterProxies {
                include: None,
                exclude: Some("剩余流量".into()),
                exclude_types: vec![],
            }]),
        )
        .expect("apply");
        assert_eq!(names(&config, "proxies"), ["HK-1", "HK-2", "JP-1", "US-1"]);
        assert_eq!(
            config["proxy-groups"][0]["proxies"],
            serde_yaml::from_str::<Value>("[HK-1, JP-1, US-1]").expect("yaml")
        );
    }

    #[test]
    fn filter_keeps_only_the_names_that_match_include() {
        let mut config = config(NODES);
        apply(
            &mut config,
            &rules(vec![OverrideOp::FilterProxies {
                include: Some("(?i)hk".into()),
                exclude: None,
                exclude_types: vec![],
            }]),
        )
        .expect("apply");
        assert_eq!(names(&config, "proxies"), ["HK-1", "HK-2"]);
    }

    #[test]
    fn filter_drops_whole_node_types_case_insensitively() {
        let mut config = config(NODES);
        apply(
            &mut config,
            &rules(vec![OverrideOp::FilterProxies {
                include: None,
                exclude: None,
                exclude_types: vec!["SS".into()],
            }]),
        )
        .expect("apply");
        assert_eq!(names(&config, "proxies"), ["JP-1"]);
    }

    #[test]
    fn filter_without_criteria_changes_nothing() {
        let mut config = config(NODES);
        let before = config.clone();
        apply(
            &mut config,
            &rules(vec![OverrideOp::FilterProxies {
                include: None,
                exclude: None,
                exclude_types: vec![],
            }]),
        )
        .expect("apply");
        assert_eq!(config, before);
    }

    #[test]
    fn filter_on_a_config_without_nodes_is_a_noop() {
        let mut config = config("rules: ['MATCH,DIRECT']\n");
        apply(
            &mut config,
            &rules(vec![OverrideOp::FilterProxies {
                include: None,
                exclude: Some("x".into()),
                exclude_types: vec![],
            }]),
        )
        .expect("apply");
        assert!(config.get("proxies").is_none());
    }

    #[test]
    fn filter_reports_an_invalid_pattern() {
        let mut config = config(NODES);
        let error = apply(
            &mut config,
            &rules(vec![OverrideOp::FilterProxies {
                include: Some("(".into()),
                exclude: None,
                exclude_types: vec![],
            }]),
        )
        .expect_err("invalid pattern");
        assert!(
            error
                .to_string()
                .starts_with("filter_proxies: invalid pattern"),
            "{error}"
        );
    }

    #[test]
    fn regions_are_url_test_groups_in_match_order() {
        let mut config = config(&format!(
            "{NODES}proxy-groups:\n  - {{name: PROXY, type: select, proxies: [DIRECT]}}\n"
        ));
        apply(
            &mut config,
            &rules(vec![OverrideOp::AutoRegionGroups(AutoRegionGroups {
                regions: vec![
                    Region {
                        name: "HK".into(),
                        include: "(?i)hong ?kong|HK".into(),
                    },
                    Region {
                        name: "JP".into(),
                        include: "(?i)japan|JP".into(),
                    },
                    Region {
                        name: "SG".into(),
                        include: "(?i)singapore|SG".into(),
                    },
                ],
                rest: Some("Others".into()),
                target: Some("PROXY".into()),
                ..AutoRegionGroups::default()
            })]),
        )
        .expect("apply");

        let groups = config["proxy-groups"].as_sequence().expect("groups");
        let group = |name: &str| {
            groups
                .iter()
                .find(|group| field(group, "name") == Some(name))
                .unwrap_or_else(|| panic!("no group {name}"))
        };
        let members = |name: &str| group(name)["proxies"].as_sequence().expect("members");

        // A region without nodes makes no group.
        assert_eq!(groups.len(), 4);
        assert_eq!(
            members("HK")
                .iter()
                .map(|m| m.as_str().unwrap())
                .collect::<Vec<_>>(),
            ["HK-1", "HK-2"]
        );
        assert_eq!(
            members("Others")
                .iter()
                .map(|m| m.as_str().unwrap())
                .collect::<Vec<_>>(),
            ["US-1", "剩余流量：12G"]
        );
        assert_eq!(group("JP")["type"], Value::from("url-test"));
        assert_eq!(group("JP")["interval"], Value::from(300));
        assert_eq!(group("JP")["tolerance"], Value::from(50));
        assert_eq!(
            group("JP")["url"],
            Value::from("https://www.gstatic.com/generate_204")
        );

        let selector = group("PROXY")["proxies"]
            .as_sequence()
            .expect("selector members");
        assert_eq!(
            selector
                .iter()
                .map(|m| m.as_str().unwrap())
                .collect::<Vec<_>>(),
            ["DIRECT", "HK", "JP", "Others"]
        );
    }

    #[test]
    fn region_groups_need_an_existing_target() {
        let mut config = config(&format!(
            "{NODES}proxy-groups:\n  - {{name: PROXY, type: select, proxies: [DIRECT]}}\n"
        ));
        let error = apply(
            &mut config,
            &rules(vec![OverrideOp::AutoRegionGroups(AutoRegionGroups {
                regions: vec![Region {
                    name: "HK".into(),
                    include: "HK".into(),
                }],
                target: Some("Nope".into()),
                ..AutoRegionGroups::default()
            })]),
        )
        .expect_err("unknown target");
        assert!(matches!(error, OverrideError::UnknownTarget(name) if name == "Nope"));
        // Nothing was added.
        assert_eq!(names(&config, "proxy-groups"), ["PROXY"]);
    }

    #[test]
    fn region_groups_cannot_shadow_a_group() {
        let mut config = config(&format!(
            "{NODES}proxy-groups:\n  - {{name: HK, type: select, proxies: [DIRECT]}}\n"
        ));
        let error = apply(
            &mut config,
            &rules(vec![OverrideOp::AutoRegionGroups(AutoRegionGroups {
                regions: vec![Region {
                    name: "HK".into(),
                    include: "HK".into(),
                }],
                ..AutoRegionGroups::default()
            })]),
        )
        .expect_err("duplicate group");
        assert!(matches!(error, OverrideError::DuplicateGroup(name) if name == "HK"));
    }

    #[test]
    fn region_groups_are_added_when_the_config_has_none() {
        let mut config = config(NODES);
        apply(
            &mut config,
            &rules(vec![OverrideOp::AutoRegionGroups(AutoRegionGroups {
                regions: vec![Region {
                    name: "HK".into(),
                    include: "^HK".into(),
                }],
                ..AutoRegionGroups::default()
            })]),
        )
        .expect("apply");
        assert_eq!(names(&config, "proxy-groups"), ["HK"]);
    }

    #[test]
    fn patch_sets_and_removes_fields_on_matching_nodes() {
        let mut config = config(NODES);
        let mut set = BTreeMap::new();
        set.insert("udp".into(), Some(Scalar::Bool(true)));
        set.insert("skip-cert-verify".into(), Some(Scalar::Bool(true)));
        set.insert("port".into(), Some(Scalar::Int(8443)));
        set.insert("sni".into(), None);
        apply(
            &mut config,
            &rules(vec![OverrideOp::PatchProxies {
                matcher: ProxyMatcher {
                    include: Some("^HK-".into()),
                    exclude: None,
                },
                set,
            }]),
        )
        .expect("apply");

        let nodes = config["proxies"].as_sequence().expect("nodes");
        let node = |name: &str| {
            nodes
                .iter()
                .find(|n| field(n, "name") == Some(name))
                .expect("node")
        };
        assert_eq!(node("HK-1")["udp"], Value::Bool(true));
        assert_eq!(node("HK-2")["udp"], Value::Bool(true));
        assert_eq!(node("HK-1")["port"], Value::from(8443));
        assert!(node("HK-1").get("sni").is_none());
        assert!(node("JP-1").get("udp").is_none());
        assert_eq!(node("JP-1")["port"], Value::from(443));
    }

    #[test]
    fn rules_are_prepended_and_appended_without_duplicates() {
        let mut config = config("rules:\n  - DOMAIN,a.example,DIRECT\n  - MATCH,PROXY\n");
        let rule = |text: &str| Rule(text.into());
        apply(
            &mut config,
            &rules(vec![
                OverrideOp::PrependRules {
                    rules: vec![
                        rule("DOMAIN,b.example,DIRECT"),
                        rule("DOMAIN,a.example,DIRECT"),
                    ],
                },
                OverrideOp::AppendRules {
                    rules: vec![rule("  DOMAIN,c.example,DIRECT  "), rule("MATCH,PROXY")],
                },
            ]),
        )
        .expect("apply");

        let lines = |config: &Mapping| -> Vec<String> {
            config["rules"]
                .as_sequence()
                .expect("rules")
                .iter()
                .map(|rule| rule.as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(
            lines(&config),
            [
                "DOMAIN,b.example,DIRECT",
                "DOMAIN,a.example,DIRECT",
                "MATCH,PROXY",
                "DOMAIN,c.example,DIRECT",
            ]
        );
    }

    #[test]
    fn rules_on_a_config_without_rules_make_the_list() {
        let mut config = config("{}\n");
        apply(
            &mut config,
            &rules(vec![OverrideOp::AppendRules {
                rules: vec![Rule("MATCH,DIRECT".into())],
            }]),
        )
        .expect("apply");
        // The library writes a list's items at the key's own indentation.
        assert_eq!(yaml(&config), "rules:\n- MATCH,DIRECT\n");
    }

    #[test]
    fn rule_providers_are_written_in_the_core_format() {
        let mut config = config("{}\n");
        let mut providers = BTreeMap::new();
        providers.insert(
            "cn-domain".into(),
            RuleProvider::Http {
                url: "https://example.com/cn.yaml".into(),
                interval: Some(86_400),
                behavior: RuleSetBehavior::Domain,
                format: None,
            },
        );
        apply(
            &mut config,
            &rules(vec![OverrideOp::AddRuleProviders { providers }]),
        )
        .expect("apply");
        assert_eq!(
            yaml(&config),
            "rule-providers:\n  cn-domain:\n    type: http\n    url: https://example.com/cn.yaml\n    interval: 86400\n    behavior: domain\n"
        );
    }

    #[test]
    fn a_list_that_is_not_a_list_is_an_error() {
        let mut config = config("rules: nope\n");
        let error = apply(
            &mut config,
            &rules(vec![OverrideOp::AppendRules {
                rules: vec![Rule("MATCH,DIRECT".into())],
            }]),
        )
        .expect_err("not a list");
        assert!(matches!(error, OverrideError::NotAList(key) if key == "rules"));
    }

    #[test]
    fn ops_run_in_order() {
        let mut config = config(NODES);
        apply(
            &mut config,
            &rules(vec![
                OverrideOp::FilterProxies {
                    include: None,
                    exclude: Some("剩余".into()),
                    exclude_types: vec![],
                },
                OverrideOp::AutoRegionGroups(AutoRegionGroups {
                    regions: vec![Region {
                        name: "HK".into(),
                        include: "HK".into(),
                    }],
                    rest: Some("Others".into()),
                    ..AutoRegionGroups::default()
                }),
            ]),
        )
        .expect("apply");
        let groups = config["proxy-groups"].as_sequence().expect("groups");
        let others = groups
            .iter()
            .find(|group| field(group, "name") == Some("Others"))
            .expect("Others");
        assert_eq!(
            others["proxies"].as_sequence().expect("members").len(),
            2,
            "the filtered node is not grouped: {}",
            yaml(&config)
        );
    }
}
