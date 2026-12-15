//! One-time enrollment via Docker on the local machine or an SSH Docker context.

mod provision;
pub(crate) use provision::setup;

use crate::{
    agent::{Enrollment, save},
    control, docker,
    manifest::{Host, Manifest, Transport},
    rpc::Request,
    secrets::dotenv,
};
use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Serialize, Deserialize)]
struct Pins {
    endpoint: String,
    wire: String,
}
fn pins_path(m: &Manifest) -> PathBuf {
    Path::new(".basedef").join(format!("{}.pins.yml", m.base))
}
fn load_pins(m: &Manifest) -> Result<BTreeMap<String, Pins>> {
    let path = pins_path(m);
    if !path.try_exists()? {
        return Ok(BTreeMap::new());
    }
    Ok(serde_yaml_ng::from_slice(&fs::read(path)?)?)
}
pub fn hydrate(m: &mut Manifest) -> Result<()> {
    for (name, pin) in load_pins(m)? {
        if let Some(host) = m.hosts.get_mut(&name) {
            host.endpoint.get_or_insert(pin.endpoint);
            m.wire.peers.entry(name).or_insert(pin.wire);
        }
    }
    Ok(())
}
fn ci_auth() -> bool {
    std::env::var_os("BASEDEF_DEPLOY_TOKEN").is_some()
        || std::env::var_os("BASEDEF_GITHUB_AUDIENCE").is_some()
}
fn docker(host: &Host) -> Result<Command> {
    ensure!(
        !ci_auth(),
        "CI Deploy credentials cannot use the bootstrap/admin channel"
    );
    let address = host
        .address
        .as_deref()
        .context("bootstrap requires address: local or an SSH destination")?;
    let mut cmd = Command::new("docker");
    if address != "local" {
        cmd.arg("--host")
            .arg(format!("ssh://{}", address.trim_start_matches("ssh://")));
    }
    Ok(cmd)
}
fn execute(host: &Host, args: &[&str], input: Option<&[u8]>) -> Result<String> {
    let mut cmd = docker(host)?;
    cmd.args(args).stdout(Stdio::piped());
    if input.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd.spawn()?;
    if let Some(data) = input {
        child.stdin.take().unwrap().write_all(data)?;
    }
    let out = child.wait_with_output()?;
    ensure!(
        out.status.success(),
        "docker {} failed ({})",
        args[0],
        out.status
    );
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

fn package(binary: &Path) -> Result<Vec<u8>> {
    let mut tar = tar::Builder::new(Vec::new());
    let bytes = fs::read(binary)?;
    ensure!(
        bytes.starts_with(b"\x7fELF"),
        "supply a Linux binary with BASEDEF_AGENT_BINARY"
    );
    docker::append_file(&mut tar, Path::new("basedef"), &bytes, 0o755, 0)?;
    // Release builds are static. Support local development builds when the
    // operator and agent are the same Linux architecture and dynamic loader.
    if binary == std::env::current_exe()?
        && let Ok(output) = Command::new("ldd").arg(binary).output()
        && output.status.success()
    {
        let mut added = BTreeSet::new();
        for file in String::from_utf8(output.stdout)?
            .split_ascii_whitespace()
            .filter(|p| p.starts_with('/'))
        {
            if added.insert(file) {
                docker::append_file(&mut tar, Path::new(&file[1..]), &fs::read(file)?, 0o755, 0)?;
            }
        }
    }
    Ok(tar.into_inner()?)
}

fn validate_env(env: &[String]) -> Result<()> {
    for key in env {
        ensure!(
            key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                && std::env::var_os(key).is_some(),
            "--env expects a set variable name, not its value"
        );
    }
    Ok(())
}

fn install(m: &Manifest, name: &str, host: &Host, env: &[String], replace: bool) -> Result<()> {
    let prefix = format!("bd-{}", m.base);
    let agent = format!("{prefix}-agent");
    let exists = |name: &str| -> Result<bool> {
        Ok(!execute(
            host,
            &["ps", "-aq", "--filter", &format!("name=^/{name}$")],
            None,
        )?
        .is_empty())
    };
    let current = exists(&agent)?;
    if current {
        let owner = execute(
            host,
            &[
                "inspect",
                "-f",
                r#"{{index .Config.Labels "basedef.host"}}"#,
                &agent,
            ],
            None,
        )?;
        ensure!(
            owner == name,
            "container {agent} is not the agent enrolled as {name}"
        );
        if !replace {
            ensure!(env.is_empty(), "use --replace to update agent environment");
            execute(host, &["start", &agent], None)?;
            return Ok(());
        }
    }
    let mut policy = m.control.policy.clone();
    let admin = control::controller_id()?;
    policy
        .controllers
        .extend(control::admin_policy(&admin).controllers);
    policy.validate()?;
    let enrollment = Enrollment {
        base: m.base.clone(),
        host: name.into(),
        policy,
    };
    let mut archive = tar::Builder::new(Vec::new());
    docker::append_file(
        &mut archive,
        Path::new("host.json"),
        &serde_json::to_vec(&enrollment)?,
        0o600,
        0,
    )?;
    let tar = archive.into_inner()?;
    let binary = std::env::var_os("BASEDEF_AGENT_BINARY")
        .map(PathBuf::from)
        .unwrap_or(std::env::current_exe()?);
    let image = format!("basedef-agent:{}", m.base);
    execute(
        host,
        &["image", "import", "-", &image],
        Some(&package(&binary)?),
    )?;
    let networks = execute(host, &["network", "ls", "--format", "{{.Name}}"], None)?;
    if !networks.lines().any(|n| n == prefix) {
        execute(
            host,
            &[
                "network",
                "create",
                "--label",
                &format!("basedef.base={}", m.base),
                &prefix,
            ],
            None,
        )?;
    } else {
        ensure!(
            execute(
                host,
                &[
                    "network",
                    "inspect",
                    "-f",
                    r#"{{index .Labels "basedef.base"}}"#,
                    &prefix
                ],
                None
            )? == m.base,
            "refusing to reuse unrelated network {prefix}"
        );
    }
    validate_env(env)?;
    if current {
        let sidecar = format!("{prefix}-wire-transport");
        if exists(&sidecar)?
            && execute(
                host,
                &[
                    "inspect",
                    "-f",
                    r#"{{index .Config.Labels "basedef.wire"}}"#,
                    &sidecar,
                ],
                None,
            )? == prefix
        {
            execute(host, &["rm", "-f", &sidecar], None)?;
        }
        execute(host, &["rm", "-f", &agent], None)?;
    }
    let label = format!("basedef.host={name}");
    let base = format!("basedef.base={}", m.base);
    let volume = format!("{prefix}-state:/state");
    let mut args = vec![
        "create",
        "--name",
        &agent,
        "--label",
        &label,
        "--label",
        &base,
        "--label",
        "basedef.component=agent",
        "--restart",
        "unless-stopped",
        "--network",
        &prefix,
        "-v",
        "/var/run/docker.sock:/var/run/docker.sock",
        "-v",
        &volume,
    ];
    for key in env {
        args.extend(["--env", key.as_str()]);
    }
    args.extend([image.as_str(), "/basedef", "agent"]);
    execute(host, &args, None)?;
    execute(host, &["cp", "-", &format!("{agent}:/state")], Some(&tar))?;
    execute(host, &["start", &agent], None)?;
    Ok(())
}

pub async fn bootstrap(
    m: &mut Manifest,
    hosts: &[String],
    env: &[String],
    replace: bool,
) -> Result<()> {
    let mut pins = load_pins(m)?;
    for name in hosts {
        let host = &m.hosts[name];
        install(m, name, host, env, replace).with_context(|| format!("bootstrap {name}"))?;
        let mut line = String::new();
        local(m, name, &Request::Identity, |s| line = s.to_owned()).await?;
        let parts: Vec<_> = line.split_whitespace().collect();
        ensure!(
            parts.len() == 3 && parts[0] == name,
            "unexpected enrollment response"
        );
        if let Some(key) = &host.endpoint {
            ensure!(key == parts[1], "{name}: pinned control key changed");
        }
        if let Some(key) = m.wire.peers.get(name) {
            ensure!(key == parts[2], "{name}: pinned Wire key changed");
        }
        pins.insert(
            name.clone(),
            Pins {
                endpoint: parts[1].into(),
                wire: parts[2].into(),
            },
        );
        save(&pins_path(m), serde_yaml_ng::to_string(&pins)?.as_bytes())?;
        println!(
            "[{name}] enrolled; public keys saved to {}",
            pins_path(m).display()
        );
    }
    hydrate(m)?;
    m.validate()
}

async fn local(m: &Manifest, name: &str, req: &Request, mut emit: impl FnMut(&str)) -> Result<()> {
    let mut cmd = tokio::process::Command::from(docker(&m.hosts[name])?);
    let mut child = cmd
        .args([
            "exec",
            "-i",
            &format!("bd-{}-agent", m.base),
            "/basedef",
            "internal-rpc",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(req)?)
        .await?;
    let mut reader = BufReader::new(child.stdout.take().unwrap()).lines();
    while let Some(line) = reader.next_line().await? {
        emit(&line);
    }
    ensure!(
        child.wait().await?.success(),
        "{name}: Host operation failed"
    );
    Ok(())
}

pub async fn call(m: &Manifest, name: &str, req: &Request) -> Result<()> {
    let host = &m.hosts[name];
    let emit = |line: &str| println!("[{name}] {line}");
    let mode =
        m.control
            .transport
            .unwrap_or(if host.address.as_deref() == Some("local") && !ci_auth() {
                Transport::Local
            } else {
                Transport::Iroh
            });
    match mode {
        Transport::Iroh => {
            let id = host
                .endpoint
                .as_deref()
                .with_context(|| format!("{name}: no pinned endpoint; bootstrap the Host first"))?;
            control::call(id, req, emit)
                .await
                .with_context(|| format!("Host {name}"))
        }
        Transport::Local | Transport::Ssh | Transport::Tailscale => {
            ensure!(
                (mode == Transport::Local) == (host.address.as_deref() == Some("local")),
                "control transport does not match address for {name}"
            );
            local(m, name, req, emit).await
        }
    }
}

pub(crate) async fn apply(
    m: &Manifest,
    hosts: &[String],
    mut files: BTreeMap<String, dotenv::Values>,
) -> Result<()> {
    let manifest = std::sync::Arc::new(m.clone());
    batches(m, hosts, true, |name| {
        let req = Request::Apply {
            manifest: manifest.clone(),
            dotenv: files.remove(name).expect("preflighted every selected Host"),
        };
        async move { call(m, name, &req).await }
    })
    .await
}

pub async fn batch(m: &Manifest, hosts: &[String], req: Request) -> Result<()> {
    let rolling = matches!(
        req,
        Request::Deploy { .. } | Request::Rollback { .. } | Request::Lifecycle { .. }
    );
    batches(m, hosts, rolling, |name| call(m, name, &req)).await
}

async fn batches<'a, F: Future<Output = Result<()>>>(
    m: &Manifest,
    hosts: &'a [String],
    rolling: bool,
    mut dispatch: impl FnMut(&'a str) -> F,
) -> Result<()> {
    if hosts.is_empty() {
        bail!("no matching Hosts");
    }
    let size = if rolling { m.boot.limit } else { hosts.len() };
    for (index, group) in hosts.chunks(size).enumerate() {
        if rolling && index > 0 {
            tokio::time::sleep(Duration::from_secs(m.boot.wait)).await;
        }
        // Let all members finish before propagating failure; never start the next batch on failure.
        let results = futures_util::future::join_all(group.iter().map(|name| dispatch(name))).await;
        for result in results {
            result?;
        }
    }
    Ok(())
}
