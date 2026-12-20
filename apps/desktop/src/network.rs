//! Session-scoped desktop proxy settings and the app-owned TUN overlay.
use core_model::{CoreError, EffectiveConfig, Mode, Result};
use profile_engine::ConfigValidator;
use std::process::Command;

const ROOT: &str = "org.gnome.system.proxy";
type Key = (&'static str, &'static str);
const MODE: Key = (ROOT, "mode");
const HTTP: &str = "org.gnome.system.proxy.http";
fn targets(port: &str) -> [(Key, &str); 8] {
    [
        ((HTTP, "use-authentication"), "false"),
        ((HTTP, "host"), "'127.0.0.1'"),
        ((HTTP, "port"), port),
        (("org.gnome.system.proxy.https", "host"), "'127.0.0.1'"),
        (("org.gnome.system.proxy.https", "port"), port),
        (("org.gnome.system.proxy.socks", "host"), "'127.0.0.1'"),
        (("org.gnome.system.proxy.socks", "port"), port),
        (MODE, "'manual'"),
    ]
}

#[derive(Default)]
pub struct DesktopProxy {
    changes: Vec<(Key, String, String)>,
    #[cfg(test)]
    test_dir: Option<tempfile::TempDir>,
}

impl DesktopProxy {
    pub fn active(&self) -> bool {
        !self.changes.is_empty()
    }
    fn settings(&self, (schema, key): Key, value: Option<&str>) -> Result<String> {
        if !cfg!(target_os = "linux") {
            return Err(CoreError::other("当前系统尚未支持桌面代理"));
        }
        let mut cmd = Command::new("gsettings");
        #[cfg(test)]
        {
            let dir = self
                .test_dir
                .as_ref()
                .expect("tests must isolate GSettings");
            cmd.env("GSETTINGS_BACKEND", "keyfile")
                .env("XDG_CONFIG_HOME", dir.path());
        }
        cmd.args([if value.is_some() { "set" } else { "get" }, schema, key]);
        if let Some(value) = value {
            cmd.arg(value);
        }
        let out = cmd
            .output()
            .map_err(|_| CoreError::other("无法运行 gsettings"))?;
        if !out.status.success() {
            return Err(CoreError::other(format!(
                "无法访问桌面代理设置 {schema}.{key}"
            )));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }
    fn write(&self, key: Key, value: &str) -> Result<()> {
        self.settings(key, Some(value))?;
        if self.settings(key, None)? != value {
            return Err(CoreError::other(
                "桌面代理设置未生效，请检查 GSettings 会话",
            ));
        }
        Ok(())
    }
    pub fn enable(&mut self, port: u16) -> Result<()> {
        if self.active() {
            return Ok(());
        }
        let port = port.to_string();
        let mut plan = Vec::new();
        for (key, value) in targets(&port) {
            let old = self.settings(key, None)?;
            if old != value {
                plan.push((key, old, value));
            }
        }
        if plan.is_empty() {
            return Err(CoreError::other("桌面已由其他设置指向本地代理"));
        }
        for (key, old, value) in plan {
            self.changes.push((key, old, value.to_owned()));
            if let Err(error) = self.write(key, value) {
                self.restore()?;
                return Err(error);
            }
        }
        Ok(())
    }
    pub fn restore(&mut self) -> Result<()> {
        // Undo in reverse order, leaving subsequent user changes untouched.
        while let Some((key, old, applied)) = self.changes.last() {
            if self.settings(*key, None)? == *applied {
                self.write(*key, old)?;
            }
            self.changes.pop();
        }
        Ok(())
    }
}
impl Drop for DesktopProxy {
    fn drop(&mut self) {
        if let Err(error) = self.restore() {
            eprintln!("{error}");
        }
    }
}

pub fn check_tun() -> Result<()> {
    if !cfg!(target_os = "linux") {
        return Err(CoreError::other("当前仅支持 Linux TUN"));
    }
    check_linux_tun(
        std::path::Path::new("/dev/net/tun"),
        std::path::Path::new("/proc/self/status"),
    )
}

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
    map.insert("mixed-port".into(), prefs.port.into());
    map.insert(
        "log-level".into(),
        serde_yaml::to_value(prefs.level).map_err(CoreError::other)?,
    );
    prefs.kernel.validate(prefs.port)?;
    prefs.kernel.apply(&mut map, tun)?;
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

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    #[test]
    fn isolated_proxy_round_trip() {
        let mut p = DesktopProxy::default();
        p.test_dir = Some(tempfile::tempdir().unwrap());
        let host = (HTTP, "host");
        p.write(host, "'before'").unwrap();
        p.enable(17891).unwrap();
        for (key, value) in targets("17891") {
            assert_eq!(p.settings(key, None).unwrap(), value);
        }
        p.write((HTTP, "port"), "8100").unwrap();
        p.restore().unwrap();
        assert_eq!(p.settings(host, None).unwrap(), "'before'");
        assert_eq!(p.settings((HTTP, "port"), None).unwrap(), "8100");
        assert_eq!(p.settings(MODE, None).unwrap(), "'none'");
    }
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
