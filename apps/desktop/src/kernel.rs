//! Desktop overrides are applied only to the runtime copy of a profile.
use core_model::{CoreError, Result};
use serde::{Deserialize, Serialize};
use serde_yaml::{Mapping, Value};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Resolver {
    #[default]
    Profile,
    System,
    Cloudflare,
    Google,
    Ali,
    Tencent,
    Quad9,
}

impl Resolver {
    pub fn upstream(self) -> Option<(&'static str, &'static str)> {
        Some(match self {
            Self::Profile | Self::System => return None,
            Self::Cloudflare => ("https://cloudflare-dns.com/dns-query", "1.1.1.1"),
            Self::Google => ("https://dns.google/dns-query", "8.8.8.8"),
            Self::Ali => ("https://dns.alidns.com/dns-query", "223.5.5.5"),
            Self::Tencent => ("https://doh.pub/dns-query", "119.29.29.29"),
            Self::Quad9 => ("https://dns.quad9.net/dns-query", "9.9.9.9"),
        })
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Enhanced {
    #[default]
    Profile,
    Normal,
    RedirHost,
    FakeIp,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub http: Option<u16>,
    pub socks: Option<u16>,
    pub ipv6: Option<bool>,
    pub keep_alive: Option<bool>,
    pub unified_delay: Option<bool>,
    pub resolver: Resolver,
    pub enhanced: Enhanced,
    pub use_hosts: Option<bool>,
    pub respect_rules: Option<bool>,
    pub dns_port: Option<u16>,
    pub mtu: Option<u16>,
    pub manual_routes: bool,
    pub bypass_private: bool,
    pub intercept_dns: bool,
    pub tcp_kib: Option<u16>,
    pub anytls_kib: Option<u16>,
    pub closed_flows: Option<u16>,
}

fn section<'a>(map: &'a mut Mapping, key: &str) -> Result<&'a mut Mapping> {
    let v = map
        .entry(Value::from(key))
        .or_insert_with(|| Value::Mapping(Mapping::new()));
    v.as_mapping_mut()
        .ok_or_else(|| CoreError::other(format!("{key} 格式错误")))
}

impl Options {
    pub fn validate(self, mixed: u16) -> Result<()> {
        let ports = [Some(mixed), self.http, self.socks, self.dns_port];
        for (i, port) in ports.iter().enumerate() {
            if let Some(n) = port {
                if *n == 0 {
                    return Err(CoreError::other("端口范围为 1–65535"));
                }
                if ports[..i].contains(port) {
                    return Err(CoreError::other(format!("端口 {n} 重复")));
                }
            }
        }
        if self.mtu.is_some_and(|v| !(1280..=9000).contains(&v))
            || [self.tcp_kib, self.anytls_kib]
                .into_iter()
                .flatten()
                .any(|v| !(1..=256).contains(&v))
            || self.closed_flows.is_some_and(|v| v > 5000)
        {
            return Err(CoreError::other("MTU、缓冲区或连接历史上限无效"));
        }
        Ok(())
    }

