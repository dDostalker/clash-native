use std::{
    io::{Error, Result},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::GlobalFree, Networking::WinInet::*, UI::Shell::IsUserAnAdmin,
};

pub fn check_tun() -> Result<()> {
    // SAFETY: the API inspects the calling thread's access token.
    if unsafe { IsUserAnAdmin() } == 0 {
        Err(Error::other("启用 TUN 需要 Windows 管理员权限"))
    } else {
        Ok(())
    }
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Snapshot {
    flags: u32,
    server: Vec<u16>,
}

fn options() -> [INTERNET_PER_CONN_OPTIONW; 2] {
    [INTERNET_PER_CONN_FLAGS, INTERNET_PER_CONN_PROXY_SERVER].map(|option| {
        INTERNET_PER_CONN_OPTIONW {
            dwOption: option,
            ..Default::default()
        }
    })
}

fn list(opts: &mut [INTERNET_PER_CONN_OPTIONW; 2]) -> INTERNET_PER_CONN_OPTION_LISTW {
    INTERNET_PER_CONN_OPTION_LISTW {
        dwSize: size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32,
        dwOptionCount: 2,
        pOptions: opts.as_mut_ptr(),
        ..Default::default()
    }
}

fn read() -> Result<Snapshot> {
    let mut opts = options();
    let mut data = list(&mut opts);
    let mut len = data.dwSize;
    // SAFETY: opts and data remain live for the call. On success WinINet returns
    // an owned, NUL-terminated string that the caller must free with GlobalFree.
    unsafe {
        if InternetQueryOptionW(
            null(),
            INTERNET_OPTION_PER_CONNECTION_OPTION,
            (&raw mut data).cast(),
            &mut len,
        ) == 0
        {
            return Err(Error::last_os_error());
        }
        let ptr = opts[1].Value.pszValue;
        let mut server = Vec::new();
        if !ptr.is_null() {
            while *ptr.add(server.len()) != 0 {
                server.push(*ptr.add(server.len()));
            }
            GlobalFree(ptr.cast());
        }
        Ok(Snapshot {
            flags: opts[0].Value.dwValue,
            server,
        })
    }
}

fn write(mut state: Snapshot) -> Result<()> {
    state.server.push(0);
    let mut opts = options();
    opts[0].Value.dwValue = state.flags;
    opts[1].Value.pszValue = state.server.as_mut_ptr();
    let data = list(&mut opts);
    // SAFETY: all pointers refer to live local buffers until WinINet returns.
    unsafe {
        if InternetSetOptionW(
            null(),
            INTERNET_OPTION_PER_CONNECTION_OPTION,
            (&raw const data).cast(),
            data.dwSize,
        ) == 0
        {
            return Err(Error::last_os_error());
        }
        for option in [INTERNET_OPTION_SETTINGS_CHANGED, INTERNET_OPTION_REFRESH] {
            if InternetSetOptionW(null(), option, null_mut(), 0) == 0 {
                return Err(Error::last_os_error());
            }
        }
    }
    state.server.pop();
    if read()? != state {
        return Err(Error::other("Windows 未应用系统代理设置"));
    }
    Ok(())
}

fn target(port: u16) -> Snapshot {
    Snapshot {
        flags: PROXY_TYPE_DIRECT | PROXY_TYPE_PROXY,
        server: format!("127.0.0.1:{port}").encode_utf16().collect(),
    }
}

pub fn enable(port: u16, save: impl FnOnce(&Snapshot) -> Result<()>) -> Result<()> {
    let old = read()?;
    let next = target(port);
    if old == next {
        return Err(Error::other("系统代理已指向此端口"));
    }
    save(&old)?;
    write(next)
}

pub fn recover(port: u16, old: Snapshot) -> Result<()> {
    let current = read()?;
    let applied = target(port);
    let next = Snapshot {
        flags: super::restore(current.flags, applied.flags, old.flags),
        server: super::restore(current.server.clone(), applied.server, old.server),
    };
    if current != next {
        write(next)?;
    }
    Ok(())
}
