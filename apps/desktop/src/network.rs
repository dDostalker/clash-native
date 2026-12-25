//! Session-scoped desktop proxy settings and the app-owned TUN overlay.
use core_model::{CoreError, EffectiveConfig, Mode, Result};
use profile_engine::ConfigValidator;

#[cfg(any(windows, target_os = "macos"))]
pub use desktop_platform::check_tun;

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub fn check_tun() -> Result<()> {
    Err(CoreError::other("当前平台不支持 TUN"))
}

#[cfg(target_os = "linux")]
pub fn check_tun() -> Result<()> {
    check_linux_tun(
        std::path::Path::new("/dev/net/tun"),
        std::path::Path::new("/proc/self/status"),
    )
}

#[cfg(target_os = "linux")]
fn check_linux_tun(device: &std::path::Path, status_path: &std::path::Path) -> Result<()> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(device)
        .map_err(|_| CoreError::other("无法访问 /dev/net/tun，请检查设备和权限"))?;
    let status = std::fs::read_to_string(status_path)?;
    let caps = status
        .lines()
        .find_map(|s| s.strip_prefix("CapEff:"))
        .and_then(|s| u64::from_str_radix(s.trim(), 16).ok())
        .unwrap_or_default();
    if caps & (1 << 12) == 0 {
        return Err(CoreError::other("启用 TUN 需要 CAP_NET_ADMIN 权限"));
    }
    Ok(())
}

fn manual_health_checks(map: &mut serde_yaml::Mapping) {
    if let Some(groups) = map.get_mut("proxy-groups").and_then(|v| v.as_sequence_mut()) {
        for group in groups.iter_mut().filter_map(|v| v.as_mapping_mut()) {
            if matches!(group.get("type").and_then(|v| v.as_str()),
                Some("url-test" | "fallback" | "load-balance" | "smart")) {
                group.insert("interval".into(), 0.into());
            }
        }
    }
    // Missing health-check defaults to 300s. The provider's own interval refreshes its data.
    if let Some(providers) = map.get_mut("proxy-providers").and_then(|v| v.as_mapping_mut()) {
        for provider in providers.values_mut().filter_map(|v| v.as_mapping_mut()) {
            let mut check = provider.get("health-check").and_then(|v| v.as_mapping()).cloned().unwrap_or_default();
            check.insert("enable".into(), false.into());
            check.insert("interval".into(), 0.into());
            provider.insert("health-check".into(), serde_yaml::Value::Mapping(check));
        }
    }
}

pub fn overlay(
    base: &EffectiveConfig,
    tun: bool,
    mode: Mode,
    prefs: crate::Preferences,
    patch: Option<&serde_yaml::Mapping>,
) -> Result<EffectiveConfig> {
    let mut map = profile_engine::parse_config(&base.yaml).map_err(CoreError::other)?;
    if let Some(patch) = patch {
        profile_engine::pipeline::merge(&mut map, patch)
            .map_err(|_| CoreError::other("无法合并覆盖项，请检查列表和字段类型"))?;
    }
    map.insert("allow-lan".into(), prefs.allow_lan.into());
    map.insert(
        "bind-address".into(),
        if prefs.allow_lan {
            "0.0.0.0"
        } else {
            "127.0.0.1"
        }
        .into(),
    );
    map.insert("mixed-port".into(), prefs.port.into());
    map.insert(
        "log-level".into(),
        serde_yaml::to_value(prefs.level).map_err(CoreError::other)?,
    );
    prefs.kernel.validate(prefs.port)?;
    prefs.kernel.apply(&mut map, tun)?;
    manual_health_checks(&mut map);
    map.insert(
        "mode".into(),
        serde_yaml::to_value(mode).map_err(CoreError::other)?,
    );
    let yaml = serde_yaml::to_string(&map).map_err(CoreError::other)?;
    core_clash::CoreValidator
        .validate(&yaml)
        .map_err(|_| CoreError::other("内核无法加载网络配置"))?;
    Ok(EffectiveConfig {
        yaml,
        source: base.source.clone(),
    })
}

#[test]
fn manual_checks_preserve_provider_refresh_and_test_urls() {
    let mut map = profile_engine::parse_config("proxy-groups:
  - {type: url-test, interval: 60, url: 'https://example.org'}
  - {type: fallback}
  - {type: load-balance}
  - {type: smart}
proxy-providers:
  a: {interval: 3600}
  b: {health-check: {enable: true, interval: 30, url: 'https://example.org'}}").unwrap();
    manual_health_checks(&mut map);
    for group in map["proxy-groups"].as_sequence().unwrap() {
        assert_eq!(group["interval"].as_u64(), Some(0));
    }
    let providers = &map["proxy-providers"];
    for key in ["a", "b"] {
        assert_eq!(providers[key]["health-check"]["enable"].as_bool(), Some(false));
    }
    assert_eq!(providers["a"]["interval"].as_u64(), Some(3600));
    assert_eq!(providers["b"]["health-check"]["url"], "https://example.org");
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    #[test]
    fn tun_preflight_rejects_missing_device_and_missing_capability() {
        let dir = tempfile::tempdir().unwrap();
        let device = dir.path().join("device");
        let status = dir.path().join("status");
        std::fs::write(&status, "CapEff: 0000000000000000").unwrap();
        assert!(
            check_linux_tun(&device, &status)
                .unwrap_err()
                .to_string()
                .contains("/dev/net/tun")
        );
        std::fs::write(&device, "").unwrap();
        assert!(
            check_linux_tun(&device, &status)
                .unwrap_err()
                .to_string()
                .contains("CAP_NET_ADMIN")
        );
        std::fs::write(&status, "CapEff: 0000000000001000").unwrap();
        check_linux_tun(&device, &status).unwrap();
    }
    #[test]
    fn tun_config_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let base = crate::config(dir.path(), 7890).unwrap();
        for enabled in [true, false] {
            let cfg = overlay(
                &base,
                enabled,
                Mode::Global,
                crate::Preferences {
                    port: 17891,
                    level: core_model::LogLevel::Debug,
                    ..Default::default()
                },
                None,
            )
            .unwrap();
            let map = profile_engine::parse_config(&cfg.yaml).unwrap();
            assert_eq!(map["mixed-port"].as_u64(), Some(17891));
            assert_eq!(map["log-level"].as_str(), Some("debug"));
            assert_eq!(map["tun"]["enable"].as_bool(), Some(enabled));
            assert_eq!(map["mode"].as_str(), Some("global"));
        }
    }
}