    pub fn apply(self, map: &mut Mapping, tun: bool) -> Result<()> {
        for (key, port) in [("port", self.http), ("socks-port", self.socks)] {
            if let Some(port) = port {
                map.insert(key.into(), port.into());
            }
        }
        for (key, value) in [
            ("ipv6", self.ipv6),
            ("unified-delay", self.unified_delay),
            ("disable-keep-alive", self.keep_alive.map(|v| !v)),
        ] {
            if let Some(value) = value {
                map.insert(key.into(), value.into());
            }
        }
        if self.resolver != Resolver::Profile
            || self.ipv6.is_some()
            || self.dns_port.is_some()
            || self.enhanced != Enhanced::Profile
            || self.use_hosts.is_some()
            || self.respect_rules.is_some()
        {
            let dns = section(map, "dns")?;
            if let Some((url, bootstrap)) = self.resolver.upstream() {
                dns.insert("enable".into(), true.into());
                for (key, server) in [
                    ("nameserver", url),
                    ("default-nameserver", bootstrap),
                    ("proxy-server-nameserver", url),
                ] {
                    dns.insert(key.into(), Value::Sequence(vec![server.into()]));
                }
            } else if self.resolver == Resolver::System {
                dns.insert("enable".into(), false.into());
            }
            for (key, value) in [
                ("ipv6", self.ipv6),
                ("use-hosts", self.use_hosts),
                ("respect-rules", self.respect_rules),
            ] {
                if let Some(value) = value {
                    dns.insert(key.into(), value.into());
                }
            }
            if self.enhanced != Enhanced::Profile {
                dns.insert(
                    "enhanced-mode".into(),
                    serde_yaml::to_value(self.enhanced).map_err(CoreError::other)?,
                );
            }
            if let Some(port) = self.dns_port {
                if dns.get("enable").and_then(Value::as_bool) == Some(true) {
                    let addr = format!("127.0.0.1:{port}");
                    let mut listen = Mapping::new();
                    listen.insert("udp".into(), addr.clone().into());
                    listen.insert("tcp".into(), addr.into());
                    dns.insert("listen".into(), Value::Mapping(listen));
                }
            }
        }
        for (key, value) in [
            ("tcp-buffer-size", self.tcp_kib.map(|n| u32::from(n) * 1024)),
            (
                "anytls-duplex-buffer-size",
                self.anytls_kib.map(|n| u32::from(n) * 1024),
            ),
            ("closed-flows-cap", self.closed_flows.map(u32::from)),
        ] {
            if let Some(n) = value {
                section(map, "experimental")?.insert(key.into(), n.into());
            }
        }
        // Never inherit a device path, routing marks or routes from a subscription.
        let mut device = Mapping::new();
        device.insert("enable".into(), tun.into());
        device.insert("auto-route".into(), (!self.manual_routes).into());
        if let Some(mtu) = self.mtu {
            device.insert("mtu".into(), mtu.into());
        }
        if self.bypass_private && !self.manual_routes {
            device.insert(
                "route-exclude-address".into(),
                Value::Sequence(
                    ["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16"]
                        .into_iter()
                        .map(Value::from)
                        .collect(),
                ),
            );
        }
        if self.intercept_dns {
            let enabled = map
                .get("dns")
                .and_then(|v| v.get("enable"))
                .and_then(Value::as_bool)
                == Some(true);
            if tun && !enabled {
                return Err(CoreError::other("TUN 接管 DNS 需要启用内核 DNS"));
            }
            device.insert("dns-hijack".into(), Value::Sequence(vec!["any:53".into()]));
        }
        map.insert("tun".into(), Value::Mapping(device));
        Ok(())
    }
}

/// In-memory overlay on the current profile only. Controller, listeners and
/// device settings are always owned by the desktop UI.
pub fn patch(path: &std::path::Path) -> Result<Mapping> {
    let yaml = crate::import::local_yaml(path)?;
    let patch = profile_engine::parse_config(&yaml)
        .map_err(|_| CoreError::other("覆盖文件应为 YAML 键值映射"))?;
    if patch.is_empty() {
        return Err(CoreError::other("覆盖文件为空"));
    }
    for (key, v) in &patch {
        match key.as_str().unwrap_or_default() {
            "dns" if v.as_mapping().is_some_and(|d| !d.contains_key("listen")) => {}
            "hosts"
            | "proxies"
            | "proxy-groups"
            | "proxy-providers"
            | "rules"
            | "rule-providers"
            | "prepend-rules"
            | "append-rules"
            | "prepend-proxies"
            | "append-proxies"
            | "prepend-proxy-groups"
            | "append-proxy-groups"
            | "experimental"
            | "profile"
            | "ipv6"
            | "interface"
            | "routing-mark"
            | "disable-keep-alive"
            | "unified-delay"
            | "mmdb"
            | "mmdb-download-url"
            | "asn-mmdb"
            | "asn-mmdb-download-url"
            | "geosite"
            | "geosite-download-url" => {}
            "dns" => return Err(CoreError::other("DNS 覆盖应为映射，监听端口由应用管理")),
            _ => {
                return Err(CoreError::other(
                    "包含不支持的覆盖项，端口、控制器、模式、日志和 TUN 请在应用中设置",
                ));
            }
        }
    }
    Ok(patch)
}

