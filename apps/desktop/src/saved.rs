//! Opt-in profiles, restored offline. Never store the runtime IPC address.
use core_model::{CoreError, EffectiveConfig, Result};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

pub fn path() -> Result<PathBuf> {
    Ok(dirs::config_dir()
        .ok_or_else(|| CoreError::other("无法定位配置目录"))?
        .join("clash-native/profile.json"))
}
pub type Selections = std::collections::BTreeMap<String, String>;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Saved {
    source: String,
    yaml: String,
    #[serde(default)]
    selections: Selections,
}

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct Library {
    entries: Vec<Saved>,
    active: Option<usize>,
}

pub fn display_name(source: &str) -> String {
    if source.starts_with("https://") {
        source
            .parse::<hyper::Uri>()
            .ok()
            .and_then(|u| u.host().map(str::to_owned))
            .unwrap_or_else(|| "在线订阅".into())
    } else {
        Path::new(source)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("本地配置")
            .to_owned()
    }
}

impl Library {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        let bytes = std::fs::read(path)?;
        serde_json::from_slice(&bytes)
            .or_else(|_| {
                serde_json::from_slice::<Saved>(&bytes).map(|entry| Self {
                    entries: vec![entry],
                    active: Some(0),
                })
            })
            .map_err(|_| CoreError::other("保存的配置损坏，未覆盖原文件"))
    }
    pub fn names(&self) -> Vec<String> {
        self.entries
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let name = display_name(&item.source);
                format!("{} · {}", i + 1, name)
            })
            .collect()
    }
    pub fn active(&self) -> Option<usize> {
        self.active
    }
    pub fn selections(&self, index: usize) -> Selections {
        self.entries
            .get(index)
            .map(|e| e.selections.clone())
            .unwrap_or_default()
    }
    pub fn remember(&mut self, path: &Path, selections: &Selections) -> Result<()> {
        let mut next = self.clone();
        let entry = self
            .active
            .and_then(|i| next.entries.get_mut(i))
            .ok_or_else(|| CoreError::other("当前配置不存在"))?;
        entry.selections.clone_from(selections);
        self.commit(path, next)
    }
    pub fn get(&self, index: usize, dir: &Path) -> Result<(String, EffectiveConfig)> {
        let item = self
            .entries
            .get(index)
            .ok_or_else(|| CoreError::other("配置不存在"))?;
        let name = if item.source.starts_with("https://") {
            "在线订阅"
        } else {
            "本地配置"
        };
        Ok((
            item.source.clone(),
            super::import::prepare(name, &item.yaml, dir, 7890)?,
        ))
    }
    fn commit(&mut self, path: &Path, next: Self) -> Result<()> {
        let dir = path
            .parent()
            .ok_or_else(|| CoreError::other("配置目录无效"))?;
        std::fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut file, &next).map_err(CoreError::other)?;
        file.flush()?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|e| e.error)?;
        *self = next;
        Ok(())
    }
    pub fn for_source(&self, source: &str) -> Selections {
        self.entries
            .iter()
            .find(|p| p.source == source)
            .map(|p| p.selections.clone())
            .unwrap_or_default()
    }
    pub fn save(&mut self, path: &Path, source: &str, config: &EffectiveConfig) -> Result<()> {
        self.save_with(path, source, config, &self.for_source(source))
    }
    pub fn save_with(
        &mut self,
        path: &Path,
        source: &str,
        config: &EffectiveConfig,
        choices: &Selections,
    ) -> Result<()> {
        let mut map = profile_engine::parse_config(&config.yaml).map_err(CoreError::other)?;
        map.remove("external-controller-ipc");
        let pos = self.entries.iter().position(|p| p.source == source);
        let entry = Saved {
            source: source.into(),
            yaml: serde_yaml::to_string(&map).map_err(CoreError::other)?,
            selections: choices.clone(),
        };
        let mut next = self.clone();
        next.active = Some(pos.unwrap_or(next.entries.len()));
        if let Some(i) = pos {
            next.entries[i] = entry;
        } else {
            next.entries.push(entry);
        }
        self.commit(path, next)
    }
    pub fn choose(&mut self, path: &Path, index: Option<usize>) -> Result<()> {
        if index == self.active {
            return Ok(());
        }
        let mut next = self.clone();
        next.active = index;
        self.commit(path, next)
    }
    pub fn remove(&mut self, path: &Path, i: usize) -> Result<()> {
        if i >= self.entries.len() {
            return Err(CoreError::other("配置不存在"));
        }
        let mut next = self.clone();
        next.entries.remove(i);
        next.active = next
            .active
            .filter(|&a| a != i)
            .map(|a| if a > i { a - 1 } else { a });
        self.commit(path, next)
    }
}
#[test]
fn restores_offline_with_new_socket() {
    let first = tempfile::tempdir().unwrap();
    let next = tempfile::tempdir().unwrap();
    let file = first.path().join("profile.json");
    let config = super::config(first.path(), 7890).unwrap();
    let url = "https://example.invalid/test";
    let mut library = Library::default();
    library.save(&file, url, &config).unwrap();
    let (source, loaded) = Library::load(&file).unwrap().get(0, next.path()).unwrap();
    assert_eq!(source, url);
    assert_eq!(loaded.source.name, "在线订阅");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o077, 0);
        assert!(loaded.yaml.contains(next.path().to_str().unwrap()));
    }
}

#[test]
fn legacy_switch_update_and_remove() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("profile.json");
    let cfg = super::config(dir.path(), 7890).unwrap();
    std::fs::write(
        &file,
        serde_json::json!({"source":"first.yaml","yaml":cfg.yaml}).to_string(),
    )
    .unwrap();
    let mut lib = Library::load(&file).unwrap();
    assert_eq!(lib.active(), Some(0));
    let url = "https://example.com/path?token=secret";
    lib.save(&file, url, &cfg).unwrap();
    lib.save(&file, url, &cfg).unwrap();
    assert_eq!(lib.names(), ["1 · first", "2 · example.com"]);
    lib.choose(&file, Some(0)).unwrap();
    assert_eq!(Library::load(&file).unwrap().active(), Some(0));
    lib.choose(&file, Some(1)).unwrap();
    lib.remove(&file, 0).unwrap();
    let mut lib = Library::load(&file).unwrap();
    assert_eq!(lib.active(), Some(0));
    assert_eq!(lib.get(0, dir.path()).unwrap().0, url);
    lib.remove(&file, 0).unwrap();
    assert_eq!(Library::load(&file).unwrap().active(), None);
}
