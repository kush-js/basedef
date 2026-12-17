//! Publish names only after every original TCP port is listening on its own
//! loopback address. The hosts lock is machine-wide, not per Base or Wire.

use crate::{manifest::label, wire::join::Route};
use anyhow::{Context as _, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::File,
    net::{Ipv4Addr, TcpListener},
    path::PathBuf,
};

mod hosts;
#[cfg(target_os = "macos")]
mod macos;

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

struct Plan<'a> {
    routes: &'a [Route],
    ips: Vec<Ipv4Addr>,
    names: HashSet<&'a str>,
    used: HashSet<Ipv4Addr>,
}

impl<'a> Plan<'a> {
    fn new(id: &str, wire: &str, routes: &'a [Route]) -> Result<Self> {
        ensure!(valid_id(id) && label(wire), "invalid Wire session");
        let suffix = format!(".{}", crate::wire::suffix(wire));
        let mut names = HashSet::with_capacity(routes.len());
        let mut ips = Vec::with_capacity(routes.len());
        let mut used = HashSet::with_capacity(routes.len());
        for route in routes {
            let name = route.name.as_str();
            let prefix = name
                .strip_suffix(&suffix)
                .context("route outside selected Wire")?;
            let (alias, host) = match prefix.split_once('.') {
                Some((alias, host)) => (alias, Some(host)),
                None => (prefix, None),
            };
            ensure!(
                label(alias)
                    && !matches!(alias, "dns" | "switchboard" | "localhost")
                    && host.is_none_or(label)
                    && route.port != 0,
                "invalid Wire route"
            );
            ensure!(names.insert(name), "duplicate Wire route: {name}");

            // 127.64.0.1 .. 127.127.255.254. Probe only for collisions within
            // this plan; never take over an address in the machine's hosts file.
            const POOL: u32 = 64 * 256 * 254;
            let hash = Sha256::new().chain_update(id).chain_update(name).finalize();
            let start = u32::from_be_bytes(hash[..4].try_into().unwrap()) % POOL;
            let ip = (0..POOL)
                .map(|offset| {
                    let n = (start + offset) % POOL;
                    Ipv4Addr::new(
                        127,
                        64 + (n / 254 / 256) as u8,
                        (n / 254) as u8,
                        (n % 254 + 1) as u8,
                    )
                })
                .find(|ip| used.insert(*ip))
                .context("no available Wire loopback addresses")?;
            ips.push(ip);
        }
        Ok(Self {
            routes,
            ips,
            names,
            used,
        })
    }

    fn entries(&self) -> impl Iterator<Item = (&Route, Ipv4Addr)> {
        self.routes.iter().zip(self.ips.iter().copied())
    }

    fn bind(&self) -> Result<Vec<(Ipv4Addr, TcpListener)>> {
        self.entries()
            .map(|(route, ip)| {
                let listener = TcpListener::bind((ip, route.port))
                    .with_context(|| format!("binding {} on {ip}:{}", route.name, route.port))?;
                listener.set_nonblocking(true)?;
                Ok((ip, listener))
            })
            .collect()
    }
}

fn lock(id: &str) -> Result<File> {
    let dir = super::session_dir(id);
    let path = dir.parent().unwrap().join(".hosts.lock");
    let mut options = File::options();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        crate::state::open_regular(&path, options.mode(0o600))?.0
    };
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        // Unlike the hosts file itself, contenders must open the lock for
        // writing concurrently so LockFileEx can serialize them.
        options
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(path)?
    };
    file.lock().context("locking Wire hosts updates")?;
    Ok(file)
}

#[cfg(windows)]
fn system_dir() -> Result<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    // Do not trust the caller's SystemRoot or PATH when elevated.
    let mut buf = [0u16; 260];
    let len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    ensure!(
        len > 0 && len < buf.len(),
        "cannot locate Windows system directory"
    );
    Ok(OsString::from_wide(&buf[..len]).into())
}

fn hosts_path() -> Result<PathBuf> {
    #[cfg(windows)]
    let path = system_dir()?.join("drivers/etc/hosts");
    #[cfg(target_os = "macos")]
    let path = "/private/etc/hosts".into();
    #[cfg(all(unix, not(target_os = "macos")))]
    let path = "/etc/hosts".into();
    Ok(path)
}

#[cfg(windows)]
fn flush_dns() -> Result<()> {
    use std::{os::windows::process::CommandExt, process::Command};
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    let dir = system_dir()?;
    let output = Command::new(dir.join("ipconfig.exe"))
        .arg("/flushdns")
        .current_dir(&dir)
        .env_clear()
        .env("SystemRoot", dir.parent().unwrap())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .context("running ipconfig /flushdns")?;
    ensure!(output.status.success(), "ipconfig /flushdns failed");
    Ok(())
}

pub(super) fn install(
    id: &str,
    wire: &str,
    routes: &[Route],
) -> Result<Vec<(Ipv4Addr, TcpListener)>> {
    let plan = Plan::new(id, wire, routes)?;
    if routes.is_empty() {
        return Ok(Vec::new());
    }
    let _lock = lock(id)?;
    let path = hosts_path()?;
    let hosts = hosts::Pending::prepare(&path, id, &plan)?;
    #[cfg(target_os = "macos")]
    let receipt = macos::claim(id, &plan.ips)?;
    let result = (|| {
        #[cfg(target_os = "macos")]
        macos::add(receipt, &plan.ips)?;
        let listeners = plan.bind()?;
        hosts.publish()?;
        #[cfg(windows)]
        if let Err(err) = flush_dns() {
            hosts::remove(&path, id)
                .with_context(|| format!("undoing hosts update after {err}"))?;
            return Err(err);
        }
        Ok(listeners)
    })();
    #[cfg(target_os = "macos")]
    if let Err(err) = &result {
        macos::remove(id).with_context(|| format!("undoing loopback aliases after {err}"))?;
    }
    result
}

pub(super) fn remove(id: &str) -> Result<()> {
    ensure!(valid_id(id), "invalid Wire session");
    let _lock = lock(id)?;
    let removed = hosts::remove(&hosts_path()?, id);
    // A damaged hosts block must not strand a separately verified alias.
    #[cfg(target_os = "macos")]
    let aliases = macos::remove(id);
    let _changed = removed?;
    #[cfg(windows)]
    if _changed {
        flush_dns()?;
    }
    #[cfg(target_os = "macos")]
    aliases?;
    Ok(())
}

#[cfg(test)]
mod tests;
