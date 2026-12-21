//! Desktop validation for profiles managed by config-store.
use config_store::{Library, Selections};
use core_model::{CoreError, EffectiveConfig, Result};
use serde_yaml::Mapping;
use std::path::Path;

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

pub fn names(lib: &Library) -> Vec<String> {
    lib.sources()
        .enumerate()
        .map(|(i, source)| format!("{} · {}", i + 1, display_name(source)))
        .collect()
}

pub fn read(source: &str, file: &Path, ipc: &Path) -> Result<EffectiveConfig> {
    let name = if source.starts_with("https://") {
        "在线订阅"
    } else {
        "本地配置"
    };
    let yaml = crate::import::local_yaml(file)?;
    crate::import::prepare(name, &yaml, ipc, 7890)
}

pub fn load(
    lib: &Library,
    index: usize,
    ipc: &Path,
) -> Result<(String, EffectiveConfig, Option<Mapping>)> {
    let (source, file) = lib.profile(index)?;
    let config = read(source, &file, ipc)?;
    let patch = lib
        .patch(index)?
        .as_deref()
        .map(crate::kernel::patch)
        .transpose()?;
    Ok((source.into(), config, patch))
}

pub fn patch_yaml(patch: Option<&Mapping>) -> Result<Option<String>> {
    patch
        .map(serde_yaml::to_string)
        .transpose()
        .map_err(CoreError::other)
}

pub fn save(
    lib: &mut Library,
    source: &str,
    config: &EffectiveConfig,
    choices: &Selections,
    patch: Option<&Mapping>,
) -> Result<()> {
    let mut map = profile_engine::parse_config(&config.yaml).map_err(CoreError::other)?;
    for key in [
        "external-controller-ipc",
        "mixed-port",
        "bind-address",
        "allow-lan",
        "log-level",
        "mode",
    ] {
        map.remove(key);
    }
    let yaml = serde_yaml::to_string(&map).map_err(CoreError::other)?;
    lib.save(source, &yaml, choices, patch_yaml(patch)?.as_deref())
}

#[test]
fn profiles_and_overrides_restore_offline_with_new_ipc() -> Result<()> {
    let root = tempfile::tempdir()?;
    let first = tempfile::tempdir()?;
    let next = tempfile::tempdir()?;
    config_store::initialize(root.path(), &root.path().join("data"))?;
    let mut lib = Library::load(root.path())?;
    let cfg = crate::config(first.path(), 7890).map_err(CoreError::other)?;
    let patch = profile_engine::parse_config("prepend-rules: ['DOMAIN,example.org,REJECT']")
        .map_err(CoreError::other)?;
    let source = "https://example.invalid/path?token=secret";
    save(&mut lib, source, &cfg, &Selections::new(), Some(&patch))?;
    let (_, file) = lib.profile(0)?;
    let yaml = std::fs::read_to_string(file)?;
    assert!(!yaml.contains("controller-ipc") && !yaml.contains("mixed-port"));
    save(&mut lib, "local.yaml", &cfg, &Selections::new(), None)?;
    assert_eq!(names(&lib), ["1 · example.invalid", "2 · local"]);
    assert!(load(&lib, 1, next.path())?.2.is_none());
    lib.choose(Some(0))?;
    let lib = Library::load(root.path())?;
    let (src, loaded, changes) = load(&lib, 0, next.path())?;
    assert_eq!(src, source);
    assert_eq!(changes, Some(patch));
    assert_eq!(loaded.source.name, "在线订阅");
    #[cfg(unix)]
    assert!(
        loaded
            .yaml
            .contains(&next.path().to_string_lossy().to_string())
    );
    Ok(())
}
