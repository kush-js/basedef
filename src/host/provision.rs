//! Provision Docker over OpenSSH, then use the normal container enrollment path.

use super::{bootstrap, ci_auth, execute};
use crate::{manifest::Manifest, output};
use anyhow::{Context as _, Result, ensure};
use std::{io::Write, process::Command, process::Stdio};

pub(super) fn ssh_uri(address: &str) -> Result<String> {
    let dest = address.strip_prefix("ssh://").unwrap_or(address);
    let uri = format!("ssh://{dest}");
    let parsed = reqwest::Url::parse(&uri).context("invalid SSH destination")?;
    ensure!(
        dest.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-._@[]:".contains(&c))
            && !dest.starts_with(['-', '@'])
            && parsed.host_str().is_some_and(|h| !h.starts_with('-'))
            && parsed.password().is_none()
            && !parsed.username().contains('%')
            && parsed.port() != Some(0)
            && !dest.ends_with(':'),
        "expected an SSH alias or ssh://[user@]host[:port] without a password or path"
    );
    Ok(uri)
}

pub(super) fn ssh(uri: &str) -> Command {
    let mut ssh = Command::new("ssh");
    output::child(&mut ssh);
    ssh.args([
        "-T",
        "-oBatchMode=yes",
        "-oStrictHostKeyChecking=yes",
        "-oConnectTimeout=15",
        "-oForwardAgent=no",
        "-oClearAllForwardings=yes",
        "--",
        uri,
    ]);
    ssh
}

fn provision(uri: &str) -> Result<()> {
    let mut child = ssh(uri)
        .arg("sh -s")
        .stdin(Stdio::piped())
        .spawn()
        .context("starting OpenSSH")?;
    let sent = child
        .stdin
        .take()
        .unwrap()
        .write_all(include_bytes!("setup.sh"));
    ensure!(child.wait()?.success(), "Docker setup over SSH failed");
    sent.context("sending Docker setup script")
}

fn check_engine(version: &str) -> Result<()> {
    let (os, version) = version
        .split_once(' ')
        .context("missing Docker API version")?;
    let (major, minor) = version
        .split_once('.')
        .context("invalid Docker API version")?;
    ensure!(
        os == "linux" && (major.parse::<u32>()?, minor.parse::<u32>()?) >= (1, 44),
        "requires Linux Docker Engine API 1.44 or newer, found {os} {version}"
    );
    Ok(())
}

pub(crate) async fn setup(
    m: &mut Manifest,
    hosts: &[String],
    env: &[String],
    replace: bool,
    offline: bool,
) -> Result<()> {
    ensure!(!ci_auth(), "CI Deploy credentials cannot use host setup");
    super::validate_env(env)?;
    // Validate all addresses before any remote changes. Never install packages locally.
    let mut remote = Vec::new();
    for name in hosts {
        let address = m.hosts[name].address.as_deref().with_context(|| {
            format!("{name}: host setup requires address: local or an SSH destination")
        })?;
        if address != "local" {
            remote.push((
                name,
                ssh_uri(address).with_context(|| format!("invalid address for {name}"))?,
            ));
        }
    }
    let mut docker = Command::new("docker");
    output::child(&mut docker);
    ensure!(
        docker
            .arg("--version")
            .status()
            .context("install the Docker CLI on the operator")?
            .success(),
        "Docker CLI is unavailable"
    );
    for (name, uri) in remote {
        output::progress(format_args!("[{name}] preparing Docker on {uri}"));
        provision(&uri).with_context(|| format!("provision {name}"))?;
    }
    for name in hosts {
        let version = execute(&m.hosts[name], &["version", "--format", "{{.Server.Os}} {{.Server.APIVersion}}"], None)
            .with_context(|| format!("{name}: check Docker access and reconnect any shared SSH session after a group change"))?;
        check_engine(&version).with_context(|| format!("Docker on {name}"))?;
    }
    bootstrap(m, hosts, env, replace, offline).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_aliases_and_explicit_ssh_ports_but_not_options_or_credentials() {
        assert_eq!(ssh_uri("deploy@edge").unwrap(), "ssh://deploy@edge");
        assert_eq!(
            ssh_uri("ssh://user@[::1]:2222").unwrap(),
            "ssh://user@[::1]:2222"
        );
        for bad in [
            "-oProxyCommand=x",
            "-host",
            "user@-host",
            "host;id",
            "user:pass@node",
            "a@b@c",
            "x:0",
            "x:65536",
            "host/path",
            "ssh://",
            "x\ny",
        ] {
            assert!(ssh_uri(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn checks_linux_engine_against_the_agent_api() {
        for old in ["linux 1.43", "linux 1.9", "windows 1.50", "linux unknown"] {
            assert!(check_engine(old).is_err(), "{old}");
        }
        check_engine("linux 1.44").unwrap();
        check_engine("linux 1.50").unwrap();
    }
}
