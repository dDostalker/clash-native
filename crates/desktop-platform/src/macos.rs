use core_foundation::{
    base::{CFType, TCFType},
    dictionary::{CFDictionary, CFMutableDictionary},
    number::CFNumber,
    string::CFString,
};
use security_framework_sys::authorization::{
    AuthorizationCreate, AuthorizationFree, AuthorizationRef,
};
use std::{
    io::{Error, Result},
    ptr::{null, null_mut},
};
use system_configuration::dynamic_store::SCDynamicStoreBuilder;
use system_configuration_sys::{network_configuration::*, preferences::*};

pub fn check_tun() -> Result<()> {
    // SAFETY: geteuid takes no arguments.
    if unsafe { libc::geteuid() } != 0 {
        Err(Error::other("创建 macOS utun 和配置路由需要 root 权限"))
    } else {
        Ok(())
    }
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Clone)]
enum Value {
    Number(i64),
    Text(String),
}

const KEYS: [&str; 11] = [
    "HTTPEnable",
    "HTTPProxy",
    "HTTPPort",
    "HTTPSEnable",
    "HTTPSProxy",
    "HTTPSPort",
    "SOCKSEnable",
    "SOCKSProxy",
    "SOCKSPort",
    "ProxyAutoConfigEnable",
    "ProxyAutoDiscoveryEnable",
];
type Values = [Option<Value>; KEYS.len()];
type Dict = CFMutableDictionary<CFString, CFType>;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Snapshot {
    service: String,
    values: Values,
}

fn target(port: u16) -> Values {
    std::array::from_fn(|i| {
        Some(match i {
            9 | 10 => Value::Number(0),
            _ if i % 3 == 1 => Value::Text("127.0.0.1".into()),
            _ if i % 3 == 2 => Value::Number(port.into()),
            _ => Value::Number(1),
        })
    })
}

fn read(dict: &Dict) -> Result<Values> {
    let mut fields = Values::default();
    for (key, slot) in KEYS.iter().zip(&mut fields) {
        let Some(value) = dict.find(&CFString::new(key)) else {
            continue;
        };
        *slot = Some(if let Some(s) = value.downcast::<CFString>() {
            Value::Text(s.to_string())
        } else if let Some(n) = value.downcast::<CFNumber>().and_then(|v| v.to_i64()) {
            Value::Number(n)
        } else {
            return Err(Error::other(format!("无法备份代理字段 {key}")));
        });
    }
    Ok(fields)
}

fn primary() -> Result<String> {
    let store = SCDynamicStoreBuilder::new("Clash Native")
        .build()
        .ok_or_else(|| Error::other("无法访问 macOS 网络设置"))?;
    for path in ["State:/Network/Global/IPv4", "State:/Network/Global/IPv6"] {
        if let Some(dict) = store
            .get(path)
            .and_then(|v| v.downcast_into::<CFDictionary>())
        {
            // SAFETY: SystemConfiguration supplies a property-list dictionary
            // whose keys are CFStrings and whose values are CF objects.
            let typed = unsafe {
                CFDictionary::<CFString, CFType>::wrap_under_get_rule(dict.as_concrete_TypeRef())
            };
            if let Some(id) = typed
                .find(&CFString::new("PrimaryService"))
                .and_then(|s| s.downcast::<CFString>())
            {
                return Ok(id.to_string());
            }
        }
    }
    Err(Error::other("找不到当前 macOS 主网络服务"))
}

struct Authorization(AuthorizationRef);
impl Drop for Authorization {
    fn drop(&mut self) {
        // SAFETY: created successfully by AuthorizationCreate and owned here.
        unsafe {
            AuthorizationFree(self.0, 0);
        }
    }
}

struct PreferencesLock(SCPreferencesRef);
impl Drop for PreferencesLock {
    fn drop(&mut self) {
        // SAFETY: the lock is created after locking and dropped before _prefs.
        unsafe {
            SCPreferencesUnlock(self.0);
        }
    }
}

fn transaction(id: &str, edit: impl FnOnce(Values) -> Result<Values>) -> Result<()> {
    let mut auth = null_mut();
    // SAFETY: no initial rights requested. Preferences asks the OS for
    // authorization on write. Keep the authorization alive for the transaction.
    if unsafe { AuthorizationCreate(null(), null(), 0, &mut auth) } != 0 {
        return Err(Error::other("无法创建网络设置授权"));
    }
    let auth = Authorization(auth);
    // SAFETY: every Create/Copy result is checked for null and owned by a
    // CFType. The preferences lock is released when the session is dropped.
    unsafe {
        let prefs = SCPreferencesCreateWithAuthorization(
            null(),
            CFString::new("Clash Native").as_concrete_TypeRef(),
            null(),
            auth.0,
        );
        if prefs.is_null() {
            return Err(Error::other("无法打开网络偏好设置"));
        }
        let _prefs = CFType::wrap_under_create_rule(prefs);
        if SCPreferencesLock(prefs, 0) == 0 {
            return Err(Error::other("网络设置正忙或未获授权"));
        }
        let _lock = PreferencesLock(prefs);
        let service = SCNetworkServiceCopy(prefs, CFString::new(id).as_concrete_TypeRef());
        if service.is_null() {
            return Err(Error::other("原网络服务不可用，已保留备份"));
        }
        let _service = CFType::wrap_under_create_rule(service.cast());
        let proto =
            SCNetworkServiceCopyProtocol(service, CFString::new("Proxies").as_concrete_TypeRef());
        if proto.is_null() {
            return Err(Error::other("网络服务不支持代理"));
        }
        let _proto = CFType::wrap_under_create_rule(proto.cast());
        let config = SCNetworkProtocolGetConfiguration(proto);
        let mut dict = if config.is_null() {
            Dict::new()
        } else {
            Dict::from(&CFDictionary::wrap_under_get_rule(config))
        };
        let current = read(&dict)?;
        let next = edit(current.clone())?;
        if current != next {
            for (key, value) in KEYS.iter().zip(next) {
                let key = CFString::new(key);
                match value {
                    Some(Value::Text(s)) => dict.set(key, CFString::new(&s).as_CFType()),
                    Some(Value::Number(n)) => dict.set(key, CFNumber::from(n).as_CFType()),
                    None => dict.remove(key),
                }
            }
            if SCNetworkProtocolSetConfiguration(proto, dict.to_immutable().as_concrete_TypeRef())
                == 0
                || SCPreferencesCommitChanges(prefs) == 0
            {
                return Err(Error::other("无法保存 macOS 系统代理，请检查授权"));
            }
        }
        if SCPreferencesApplyChanges(prefs) == 0 {
            return Err(Error::other("应用 macOS 网络设置失败"));
        }
    }
    Ok(())
}

pub fn enable(port: u16, save: impl FnOnce(&Snapshot) -> Result<()>) -> Result<()> {
    let id = primary()?;
    transaction(&id, |values| {
        let next = target(port);
        if values == next {
            return Err(Error::other("系统代理已指向此端口"));
        }
        save(&Snapshot {
            service: id.clone(),
            values,
        })?;
        Ok(next)
    })
}
pub fn recover(port: u16, old: Snapshot) -> Result<()> {
    transaction(&old.service, |mut current| {
        for ((slot, applied), before) in current.iter_mut().zip(target(port)).zip(old.values) {
            *slot = super::restore(slot.take(), applied, before);
        }
        Ok(current)
    })
}
