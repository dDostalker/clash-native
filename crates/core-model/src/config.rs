//! The config the core is handed, and the declarative rules that shape it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A profile as the user knows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileRef {
    pub id: String,
    pub name: String,
}

/// A config ready for the core: YAML text that the core parses itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveConfig {
    pub source: ProfileRef,
    pub yaml: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Rule,
    Global,
    Direct,
}

/// Rules that take the place of a script: they edit a config without running
/// arbitrary code, so the result can be validated before it reaches the core.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OverrideRules {
    /// Applied to the config in order.
    pub ops: Vec<OverrideOp>,
}

/// One edit of a config. Patterns are Rust regular expressions matched on
/// node names.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum OverrideOp {
    /// Remove the proxy nodes that match, from `proxies` and from every group.
    FilterProxies {
        #[serde(default)]
        include: Option<String>,
        #[serde(default)]
        exclude: Option<String>,
        /// Node types to remove as well, e.g. `ss`.
        #[serde(default)]
        exclude_types: Vec<String>,
    },
    /// Build one `url-test` group per region out of the proxy nodes.
    AutoRegionGroups(AutoRegionGroups),
    /// Set fields on the matching proxy nodes; `null` removes the field.
    PatchProxies {
        #[serde(default)]
        matcher: ProxyMatcher,
        set: BTreeMap<String, Option<Scalar>>,
    },
    /// Put rules before the config's own rules, skipping ones already there.
    PrependRules { rules: Vec<Rule> },
    /// Put rules after the config's own rules, skipping ones already there.
    AppendRules { rules: Vec<Rule> },
    /// Add rule providers, replacing ones of the same name.
    AddRuleProviders {
        providers: BTreeMap<String, RuleProvider>,
    },
}

/// Selects proxy nodes by name. A node is selected when it matches `include`,
/// if set, and does not match `exclude`.
/// Selects proxy nodes by name. A node is selected when it matches `include`,
/// if set, and does not match `exclude`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProxyMatcher {
    pub include: Option<String>,
    pub exclude: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AutoRegionGroups {
    /// Regions in match order: a node joins the first whose pattern fits.
    pub regions: Vec<Region>,
    /// A group for the nodes no region claimed; absent leaves them alone.
    pub rest: Option<String>,
    /// An existing group that lists the generated groups.
    pub target: Option<String>,
    /// The URL the generated groups test against.
    pub url: String,
    /// Seconds between tests.
    pub interval: u32,
    /// Milliseconds within which a faster node does not replace the current one.
    pub tolerance: u32,
}

impl Default for AutoRegionGroups {
    fn default() -> Self {
        Self {
            regions: Vec::new(),
            rest: None,
            target: None,
            url: "https://www.gstatic.com/generate_204".into(),
            interval: 300,
            tolerance: 50,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Region {
    /// The generated group's name.
    pub name: String,
    /// Pattern matching the nodes of this region.
    pub include: String,
}

/// A field value: what a proxy node's fields are made of.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Scalar {
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
}

/// A rule line exactly as the core reads it, e.g. `DOMAIN-SUFFIX,example.com,DIRECT`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Rule(pub String);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleSetBehavior {
    Domain,
    IpCidr,
    Classical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleSetFormat {
    Yaml,
    Text,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum RuleProvider {
    /// Fetched from `url` and cached by the core.
    Http {
        url: String,
        /// Seconds between refreshes; absent leaves the core's default.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interval: Option<u64>,
        behavior: RuleSetBehavior,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        format: Option<RuleSetFormat>,
    },
}