pub fn profile_dns(config: &core_model::EffectiveConfig, patch: Option<&Mapping>) -> bool {
    let get = |m: &Mapping| m.get("dns")?.get("enable")?.as_bool();
    patch
        .and_then(get)
        .or_else(|| {
            profile_engine::parse_config(&config.yaml)
                .ok()
                .and_then(|m| get(&m))
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Preferences, config, network};
    use core_model::Mode;

    #[test]
    fn advanced_runtime_options_are_accepted_by_core() {
        let dir = tempfile::tempdir().unwrap();
        let base = config(dir.path(), 7890).unwrap();
        for resolver in [
            Resolver::Cloudflare,
            Resolver::Google,
            Resolver::Ali,
            Resolver::Tencent,
            Resolver::Quad9,
        ] {
            let kernel = Options {
                http: Some(7891),
                socks: Some(7892),
                ipv6: Some(true),
                keep_alive: Some(true),
                unified_delay: Some(true),
                resolver,
                enhanced: Enhanced::FakeIp,
                dns_port: Some(1053),
                use_hosts: Some(true),
                respect_rules: Some(true),
                mtu: Some(1400),
                intercept_dns: true,
                bypass_private: true,
                tcp_kib: Some(64),
                anytls_kib: Some(32),
                closed_flows: Some(200),
                ..Default::default()
            };
            let runtime = network::overlay(
                &base,
                true,
                Mode::Rule,
                Preferences {
                    kernel,
                    ..Default::default()
                },
                None,
            )
            .unwrap();
            let m = profile_engine::parse_config(&runtime.yaml).unwrap();
            assert_eq!(m["port"], 7891);
            assert_eq!(m["socks-port"], 7892);
            assert_eq!(m["bind-address"], "127.0.0.1");
            assert_eq!(m["dns"]["listen"]["tcp"], "127.0.0.1:1053");
            assert_eq!(m["dns"]["nameserver"][0], resolver.upstream().unwrap().0);
            assert_eq!(m["dns"]["enhanced-mode"], "fake-ip");
            assert_eq!(m["disable-keep-alive"], false);
            assert_eq!(m["tun"]["mtu"], 1400);
            assert_eq!(m["tun"]["dns-hijack"][0], "any:53");
            assert_eq!(m["experimental"]["tcp-buffer-size"], 65536);
        }
    }

    #[test]
    fn profile_overrides_and_conflicts() {
        let mut m=profile_engine::parse_config("dns: {enable: true, nameserver: [1.1.1.1], use-hosts: false}\ntun: {device: untrusted}\nipv6: true").unwrap();
        let before = m.clone();
        Options::default().apply(&mut m, false).unwrap();
        assert_eq!(m["dns"], before["dns"]);
        assert_eq!(m["ipv6"], true);
        assert!(m["tun"].get("device").is_none());
        assert!(
            Options {
                http: Some(7890),
                ..Default::default()
            }
            .validate(7890)
            .is_err()
        );
        assert!(
            Options {
                socks: Some(1053),
                dns_port: Some(1053),
                ..Default::default()
            }
            .validate(7890)
            .is_err()
        );
        assert!(
            Options {
                intercept_dns: true,
                resolver: Resolver::System,
                ..Default::default()
            }
            .apply(&mut m, true)
            .is_err()
        );
    }

    #[test]
    fn overlay_is_scoped_and_protects_app_listeners() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("patch.yaml");
        let base = config(dir.path(), 7890).unwrap();
        for yaml in [
            "dns: {listen: '0.0.0.0:53'}",
            "tun: {enable: true}",
            "external-controller: 0.0.0.0:9090",
            "mixed-port: 8888",
            "listeners: []",
        ] {
            std::fs::write(&path, yaml).unwrap();
            assert!(patch(&path).is_err());
        }
        std::fs::write(&path,"prepend-rules: ['DOMAIN,example.org,REJECT']\ndns: {enable: true, nameserver: [1.1.1.1]}").unwrap();
        let changes = patch(&path).unwrap();
        assert!(profile_dns(&base, Some(&changes)));
        let cfg = network::overlay(
            &base,
            false,
            Mode::Rule,
            Preferences::default(),
            Some(&changes),
        )
        .unwrap();
        let map = profile_engine::parse_config(&cfg.yaml).unwrap();
        assert_eq!(map["rules"][0], "DOMAIN,example.org,REJECT");
        assert_eq!(map["rules"][1], "MATCH,DIRECT");
        assert!(!base.yaml.contains("example.org"));
        assert!(!profile_dns(&base, None));
    }
}
