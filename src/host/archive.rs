//! Docker import and enrollment archives, sent over stdin to a Linux Engine.

use anyhow::{Context as _, Result, bail, ensure};
use std::{
    borrow::Cow,
    fs,
    path::{Path, PathBuf},
};
#[cfg(target_os = "linux")]
use std::{collections::BTreeSet, process::Command};

pub(crate) fn append_file<W: std::io::Write>(
    builder: &mut tar::Builder<W>,
    name: &Path,
    data: &[u8],
    mode: u32,
    uid: u64,
) -> Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_size(data.len() as u64);
    header.set_mode(mode);
    header.set_uid(uid);
    header.set_cksum();
    builder.append_data(&mut header, name, data)?;
    Ok(())
}

#[cfg(all(not(target_os = "linux"), feature = "bundled-agents"))]
fn bundled(platform: &str) -> Result<&'static [u8]> {
    // Each release embeds the two compressed Docker import archives. Borrow the
    // selected bytes in place; never unpack another executable on the operator.
    match platform {
        "linux/amd64" => Ok(include_bytes!(concat!(
            env!("BASEDEF_BUNDLE_DIR"),
            "/linux-amd64.tar.gz"
        ))),
        "linux/arm64" => Ok(include_bytes!(concat!(
            env!("BASEDEF_BUNDLE_DIR"),
            "/linux-arm64.tar.gz"
        ))),
        _ => bail!("unsupported agent platform {platform}"),
    }
}

#[cfg(all(test, not(target_os = "linux"), feature = "bundled-agents"))]
#[test]
fn desktop_payloads_extract_as_the_requested_linux_architecture() -> Result<()> {
    for (platform, machine) in [("linux/amd64", 62u16), ("linux/arm64", 183u16)] {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("offline.tar.gz");
        fs::write(&path, bundled(platform)?)?;
        let unpack = std::process::Command::new("tar")
            .arg("-xzOf")
            .arg(path)
            .arg("basedef")
            .output()?;
        ensure!(unpack.status.success(), "extract {platform} payload");
        assert!(unpack.stdout.starts_with(b"\x7fELF\x02\x01"));
        assert_eq!(unpack.stdout[18..20], machine.to_le_bytes());
    }
    Ok(())
}

pub(super) fn package(platform: &str) -> Result<Cow<'static, [u8]>> {
    let override_path = std::env::var_os("BASEDEF_AGENT_BINARY");
    #[cfg(not(target_os = "linux"))]
    let binary = match override_path {
        Some(path) => PathBuf::from(path),
        #[cfg(feature = "bundled-agents")]
        None => return bundled(platform).map(Cow::Borrowed),
        #[cfg(not(feature = "bundled-agents"))]
        None => bail!(
            "this source build has no embedded Linux payloads; use the official release or set BASEDEF_AGENT_BINARY for {platform}"
        ),
    };
    // Pin the running Linux executable even if the installer replaces its path.
    #[cfg(target_os = "linux")]
    let native = override_path.is_none();
    #[cfg(target_os = "linux")]
    let binary = override_path
        .map(PathBuf::from)
        .unwrap_or_else(|| format!("/proc/{}/exe", std::process::id()).into());
    let mut tar = tar::Builder::new(Vec::new());
    let bytes =
        fs::read(&binary).with_context(|| format!("read agent binary {}", binary.display()))?;
    ensure!(
        bytes.starts_with(b"\x7fELF"),
        "supply a Linux binary with BASEDEF_AGENT_BINARY"
    );
    // Docker import assigns the daemon's architecture even for a foreign ELF.
    // Check e_machine before importing, even when binfmt emulation is installed.
    let machine = match platform {
        "linux/amd64" => 62u16,
        "linux/arm64" => 183u16,
        _ => bail!("unsupported agent platform {platform}"),
    };
    ensure!(
        bytes.get(4..6) == Some(&[2, 1])
            && bytes.get(18..20) == Some(machine.to_le_bytes().as_slice()),
        "agent binary is not for {platform}; set BASEDEF_AGENT_BINARY to the matching static Linux release"
    );
    append_file(&mut tar, Path::new("basedef"), &bytes, 0o755, 0)?;
    // Release builds are static. Support local development builds when the
    // operator and agent are the same Linux architecture and dynamic loader.
    #[cfg(target_os = "linux")]
    if native
        && let Ok(output) = Command::new("ldd").arg(&binary).output()
        && output.status.success()
    {
        let mut added = BTreeSet::new();
        for file in String::from_utf8(output.stdout)?
            .split_ascii_whitespace()
            .filter(|p| p.starts_with('/'))
        {
            if added.insert(file) {
                append_file(&mut tar, Path::new(&file[1..]), &fs::read(file)?, 0o755, 0)?;
            }
        }
    }
    Ok(Cow::Owned(tar.into_inner()?))
}
