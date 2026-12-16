//! One-time enrollment via Docker on the local machine or an SSH Docker context.

mod provision;
pub(crate) mod upgrade;
pub(crate) use provision::setup;

use crate::{
    agent::{Enrollment, save},
    control, docker,
    manifest::{Host, Manifest, Transport},
    output,
    rpc::Request,
    secrets::dotenv,
    wire,
};
use anyhow::{Context as _, Result, bail, ensure};
use ipnet::Ipv4Net;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    net::Ipv4Addr,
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
    Path::new(crate::init::PROJECT_DIR).join(format!("{}.pins.yml", m.base))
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
pub(crate) fn ci_auth() -> bool {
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

fn package(platform: &str) -> Result<Vec<u8>> {
    // Pin the running executable even if the installer replaces its pathname
    // during setup. Use our PID, not /proc/self, so ldd sees the same file.
    let override_path = std::env::var_os("BASEDEF_AGENT_BINARY");
    let native = override_path.is_none();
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
    docker::append_file(&mut tar, Path::new("basedef"), &bytes, 0o755, 0)?;
    // Release builds are static. Support local development builds when the
    // operator and agent are the same Linux architecture and dynamic loader.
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
                docker::append_file(&mut tar, Path::new(&file[1..]), &fs::read(file)?, 0o755, 0)?;
            }
        }
    }
    Ok(tar.into_inner()?)
}

// Resolve a concrete image ID on this Engine. Neither enrollment nor upgrade
// follows a moving tag between the version check and mounting the Docker socket.
fn agent_image(host: &Host, base: &str, offline: bool) -> Result<String> {
    let platform = execute(
        host,
        &["version", "--format", "{{.Server.Os}}/{{.Server.Arch}}"],
        None,
    )?;
    ensure!(
        matches!(platform.as_str(), "linux/amd64" | "linux/arm64"),
        "unsupported agent platform {platform}"
    );
    let version = env!("CARGO_PKG_VERSION");
    let remote = format!("ghcr.io/kush-js/basedef:v{version}");
    let packaged = offline || std::env::var_os("BASEDEF_AGENT_BINARY").is_some();
    let id = if !packaged
        && docker(host)?
            .args(["pull", "--quiet", "--platform", &platform, &remote])
            .stdout(Stdio::null())
            .status()
            .context("pulling the basedef agent")?
            .success()
    {
        execute(
            host,
            &["image", "inspect", "--format", "{{.Id}}", &remote],
            None,
        )?
    } else {
        if !packaged {
            eprintln!("Could not pull {remote}; packaging the local binary for {platform}");
        }
        let tag = format!("basedef-agent:{base}");
        execute(
            host,
            &["image", "import", "--platform", &platform, "-", &tag],
            Some(&package(&platform)?),
        )?
    };
    let reported = execute(
        host,
        &[
            "run",
            "--rm",
            "--pull=never",
            "--platform",
            &platform,
            "--network",
            "none",
            "--read-only",
            "--cap-drop",
            "ALL",
            "--entrypoint",
            "/basedef",
            &id,
            "--version",
        ],
        None,
    )
    .context("checking the agent binary on the target Docker Engine")?;
    ensure!(
        reported == format!("basedef {version}"),
        "agent version mismatch: expected basedef {version}"
    );
    Ok(id)
}

pub(crate) fn upgrade_agents(m: &Manifest, hosts: &[String], offline: bool) -> Result<()> {
    ensure!(!ci_auth(), "CI Deploy credentials cannot use host upgrade");
    for name in hosts {
        let host = &m.hosts[name];
        let (Some(endpoint), Some(wire)) = (host.endpoint.as_ref(), m.wire.peers.get(name)) else {
            bail!(
                "{name}: host upgrade requires pinned control and Wire keys; bootstrap the Host first"
            );
        };
        output::note(format_args!(
            "[{name}] preparing basedef {}",
            env!("CARGO_PKG_VERSION")
        ));
        let id = agent_image(host, &m.base, offline)
            .with_context(|| format!("{name}: prepare agent"))?;
        // The temporary helper reads existing environment values through the
        // Engine on the Host. They never travel back to the operator.
        let result = execute(
            host,
            &[
                "run",
                "--rm",
                "--pull=never",
                "--network",
                "none",
                "-v",
                "/var/run/docker.sock:/var/run/docker.sock",
                "--entrypoint",
                "/basedef",
                &id,
                "internal-upgrade",
                &m.base,
                name,
                endpoint,
                wire,
                &id,
            ],
            None,
        )
        .with_context(|| format!("{name}: upgrade agent"))?;
        output::progress(format_args!("[{name}] {result}"));
    }
    Ok(())
}

fn validate_env(env: &[String]) -> Result<()> {
    for key in env {
        ensure!(
            key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                && std::env::var_os(key).is_some(),
            "--env expects a set variable name, not its value"
        );
        output::protect_env(key);
    }
    Ok(())
}

// Keep the bridge MAC stable on --replace too: existing callers cache the
// hardware address for every virtual IP, not just the agent's DNS address.
fn wire_endpoint(network: &str, subnet: Ipv4Net) -> String {
    let ip = Ipv4Addr::from(u32::from(subnet.network()) + 2);
    let [a, b, c, d] = ip.octets();
    format!("name={network},ip={ip},mac-address=02:bd:{a:02x}:{b:02x}:{c:02x}:{d:02x}")
}

