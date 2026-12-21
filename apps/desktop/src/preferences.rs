use core_model::{CoreError, LogLevel, Mode, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Probe {
    #[default]
    Google,
    Cloudflare,
    Apple,
    Microsoft,
    GitHub,
    YouTube,
    Bing,
    Wikipedia,
    Amazon,
    Netflix,
    Baidu,
    Bilibili,
}

impl Probe {
    pub const ALL: [Self; 12] = [
        Self::Google,
        Self::Cloudflare,
        Self::Apple,
        Self::Microsoft,
        Self::GitHub,
        Self::YouTube,
        Self::Bing,
        Self::Wikipedia,
        Self::Amazon,
        Self::Netflix,
        Self::Baidu,
        Self::Bilibili,
    ];

    pub fn url(self) -> &'static str {
        match self {
            Self::Google => "https://www.gstatic.com/generate_204",
            Self::Cloudflare => "https://cp.cloudflare.com/generate_204",
            Self::Apple => "https://www.apple.com/library/test/success.html",
            Self::Microsoft => "https://www.msftconnecttest.com/connecttest.txt",
            Self::GitHub => "https://github.com/favicon.ico",
            Self::YouTube => "https://www.youtube.com/generate_204",
            Self::Bing => "https://www.bing.com/favicon.ico",
            Self::Wikipedia => "https://www.wikipedia.org/favicon.ico",
            Self::Amazon => "https://www.amazon.com/favicon.ico",
            Self::Netflix => "https://www.netflix.com/favicon.ico",
            Self::Baidu => "https://www.baidu.com/favicon.ico",
            Self::Bilibili => "https://www.bilibili.com/favicon.ico",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub dark: Option<bool>,
    pub close_action: crate::tray::CloseAction,
    pub tray_color: bool,
    pub tray_speed: bool,
    pub start_hidden: bool,
    pub confirm_exit: bool,
    #[serde(skip)]
    pub allow_lan: bool,
    pub period: u8,
    #[serde(skip)]
    pub port: u16,
    #[serde(skip)]
    pub kernel: crate::kernel::Options,
    #[serde(skip)]
    pub mode: Mode,
    pub probe: Probe,
    pub concurrency: u8,
    pub timeout_secs: u8,
    pub rounds: u8,
    #[serde(skip)]
    pub level: LogLevel,
    pub capacity: usize,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            dark: None,
            close_action: Default::default(),
            tray_color: true,
            tray_speed: true,
            start_hidden: false,
            confirm_exit: false,
            allow_lan: false,
            period: 60,
            port: 7890,
            kernel: Default::default(),
            mode: Mode::Rule,
            probe: Probe::Google,
            concurrency: 4,
            timeout_secs: 5,
            rounds: 1,
            level: profile_engine::CoreSettings::DEFAULT_LOG_LEVEL,
            capacity: 200,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
struct Global {
    mixed_port: u16,
    mode: Mode,
    log_level: LogLevel,
    options: crate::kernel::Options,
}

impl Default for Global {
    fn default() -> Self {
        Preferences::default().global()
    }
}

impl Preferences {
    fn global(self) -> Global {
        Global {
            mixed_port: self.port,
            mode: self.mode,
            log_level: self.level,
            options: self.kernel,
        }
    }

    pub fn load(path: &Path) -> Result<Self> {
        let mut prefs: Self = if path.try_exists()? {
            serde_json::from_slice(&std::fs::read(path)?)
                .map_err(|_| CoreError::other("preferences.json 无法读取"))?
        } else {
            Self::default()
        };
        let config = path.with_file_name("config.yaml");
        let global: Global = if config.try_exists()? {
            serde_yaml::from_slice(&std::fs::read(&config)?)
                .map_err(|_| CoreError::other("config.yaml 格式错误"))?
        } else {
            Global::default()
        };
        prefs.port = global.mixed_port;
        prefs.mode = global.mode;
        prefs.level = global.log_level;
        prefs.kernel = global.options;
        prefs.validate()?;
        if !config.try_exists()? {
            prefs.save_kernel(&config)?;
        }
        if !path.try_exists()? {
            prefs.save_ui(path)?;
        }
        Ok(prefs)
    }

    fn validate(self) -> Result<()> {
        if !matches!(self.concurrency, 1 | 2 | 4 | 8)
            || !matches!(self.timeout_secs, 2 | 5 | 8)
            || !matches!(self.rounds, 1 | 3 | 5)
        {
            return Err(CoreError::other("测速参数无效"));
        }
        self.kernel.validate(self.port)?;
        if !matches!(self.period, 15 | 30 | 60) || !matches!(self.capacity, 100 | 200 | 500 | 1000)
        {
            return Err(CoreError::other("流量图或日志限制无效"));
        }
        Ok(())
    }

    fn save_ui(self, path: &Path) -> Result<()> {
        config_store::write_atomic(
            path,
            &serde_json::to_vec_pretty(&self).map_err(CoreError::other)?,
        )
    }
    fn save_kernel(self, path: &Path) -> Result<()> {
        config_store::write_atomic(
            path,
            serde_yaml::to_string(&self.global())
                .map_err(CoreError::other)?
                .as_bytes(),
        )
    }
    pub fn save(self, path: &Path, previous: Self) -> Result<()> {
        self.validate()?;
        if self.global() != previous.global() || !path.with_file_name("config.yaml").try_exists()? {
            self.save_kernel(&path.with_file_name("config.yaml"))?;
        }
        if !path.try_exists()?
            || serde_json::to_vec(&self).map_err(CoreError::other)?
                != serde_json::to_vec(&previous).map_err(CoreError::other)?
        {
            self.save_ui(path)?;
        }
        Ok(())
    }
}

#[test]
fn preferences_round_trip_and_validation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prefs.json");
    assert_eq!(Preferences::load(&path).unwrap(), Preferences::default());
    std::fs::write(dir.path().join("config.yaml"), "mixed-port: 7891").unwrap();
    let mut p = Preferences::load(&path).unwrap();
    assert_eq!(p.capacity, 200);
    assert_eq!(p.port, 7891);
    assert_eq!(p.level, LogLevel::Warning);
    p.mode = Mode::Global;
    p.dark = Some(true);
    p.level = LogLevel::Debug;
    p.save(&path, Preferences::default()).unwrap();
    assert!(!std::fs::read_to_string(&path).unwrap().contains("7891"));
    assert_eq!(Preferences::load(&path).unwrap(), p);
    assert!(
        Preferences { port: 0, ..p }
            .save(&path, Preferences::default())
            .is_err()
    );
    assert_eq!(Preferences::load(&path).unwrap(), p);
    std::fs::write(&path, r#"{"capacity":0}"#).unwrap();
    assert!(Preferences::load(&path).is_err());
}
