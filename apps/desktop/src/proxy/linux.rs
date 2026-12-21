use super::*;
use gio::{Settings, SettingsSchemaSource, glib::Variant, prelude::*};
use std::collections::BTreeMap;
const ROOT: &str = "org.gnome.system.proxy";
const HTTP: &str = "org.gnome.system.proxy.http";
type Key = (&'static str, &'static str);
const MODE: Key = (ROOT, "mode");
fn targets(port: u16) -> [(Key, Variant); 8] {
    let host = "127.0.0.1".to_variant();
    let port = i32::from(port).to_variant();
    [
        ((HTTP, "use-authentication"), false.to_variant()),
        ((HTTP, "host"), host.clone()),
        ((HTTP, "port"), port.clone()),
        (("org.gnome.system.proxy.https", "host"), host.clone()),
        (("org.gnome.system.proxy.https", "port"), port.clone()),
        (("org.gnome.system.proxy.socks", "host"), host),
        (("org.gnome.system.proxy.socks", "port"), port),
        (MODE, "manual".to_variant()),
    ]
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Journal {
    port: u16,
    // None means there was no explicit user value. Restore it with reset().
    before: BTreeMap<String, Option<String>>,
}

impl Session {
    fn settings(&self, (id, key): Key) -> Result<Settings> {
        let schema = SettingsSchemaSource::default()
            .and_then(|src| src.lookup(id, true))
            .filter(|v| v.has_key(key))
            .ok_or_else(|| CoreError::other(format!("缺少桌面代理设置 {id}.{key}")))?;
        #[cfg(test)]
        let backend = Some(gio::keyfile_settings_backend_new(
            self.path.with_extension("ini").to_str().unwrap(),
            "/",
            None,
        ));
        #[cfg(not(test))]
        let backend: Option<gio::SettingsBackend> = None;
        Ok(Settings::new_full(&schema, backend.as_ref(), None))
    }

    fn write(settings: &Settings, key: &str, value: Option<&Variant>) -> Result<()> {
        if !settings.is_writable(key) {
            return Err(CoreError::other("系统代理设置不可写"));
        }
        if let Some(value) = value {
            settings.set_value(key, value).map_err(CoreError::other)?;
        } else {
            settings.reset(key);
        }
        Settings::sync();
        if settings.user_value(key).as_ref() != value {
            return Err(CoreError::other("系统代理设置未生效"));
        }
        Ok(())
    }

    pub(super) fn enable(&self, port: u16) -> Result<()> {
        let mut journal = Journal {
            port,
            before: BTreeMap::new(),
        };
        for (key, target) in targets(port) {
            let settings = self.settings(key)?;
            if settings.value(key.1) == target {
                continue;
            }
            let old = settings
                .user_value(key.1)
                .map(|v| v.print(false).to_string());
            journal.before.insert(format!("{}.{}", key.0, key.1), old);
            // Commit intent before the edit, with the mode switch last.
            self.save(&journal)?;
            Self::write(&settings, key.1, Some(&target))?;
        }
        if journal.before.is_empty() {
            return Err(CoreError::other("桌面已由其他设置指向本地代理"));
        }
        Ok(())
    }

    fn restore_key(&self, key: Key, applied: &Variant, before: Option<&str>) -> Result<()> {
        let settings = self.settings(key)?;
        if settings.user_value(key.1).as_ref() != Some(applied) {
            return Ok(());
        }
        let old = before
            .map(|text| Variant::parse(Some(applied.type_()), text))
            .transpose()
            .map_err(|_| CoreError::other("系统代理备份值无效"))?;
        Self::write(&settings, key.1, old.as_ref())
    }

    pub(super) fn restore(&self) -> Result<()> {
        if !self.path.try_exists()? {
            return Ok(());
        }
        let journal: Journal = serde_json::from_slice(&fs::read(&self.path)?)
            .map_err(|_| CoreError::other("系统代理备份损坏，未修改系统设置"))?;
        let mut first_error = None;
        for (key, applied) in targets(journal.port).into_iter().rev() {
            let Some(before) = journal.before.get(&format!("{}.{}", key.0, key.1)) else {
                continue;
            };
            if let Err(e) = self.restore_key(key, &applied, before.as_deref()) {
                first_error.get_or_insert(e);
            }
        }
        if let Some(e) = first_error {
            return Err(e);
        }
        fs::remove_file(&self.path)?;
        File::open(self.path.parent().unwrap())?.sync_all()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