// Keep service IPs outside Docker's allocation range, with no address or
// route on the bare Host. The existing Base bridge still carries egress.
fn wire_network(host: &Host, prefix: &str, base: &str) -> Result<String> {
    let network = format!("{prefix}-wire");
    let list = execute(host, &["network", "ls", "-q"], None)?;
    let mut args = vec!["network", "inspect", "--format", "{{json .}}"];
    args.extend(list.lines());
    let networks = execute(host, &args, None)?;
    let mut occupied = Vec::new();
    for line in networks.lines() {
        let info: serde_json::Value = serde_json::from_str(line)?;
        let pools = info["IPAM"]["Config"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        if info["Name"] == network {
            ensure!(
                info["Internal"] == true
                    && info["Labels"]["basedef.wire.bridge"] == base
                    && info["Driver"] == "bridge"
                    && !pools.is_empty(),
                "refusing to reuse unrelated network {network}"
            );
            let subnet: Ipv4Net = pools[0]["Subnet"]
                .as_str()
                .context("missing Wire subnet")?
                .parse()?;
            ensure!(
                subnet.prefix_len() == 20
                    && pools[0]["IPRange"]
                        == format!("{}/21", Ipv4Addr::from(u32::from(subnet.network()) + 2048)),
                "unexpected Docker address range on {network}"
            );
            return Ok(wire_endpoint(&network, subnet));
        }
        occupied.extend(
            pools
                .iter()
                .filter_map(|pool| pool["Subnet"].as_str()?.parse::<Ipv4Net>().ok()),
        );
    }
    let subnet = (0..2048u32)
        .map(|n| Ipv4Net::new(Ipv4Addr::from(0x0a80_0000 + (n << 12)), 20).unwrap())
        .find(|pool| {
            !occupied
                .iter()
                .any(|net| net.contains(pool) || pool.contains(net))
        })
        .context("no free /20 for the internal Wire bridge")?;
    let start = u32::from(subnet.network());
    let range = format!("{}/21", Ipv4Addr::from(start + 2048));
    execute(
        host,
        &[
            "network",
            "create",
            "--internal",
            "--opt",
            "com.docker.network.bridge.inhibit_ipv4=true",
            "--label",
            &format!("basedef.wire.bridge={base}"),
            "--subnet",
            &subnet.to_string(),
            "--ip-range",
            &range,
            &network,
        ],
        None,
    )?;
    Ok(wire_endpoint(&network, subnet))
}

fn install(
    m: &Manifest,
    name: &str,
    host: &Host,
    env: &[String],
    replace: bool,
    offline: bool,
) -> Result<()> {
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
    validate_env(env)?;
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
    let image = agent_image(host, &m.base, offline)?;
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
    let wire_network = wire_network(host, &prefix, &m.base)?;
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
        // Give the agent time to notify iroh peers before removing it.
        execute(host, &["stop", "--timeout", "4", &agent], None)?;
        execute(host, &["rm", &agent], None)?;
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
        "--network",
        &wire_network,
        "--cap-add",
        "NET_ADMIN",
        "-v",
        "/var/run/docker.sock:/var/run/docker.sock",
        "-v",
        &volume,
    ];
    let binding;
    if let Some(address) = wire::tailnet_binding(m, name) {
        binding = format!("{address}:{}", wire::PEER_PORT);
        args.extend(["--publish", &binding]);
    }
    for key in env {
        args.extend(["--env", key.as_str()]);
    }
    args.extend([
        "--pull=never",
        "--entrypoint",
        "/basedef",
        image.as_str(),
        "agent",
    ]);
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
    offline: bool,
) -> Result<()> {
    let mut pins = load_pins(m)?;
    for name in hosts {
        let host = &m.hosts[name];
        output::note(format_args!("[{name}] enrolling Host"));
        install(m, name, host, env, replace, offline)
            .with_context(|| format!("bootstrap {name}"))?;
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
        output::progress(format_args!(
            "[{name}] enrolled; public keys saved to {}",
            pins_path(m).display()
        ));
    }
    hydrate(m)?;
    m.validate()
}

async fn local(m: &Manifest, name: &str, req: &Request, mut emit: impl FnMut(&str)) -> Result<()> {
    let mut cmd = tokio::process::Command::from(docker(&m.hosts[name])?);
    if output::active() {
        cmd.stderr(Stdio::piped());
    }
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
    let mut stdin = child.stdin.take().unwrap();
    let request = serde_json::to_vec(req)?;
    let mut reader = BufReader::new(child.stdout.take().unwrap()).lines();
    let exchange = async {
        let send = async move { stdin.write_all(&request).await };
        let receive = async {
            while let Some(line) = reader.next_line().await? {
                emit(&line);
            }
            Ok(())
        };
        tokio::try_join!(send, receive)?;
        Ok(())
    };
    let status = output::wait(&mut child, exchange).await?;
    ensure!(status.success(), "{name}: Host operation failed");
    Ok(())
}

pub async fn call(m: &Manifest, name: &str, req: &Request) -> Result<()> {
    let host = &m.hosts[name];
    let emit = |line: &str| output::host(name, line);
    match req {
        Request::Apply { .. } => output::note(format_args!("[{name}] applying Manifest")),
        Request::Pull { service, .. } => output::note(format_args!("[{name}] pulling {service}")),
        Request::Deploy { service, .. } | Request::Accessory { service, .. } => {
            output::note(format_args!("[{name}] deploying {service}"))
        }
        Request::Rollback { service, version } => {
            let target = version.as_deref().unwrap_or("the previous Release");
            output::note(format_args!("[{name}] rolling back {service} to {target}"))
        }
        _ => {}
    }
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
    output::protect(files.values().flat_map(|values| values.values()));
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
        Request::Deploy { .. }
            | Request::Accessory { .. }
            | Request::Rollback { .. }
            | Request::Lifecycle { .. }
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
