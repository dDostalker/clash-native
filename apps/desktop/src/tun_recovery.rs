//! The kernel removes interface routes when the TUN disappears. Linux's
//! policy rules outlive the device, so record the rules installed by clash-rs.
use core_model::{CoreError, Result};
use futures_util::TryStreamExt;
use rtnetlink::{
    Handle, IpVersion,
    packet_core::Emitable,
    packet_route::{
        route::RouteProtocol,
        rule::{RuleAttribute as Attr, RuleMessage},
    },
};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    time::Duration,
};

// Pinned clash-rs proxy/tun/routes/linux.rs and config/def.rs.
const PROTOCOL: u8 = 236;
const TABLE: u32 = 2468;
const JOURNAL: &str = "tun-recovery.json";

#[derive(serde::Serialize, serde::Deserialize)]
struct Journal {
    boot: String,
    namespace: u64,
    rules: Vec<Vec<u8>>,
}

fn identity() -> Result<(String, u64)> {
    use std::os::unix::fs::MetadataExt;
    Ok((
        fs::read_to_string("/proc/sys/kernel/random/boot_id")?
            .trim()
            .into(),
        fs::metadata("/proc/self/ns/net")?.ino(),
    ))
}

fn encoded(rule: &RuleMessage) -> Vec<u8> {
    let mut bytes = vec![0; rule.buffer_len()];
    rule.emit(&mut bytes);
    bytes
}

fn tagged(rule: &RuleMessage) -> bool {
    rule.attributes
        .contains(&Attr::Protocol(RouteProtocol::from(PROTOCOL)))
}

fn expected(rule: &RuleMessage) -> bool {
    let attrs = &rule.attributes;
    tagged(rule)
        && (attrs.contains(&Attr::Table(TABLE))
            || (attrs.contains(&Attr::Table(254))
                && (attrs.contains(&Attr::SuppressPrefixLen(0))
                    || attrs.contains(&Attr::FwMark(TABLE)))))
}

async fn rules(handle: &Handle) -> Result<Vec<RuleMessage>> {
    tokio::time::timeout(Duration::from_secs(2), dump_rules(handle))
        .await
        .map_err(|_| CoreError::other("读取 TUN 策略超时"))?
}

async fn dump_rules(handle: &Handle) -> Result<Vec<RuleMessage>> {
    let mut list = Vec::new();
    for version in [IpVersion::V4, IpVersion::V6] {
        let mut stream = handle.rule().get(version).execute();
        while let Some(rule) = stream.try_next().await.map_err(CoreError::other)? {
            if tagged(&rule) {
                list.push(rule);
            }
        }
    }
    Ok(list)
}

