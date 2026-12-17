//! Darwin only accepts binds to assigned loopback addresses. Never use the
//! editable hosts file as authority to delete an interface address: keep a
//! private receipt of the /32 aliases we actually created on this boot.

use crate::state;
use anyhow::{Context as _, Result, ensure};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Read, Write},
    net::Ipv4Addr,
    path::PathBuf,
    process::Command,
};

fn path(id: &str) -> PathBuf {
    super::super::session_dir(id).join("lo0.aliases")
}

fn boot() -> Result<[u8; 37]> {
    let mut uuid = [0u8; 37];
    let mut len = uuid.len();
    // kern.bootsessionuuid is a UUID string including its terminating NUL.
    let rc = unsafe {
        libc::sysctlbyname(
            c"kern.bootsessionuuid".as_ptr(),
            uuid.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error()).context("reading boot session UUID");
    }
    ensure!(len == uuid.len(), "invalid boot session UUID");
    Ok(uuid)
}

fn ifconfig(args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("/sbin/ifconfig")
        .current_dir("/")
        .env_clear()
        .args(args)
        .output()
        .context("running /sbin/ifconfig")?;
    ensure!(
        output.status.success(),
        "ifconfig {}: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

fn addresses(interface: &str) -> Result<HashMap<Ipv4Addr, bool>> {
    let output = ifconfig(&[interface, "inet"])?;
    let mut found = HashMap::new();
    for line in std::str::from_utf8(&output)?.lines() {
        let mut fields = line.split_ascii_whitespace();
        if fields.next() == Some("inet") {
            let ip = fields.next().context("missing ifconfig address")?.parse()?;
            let host_mask = fields.next() == Some("netmask")
                && matches!(fields.next(), Some("0xffffffff" | "255.255.255.255"));
            found.insert(ip, host_mask);
        }
    }
    ensure!(!found.is_empty(), "cannot read loopback addresses");
    Ok(found)
}

pub(super) fn claim(id: &str, ips: &[Ipv4Addr]) -> Result<File> {
    let existing = addresses("-a")?;
    for ip in ips {
        ensure!(
            !existing.contains_key(ip),
            "{ip} is already assigned locally"
        );
    }
    let uuid = boot()?;
    let path = path(id);
    let mut receipt = state::private_file(&path)?;
    if let Err(err) = receipt.write_all(&uuid) {
        fs::remove_file(path)?;
        return Err(err.into());
    }
    Ok(receipt)
}

fn delete(ip: Ipv4Addr) -> Result<()> {
    ifconfig(&["lo0", "inet", &ip.to_string(), "-alias"])?;
    Ok(())
}

pub(super) fn add(mut receipt: File, ips: &[Ipv4Addr]) -> Result<()> {
    for &ip in ips {
        ifconfig(&[
            "lo0",
            "inet",
            "alias",
            &ip.to_string(),
            "netmask",
            "255.255.255.255",
        ])?;
        if let Err(err) = receipt.write_all(&ip.octets()) {
            delete(ip)?;
            return Err(err.into());
        }
    }
    receipt.sync_all()?;
    Ok(())
}

pub(super) fn remove(id: &str) -> Result<()> {
    let path = path(id);
    let (mut receipt, _) = match state::open_regular(&path, File::options().read(true)) {
        Ok(pair) => pair,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    let mut bytes = Vec::new();
    receipt.read_to_end(&mut bytes)?;
    let (uuid, ips) = bytes
        .split_at_checked(37)
        .context("damaged loopback receipt")?;
    if uuid == boot()? {
        let existing = addresses("lo0")?;
        // A partial final write was never a committed alias. Only remove /32s
        // still present on lo0; never remove a repurposed interface address.
        for octets in ips.chunks_exact(4) {
            ensure!(
                matches!(octets, [127, 64..=127, _, 1..=254]),
                "invalid loopback receipt"
            );
            let ip = Ipv4Addr::new(octets[0], octets[1], octets[2], octets[3]);
            if existing.get(&ip) == Some(&true) {
                delete(ip)?;
            }
        }
    }
    fs::remove_file(path)?;
    Ok(())
}
