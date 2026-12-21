//! Persistent storage shared by frontends. The core's IPC endpoint is session-only.
use core_model::{CoreError, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub fn config_dir() -> Result<PathBuf> {
    Ok(dirs::config_dir()
        .ok_or_else(|| CoreError::other("无法定位配置目录"))?
        .join("clash-native"))
}

pub fn data_dir() -> Result<PathBuf> {
    let path = dirs::data_local_dir()
        .ok_or_else(|| CoreError::other("无法定位数据目录"))?
        .join("clash-native");
    Ok(if path == config_dir()? {
        path.join("data")
    } else {
        path
    })
}

fn mkdir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    Ok(())
}

pub fn initialize(root: &Path, data: &Path) -> Result<()> {
    for sub in ["profiles", "overrides", "rules", "backups"] {
        mkdir(&root.join(sub))?;
    }
    for sub in ["providers", "logs"] {
        mkdir(&data.join(sub))?;
    }
    Ok(())
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| CoreError::other("文件路径无效"))?;
    mkdir(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}

pub const MAX_YAML_BYTES: usize = 8 * 1024 * 1024;
pub type Selections = BTreeMap<String, String>;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    source: String,
    profile: String,
    backup: Option<String>,
    #[serde(rename = "override")]
    patch: Option<String>,
    #[serde(default)]
    selections: Selections,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    active: Option<usize>,
    entries: Vec<Entry>,
}

impl Index {
    fn files(&self) -> impl Iterator<Item = (&'static str, &str)> {
        self.entries.iter().flat_map(|e| {
            [
                Some(("profiles", e.profile.as_str())),
                e.backup.as_deref().map(|f| ("backups", f)),
                e.patch.as_deref().map(|f| ("overrides", f)),
            ]
            .into_iter()
            .flatten()
        })
    }

    fn read(path: &Path) -> Result<Self> {
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        let index: Self = serde_yaml::from_slice(&fs::read(path)?)
            .map_err(|_| CoreError::other("profiles.yaml 损坏，已保留原文件"))?;
        let mut files = HashSet::new();
        let mut sources = HashSet::new();
        if index.active.is_some_and(|i| i >= index.entries.len())
            || index
                .entries
                .iter()
                .any(|e| e.source.is_empty() || !sources.insert(&e.source))
            || index.files().any(|(dir, file)| {
                !file.strip_suffix(".yaml").is_some_and(|id| {
                    !id.is_empty()
                        && id
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
                }) || !files.insert((dir, file))
            })
        {
            return Err(CoreError::other("profiles.yaml 包含无效或重复的配置记录"));
        }
        Ok(index)
    }
}

pub struct Library {
    root: PathBuf,
    index: Index,
}

// Each revision gets its own file. Publishing the index commits all files at once.
struct Pending<'a> {
    root: &'a Path,
    files: Vec<tempfile::TempPath>,
}

impl Pending<'_> {
    fn add(&mut self, sub: &str, bytes: &[u8]) -> Result<String> {
        if bytes.len() > MAX_YAML_BYTES {
            return Err(CoreError::other("配置超过 8 MiB"));
        }
        let mut file = tempfile::Builder::new()
            .prefix("")
            .rand_bytes(16)
            .suffix(".yaml")
            .tempfile_in(self.root.join(sub))?;
        file.write_all(bytes)?;
        file.as_file().sync_all()?;
        let name = file
            .path()
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| CoreError::other("配置文件名无效"))?
            .to_owned();
        let (_, path) = file.keep().map_err(|e| e.error)?;
        self.files.push(tempfile::TempPath::try_from_path(path)?);
        Ok(name)
    }
}