async fn table_in_use(handle: &Handle) -> Result<bool> {
    use rtnetlink::{RouteMessageBuilder, packet_route::route::RouteAttribute};
    use std::net::{Ipv4Addr, Ipv6Addr};
    for family in [
        RouteMessageBuilder::<Ipv4Addr>::new().build(),
        RouteMessageBuilder::<Ipv6Addr>::new().build(),
    ] {
        let mut routes = handle.route().get(family).execute();
        while let Some(route) = routes.try_next().await.map_err(CoreError::other)? {
            if route.attributes.contains(&RouteAttribute::Table(TABLE)) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn connect() -> Result<Handle> {
    let (connection, handle, _) = rtnetlink::new_connection()?;
    tokio::spawn(connection);
    Ok(handle)
}

pub struct Session {
    path: PathBuf,
    _lock: File,
}

impl Session {
    fn acquire(root: &Path) -> Result<Self> {
        let path = root.join(JOURNAL);
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path.with_extension("lock"))?;
        lock.try_lock()
            .map_err(|_| CoreError::other("另一个实例正在管理 TUN"))?;
        Ok(Self { path, _lock: lock })
    }

    pub async fn begin(root: &Path) -> Result<Self> {
        let session = Self::acquire(root)?;
        session.cleanup().await?;
        // The pinned core sweeps all protocol-236 rules at startup. Do not
        // start over another application's policy.
        let handle = connect()?;
        if !rules(&handle).await?.is_empty() || table_in_use(&handle).await? {
            return Err(CoreError::other("发现其他 TUN 策略规则，已取消开启"));
        }
        Ok(session)
    }

    pub async fn record(&self) -> Result<()> {
        let handle = connect()?;
        let (boot, namespace) = identity()?;
        // The device task starts asynchronously after a reload.
        let mut previous = Vec::new();
        for _ in 0..20 {
            let list = rules(&handle).await?;
            if list == previous
                && list.iter().all(expected)
                && list.iter().any(|r| {
                    r.attributes.contains(&Attr::FwMark(TABLE))
                        && r.attributes.contains(&Attr::Table(TABLE))
                })
            {
                let journal = Journal {
                    boot,
                    namespace,
                    rules: list.iter().map(encoded).collect(),
                };
                config_store::write_atomic(
                    &self.path,
                    &serde_json::to_vec(&journal).map_err(CoreError::other)?,
                )?;
                return Ok(());
            }
            previous = list;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(CoreError::other("未能确认 TUN 策略规则"))
    }

    pub async fn cleanup(&self) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(5), self.cleanup_inner())
            .await
            .map_err(|_| CoreError::other("TUN 清理超时，保留恢复记录"))?
    }

    async fn cleanup_inner(&self) -> Result<()> {
        if !self.path.try_exists()? {
            return Ok(());
        }
        let journal: Journal = serde_json::from_slice(&fs::read(&self.path)?)
            .map_err(|_| CoreError::other("TUN 恢复记录损坏，未修改路由"))?;
        let (boot, namespace) = identity()?;
        if boot == journal.boot {
            if namespace != journal.namespace {
                return Err(CoreError::other("TUN 网络命名空间已变化，保留恢复记录"));
            }
            let handle = connect()?;
            let list = rules(&handle).await?;
            if !list.is_empty() {
                if table_in_use(&handle).await?
                    || Path::new("/sys/class/net/utun1989").try_exists()?
                    || !matches_snapshot(&journal.rules, &list)
                {
                    return Err(CoreError::other(
                        "TUN 设备仍在使用或规则已变化，保留恢复记录",
                    ));
                }
                for rule in list {
                    handle
                        .rule()
                        .del(rule)
                        .execute()
                        .await
                        .map_err(CoreError::other)?;
                }
            }
        }
        fs::remove_file(&self.path)?;
        Ok(())
    }
}

fn matches_snapshot(snapshot: &[Vec<u8>], list: &[RuleMessage]) -> bool {
    let mut remaining = snapshot.to_vec();
    for rule in list {
        if !expected(rule) {
            return false;
        }
        let bytes = encoded(rule);
        let Some(i) = remaining.iter().position(|r| *r == bytes) else {
            return false;
        };
        remaining.swap_remove(i);
    }
    true
}

pub async fn recover(root: &Path) -> Result<()> {
    if root.join(JOURNAL).try_exists()? {
        Session::acquire(root)?.cleanup().await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_unchanged_tagged_rules_can_be_removed() {
        let mut rule = RuleMessage::default();
        rule.attributes = vec![
            Attr::Table(TABLE),
            Attr::Protocol(RouteProtocol::from(PROTOCOL)),
            Attr::FwMark(TABLE),
        ];
        let snapshot = vec![encoded(&rule)];
        assert!(matches_snapshot(&snapshot, std::slice::from_ref(&rule)));
        assert!(!matches_snapshot(&snapshot, &[rule.clone(), rule.clone()]));
        rule.attributes.push(Attr::Priority(123));
        assert!(!matches_snapshot(&snapshot, std::slice::from_ref(&rule)));
        rule.attributes.remove(1);
        assert!(!matches_snapshot(&[encoded(&rule)], &[rule]));
    }
    #[tokio::test]
    async fn corrupt_or_busy_journal_is_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(JOURNAL);
        fs::write(&path, b"invalid").unwrap();
        let session = Session::acquire(dir.path()).unwrap();
        assert!(Session::acquire(dir.path()).is_err());
        assert!(session.cleanup().await.is_err());
        assert_eq!(fs::read(path).unwrap(), b"invalid");
    }
}

#[tokio::test]
async fn old_boot_journal_is_discarded_without_netlink_changes() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join(JOURNAL);
    let journal = Journal {
        boot: "previous".into(),
        namespace: 0,
        rules: vec![],
    };
    fs::write(&path, serde_json::to_vec(&journal).unwrap()).unwrap();
    recover(root.path()).await.unwrap();
    assert!(!path.exists());
}

#[tokio::test]
#[ignore = "requires read access to the host routing socket"]
async fn inspect_linux_rules_read_only() {
    let handle = connect().unwrap();
    rules(&handle).await.unwrap();
    table_in_use(&handle).await.unwrap();
}
