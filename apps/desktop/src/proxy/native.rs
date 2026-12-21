use super::*;
use desktop_platform::Snapshot;

#[derive(serde::Serialize, serde::Deserialize)]
struct Journal<T> {
    port: u16,
    before: T,
}

impl Session {
    pub(super) fn enable(&self, port: u16) -> Result<()> {
        desktop_platform::enable(port, |before| {
            self.save(&Journal { port, before })
                .map_err(std::io::Error::other)
        })?;
        Ok(())
    }

    pub(super) fn restore(&self) -> Result<()> {
        if !self.path.try_exists()? {
            return Ok(());
        }
        let journal: Journal<Snapshot> = serde_json::from_slice(&fs::read(&self.path)?)
            .map_err(|_| CoreError::other("系统代理备份损坏，未修改系统设置"))?;
        desktop_platform::recover(journal.port, journal.before)?;
        fs::remove_file(&self.path)?;
        #[cfg(unix)]
        File::open(self.path.parent().unwrap())?.sync_all()?;
        Ok(())
    }
}