impl Library {
    fn lock(root: &Path) -> Result<File> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(root.join("profiles.lock"))?;
        lock.try_lock()
            .map_err(|_| CoreError::other("另一个实例正在保存配置"))?;
        Ok(lock)
    }

    pub fn load(root: &Path) -> Result<Self> {
        let _lock = Self::lock(root)?;
        let path = root.join("profiles.yaml");
        let index = Index::read(&path)?;
        if !path.try_exists()? {
            write_atomic(
                &path,
                serde_yaml::to_string(&index)
                    .map_err(CoreError::other)?
                    .as_bytes(),
            )?;
        }
        Ok(Self {
            root: root.into(),
            index,
        })
    }
    fn entry(&self, i: usize) -> Result<&Entry> {
        self.index
            .entries
            .get(i)
            .ok_or_else(|| CoreError::other("配置不存在"))
    }
    pub fn sources(&self) -> impl Iterator<Item = &str> {
        self.index.entries.iter().map(|e| e.source.as_str())
    }
    pub fn active(&self) -> Option<usize> {
        self.index.active
    }
    pub fn selections(&self, index: usize) -> Selections {
        self.index
            .entries
            .get(index)
            .map(|e| e.selections.clone())
            .unwrap_or_default()
    }
    pub fn for_source(&self, source: &str) -> Selections {
        self.index
            .entries
            .iter()
            .find(|e| e.source == source)
            .map(|e| e.selections.clone())
            .unwrap_or_default()
    }
    pub fn profile(&self, index: usize) -> Result<(&str, PathBuf)> {
        let e = self.entry(index)?;
        Ok((&e.source, self.root.join("profiles").join(&e.profile)))
    }
    pub fn patch(&self, index: usize) -> Result<Option<PathBuf>> {
        Ok(self
            .entry(index)?
            .patch
            .as_ref()
            .map(|name| self.root.join("overrides").join(name)))
    }
    pub fn backup(&self) -> Option<PathBuf> {
        let name = self.index.entries.get(self.active()?)?.backup.as_ref()?;
        Some(self.root.join("backups").join(name))
    }
    fn commit(
        &mut self,
        change: impl FnOnce(&mut Index, &mut Pending<'_>) -> Result<()>,
    ) -> Result<()> {
        let path = self.root.join("profiles.yaml");
        let _lock = Self::lock(&self.root)?;
        if Index::read(&path)? != self.index {
            return Err(CoreError::other("配置列表已在外部修改，请重新打开应用"));
        }
        let mut next = self.index.clone();
        let mut pending = Pending {
            root: &self.root,
            files: Vec::new(),
        };
        change(&mut next, &mut pending)?;
        let yaml = serde_yaml::to_string(&next).map_err(CoreError::other)?;
        write_atomic(&path, yaml.as_bytes())?;
        for mut file in pending.files {
            file.disable_cleanup(true);
        }
        let retained: HashSet<_> = next.files().collect();
        for (sub, file) in self.index.files() {
            if !retained.contains(&(sub, file)) {
                let path = self.root.join(sub).join(file);
                if let Err(e) = fs::remove_file(path)
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    eprintln!("无法清理旧配置：{e}");
                }
            }
        }
        self.index = next;
        Ok(())
    }
    pub fn remember(&mut self, selections: &Selections) -> Result<()> {
        let i = self
            .active()
            .ok_or_else(|| CoreError::other("当前配置不存在"))?;
        self.commit(|next, _| {
            next.entries[i].selections.clone_from(selections);
            Ok(())
        })
    }
    pub fn set_patch(&mut self, patch: Option<&str>) -> Result<()> {
        let i = self
            .active()
            .ok_or_else(|| CoreError::other("当前配置不存在"))?;
        self.commit(|next, files| {
            next.entries[i].patch = patch
                .map(|v| files.add("overrides", v.as_bytes()))
                .transpose()?;
            Ok(())
        })
    }
    pub fn save(
        &mut self,
        source: &str,
        yaml: &str,
        choices: &Selections,
        patch: Option<&str>,
    ) -> Result<()> {
        if source.is_empty() || yaml.trim().is_empty() {
            return Err(CoreError::other("配置来源或内容为空"));
        }
        self.commit(|next, files| {
            let pos = next.entries.iter().position(|e| e.source == source);
            let (profile, backup) = if let Some(i) = pos {
                let old = files.root.join("profiles").join(&next.entries[i].profile);
                let mut bytes = Vec::new();
                File::open(old)?
                    .take(MAX_YAML_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)?;
                if bytes == yaml.as_bytes() {
                    (
                        next.entries[i].profile.clone(),
                        next.entries[i].backup.clone(),
                    )
                } else {
                    (
                        files.add("profiles", yaml.as_bytes())?,
                        Some(files.add("backups", &bytes)?),
                    )
                }
            } else {
                (files.add("profiles", yaml.as_bytes())?, None)
            };
            let entry = Entry {
                source: source.into(),
                profile,
                backup,
                patch: patch
                    .map(|v| files.add("overrides", v.as_bytes()))
                    .transpose()?,
                selections: choices.clone(),
            };
            next.active = Some(pos.unwrap_or(next.entries.len()));
            if let Some(i) = pos {
                next.entries[i] = entry;
            } else {
                next.entries.push(entry);
            }
            Ok(())
        })
    }
    pub fn choose(&mut self, index: Option<usize>) -> Result<()> {
        if let Some(i) = index {
            self.entry(i)?;
        }
        if index == self.active() {
            return Ok(());
        }
        self.commit(|next, _| {
            next.active = index;
            Ok(())
        })
    }
    pub fn remove(&mut self, index: usize) -> Result<()> {
        self.entry(index)?;
        self.commit(|next, _| {
            next.entries.remove(index);
            next.active = next
                .active
                .filter(|&i| i != index)
                .map(|i| if i > index { i - 1 } else { i });
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::{TempDir, tempdir};
    fn store() -> Result<(TempDir, Library)> {
        let root = tempdir()?;
        initialize(root.path(), &root.path().join("data"))?;
        let lib = Library::load(root.path())?;
        Ok((root, lib))
    }
    #[test]
    fn independent_profiles_backup_and_remove() -> Result<()> {
        let (root, mut lib) = store()?;
        let choices = Selections::from([("group".into(), "B".into())]);
        lib.save("source1", "first", &choices, Some("ipv6: false"))?;
        lib.save("source2", "second", &Selections::new(), None)?;
        lib.choose(Some(0))?;
        let mut lib = Library::load(root.path())?;
        assert_eq!(lib.active(), Some(0));
        assert_eq!(lib.selections(0), choices);
        assert!(lib.selections(1).is_empty());
        assert_eq!(fs::read_to_string(lib.profile(1)?.1)?, "second");
        assert!(!fs::read_to_string(root.path().join("profiles.yaml"))?.contains("first"));
        lib.save("source1", "new", &choices, Some("ipv6: false"))?;
        let old = lib
            .backup()
            .ok_or_else(|| CoreError::other("missing backup"))?;
        let current = lib.profile(0)?.1;
        lib.save("source1", "new", &choices, Some("ipv6: false"))?;
        assert_eq!(lib.profile(0)?.1, current);
        assert_eq!(lib.backup().as_ref(), Some(&old));
        assert_eq!(fs::read_to_string(&old)?, "first");
        lib.save(
            "source1",
            &fs::read_to_string(&old)?,
            &choices,
            Some("ipv6: false"),
        )?;
        assert_eq!(fs::read_to_string(lib.profile(0)?.1)?, "first");
        assert_eq!(
            fs::read_to_string(
                lib.backup()
                    .ok_or_else(|| CoreError::other("missing backup"))?
            )?,
            "new"
        );
        assert!(!old.exists());
        lib.set_patch(None)?;
        lib.choose(Some(1))?;
        lib.remove(0)?;
        let lib = Library::load(root.path())?;
        assert_eq!(lib.active(), Some(0));
        assert_eq!(lib.profile(0)?.0, "source2");
        for (dir, n) in [("profiles", 1), ("overrides", 0), ("backups", 0)] {
            assert_eq!(fs::read_dir(root.path().join(dir))?.count(), n);
        }
        Ok(())
    }
    #[test]
    fn corrupt_or_unsafe_index_is_not_overwritten() -> Result<()> {
        let (root, mut lib) = store()?;
        let path = root.path().join("profiles.yaml");
        for bad in [
            "active: 3\nentries: []",
            "entries: [{source: x, profile: ../secret.yaml}]",
            "entries: [",
        ] {
            fs::write(&path, bad)?;
            assert!(Library::load(root.path()).is_err());
            assert!(
                lib.save("source", "yaml", &Selections::new(), None)
                    .is_err()
            );
            assert_eq!(fs::read_to_string(&path)?, bad);
        }
        Ok(())
    }
    #[test]
    fn failed_writes_and_stale_instances_preserve_saved_data() -> Result<()> {
        let (root, mut lib) = store()?;
        let mut stale = Library::load(root.path())?;
        lib.save("source", "old", &Selections::new(), None)?;
        assert!(
            stale
                .save("stale", "test", &Selections::new(), None)
                .is_err()
        );
        fs::remove_dir(root.path().join("overrides"))?;
        assert!(
            lib.save("source", "new", &Selections::new(), Some("bad"))
                .is_err()
        );
        let lib = Library::load(root.path())?;
        assert_eq!(fs::read_to_string(lib.profile(0)?.1)?, "old");
        assert_eq!(fs::read_dir(root.path().join("profiles"))?.count(), 1);
        assert_eq!(fs::read_dir(root.path().join("backups"))?.count(), 0);
        assert!(lib.backup().is_none());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn credentials_remain_private() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let (root, mut lib) = store()?;
        lib.save(
            "https://example.invalid/?token=secret",
            "yaml",
            &Selections::new(),
            Some("ipv6: true"),
        )?;
        for file in [
            root.path().join("profiles.yaml"),
            lib.profile(0)?.1,
            lib.patch(0)?
                .ok_or_else(|| CoreError::other("missing patch"))?,
        ] {
            assert_eq!(file.metadata()?.permissions().mode() & 0o077, 0);
        }
        Ok(())
    }
}
