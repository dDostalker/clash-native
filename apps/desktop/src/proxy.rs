//! The worker owns the proxy session and its recovery lock.
use core_model::{CoreError, Result};
use std::{
    fs::{self, File, TryLockError},
    path::{Path, PathBuf},
};

pub const SUPPORTED: bool = cfg!(any(target_os = "linux", windows, target_os = "macos"));

#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(windows, target_os = "macos"))]
mod native;

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
impl Session {
    fn enable(&self, _: u16) -> Result<()> {
        Err(CoreError::other("当前平台不支持系统代理"))
    }
    fn restore(&self) -> Result<()> {
        Ok(())
    }
}

struct Session {
    path: PathBuf,
    lock: File,
}

impl Drop for Session {
    fn drop(&mut self) {
        // A concurrently spawned child can hold a duplicate until exec.
        let _ = self.lock.unlock();
    }
}

impl Session {
    fn acquire(path: &Path) -> Result<Option<Self>> {
        fs::create_dir_all(
            path.parent()
                .ok_or_else(|| CoreError::other("无法定位系统代理备份目录"))?,
        )?;
        let file = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path.with_extension("lock"))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self {
                path: path.into(),
                lock: file,
            })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(e.into()),
        }
    }

    fn save(&self, journal: &impl serde::Serialize) -> Result<()> {
        let dir = self.path.parent().unwrap();
        let file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(file.as_file(), journal).map_err(CoreError::other)?;
        file.as_file().sync_all()?;
        file.persist(&self.path).map_err(|e| e.error)?;
        #[cfg(unix)]
        File::open(dir)?.sync_all()?;
        Ok(())
    }
}
#[derive(Default)]
pub struct DesktopProxy {
    session: Option<Session>,
    #[cfg(test)]
    dir: Option<PathBuf>,
}

impl DesktopProxy {
    fn path(&self) -> Result<PathBuf> {
        #[cfg(test)]
        return Ok(self
            .dir
            .as_ref()
            .expect("tests must isolate proxy settings")
            .join("proxy-recovery.json"));
        #[cfg(not(test))]
        Ok(config_store::config_dir()?.join("proxy-recovery.json"))
    }
    pub fn active(&self) -> bool {
        self.session.is_some()
    }

    pub fn recover(&mut self) -> Result<()> {
        let path = self.path()?;
        if !self.active() && path.try_exists()? {
            self.session = Session::acquire(&path)?;
            self.restore()?;
        }
        Ok(())
    }

    pub fn enable(&mut self, port: u16) -> Result<()> {
        if self.active() {
            return Err(CoreError::other("请先恢复系统代理"));
        }
        let path = self.path()?;
        self.session = Session::acquire(&path)?;
        let session = self
            .session
            .as_ref()
            .ok_or_else(|| CoreError::other("另一个实例正在使用系统代理"))?;
        session.restore()?;
        if let Err(e) = session.enable(port) {
            self.restore()?;
            return Err(e);
        }
        Ok(())
    }

    pub fn restore(&mut self) -> Result<()> {
        if let Some(session) = &self.session {
            session.restore()?;
            self.session = None;
        }
        Ok(())
    }
}

impl Drop for DesktopProxy {
    fn drop(&mut self) {
        if let Err(error) = self.restore() {
            eprintln!("系统代理恢复失败：{error}");
        }
    }
}
