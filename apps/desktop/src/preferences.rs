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
    pub period: u8,
    pub port: u16,
    pub kernel: crate::kernel::Options,
    pub mode: Mode,
    pub probe: Probe,
    pub concurrency: u8,
    pub timeout_secs: u8,
    pub rounds: u8,
    pub level: LogLevel,
    pub capacity: usize,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            dark: None,
            period: 60,
            port: 7890,
            kernel: Default::default(),
            mode: Mode::Rule,
            probe: Probe::Google,
            concurrency: 4,
            timeout_secs: 5,
            rounds: 1,
            level: LogLevel::Info,
            capacity: 200,
        }
    }
}

pub fn path() -> Result<std::path::PathBuf> {
    Ok(super::saved::path()?.with_file_name("preferences.json"))
}

impl Preferences {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        let prefs: Self = serde_json::from_slice(&std::fs::read(path)?)
            .map_err(|_| CoreError::other("偏好设置无法读取，已使用默认值"))?;
        prefs.validate()?;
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

    pub fn save(self, path: &Path) -> Result<()> {
        self.validate()?;
        let dir = path
            .parent()
            .ok_or_else(|| CoreError::other("设置目录无效"))?;
        std::fs::create_dir_all(dir)?;
        let file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(file.as_file(), &self).map_err(CoreError::other)?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|e| e.error)?;
        Ok(())
    }
}

#[test]
fn preferences_round_trip_and_validation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prefs.json");
    assert_eq!(Preferences::load(&path).unwrap(), Preferences::default());
    std::fs::write(&path, r#"{"port":7891}"#).unwrap();
    let mut p = Preferences::load(&path).unwrap();
    assert_eq!(p.capacity, 200);
    p.mode = Mode::Global;
    p.dark = Some(true);
    p.level = LogLevel::Debug;
    p.save(&path).unwrap();
    assert_eq!(Preferences::load(&path).unwrap(), p);
    assert!(Preferences { port: 0, ..p }.save(&path).is_err());
    assert_eq!(Preferences::load(&path).unwrap(), p);
    std::fs::write(&path, r#"{"capacity":0}"#).unwrap();
    assert!(Preferences::load(&path).is_err());
}
