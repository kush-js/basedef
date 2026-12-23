//! One-time enrollment via Docker on the local machine or an SSH Docker context.

pub(crate) mod access;
pub(crate) mod archive;
pub(crate) mod lease;
mod provision;
#[cfg(target_os = "linux")]
pub(crate) mod upgrade;
pub(crate) use provision::setup;

use crate::{
    control,
    iroh_config::PrivateIroh,
    manifest::{Host, Manifest, Transport},
    output, report,
    rpc::{LeaseId, Request},
    save,
    secrets::dotenv,
    terminal::{self, Activity},
    wire,
};
use anyhow::{Context as _, Result, bail, ensure};
use ipnet::Ipv4Net;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Serialize, Deserialize)]
pub(crate) struct Enrollment {
    pub base: String,
    pub host: String,
    pub policy: control::Policy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iroh: Option<Arc<PrivateIroh>>,
}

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
    output::child(&mut cmd);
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
            eprintln!("Could not pull {remote}; using the bundled Linux executable for {platform}");
        }
        let tag = format!("basedef-agent:{base}");
        execute(
            host,
            &["image", "import", "--platform", &platform, "-", &tag],
            Some(&archive::package(&platform)?),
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

fn iroh_profile(m: &Manifest) -> Result<String> {
    Ok(match &m.iroh {
        Some(private) => hex::encode(Sha256::digest(serde_json::to_vec(private)?)),
        None => String::new(),
    })
}

fn check_iroh_profile(host: &Host, container: &str, expected: &str) -> Result<()> {
    let enrolled = execute(
        host,
        &[
            "inspect",
            "-f",
            r#"{{index .Config.Labels "basedef.iroh-profile"}}"#,
            container,
        ],
        None,
    )?;
    ensure!(
        enrolled == expected,
        "{container}: iroh settings differ from Host enrollment; use host bootstrap --replace"
    );
    Ok(())
}

pub(crate) fn upgrade_agents(m: &Manifest, hosts: &[String], offline: bool) -> Result<()> {
    ensure!(!ci_auth(), "CI Deploy credentials cannot use host upgrade");
    let profile = iroh_profile(m)?;
    let activity = Activity::new("Upgrade", Some(hosts.len()));
    for name in hosts {
        activity.detail(format_args!("{name}"));
        let host = &m.hosts[name];
        let (Some(endpoint), Some(wire)) = (host.endpoint.as_ref(), m.wire.peers.get(name)) else {
            bail!(
                "{name}: host upgrade requires pinned control and Wire keys; bootstrap the Host first"
            );
        };
        check_iroh_profile(host, &format!("bd-{}-agent", m.base), &profile)?;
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
        activity.advance();
    }
    Ok(())
}

pub(crate) fn validate_env(env: &[String]) -> Result<()> {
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
    let switchboard = format!("{prefix}-switchboard");
    let owned = |container: &str, kind: &str| -> Result<bool> {
        if !exists(container)? {
            return Ok(false);
        }
        let owner = execute(
            host,
            &[
                "inspect",
                "-f",
                r#"{{index .Config.Labels "basedef.base"}} {{index .Config.Labels "basedef.host"}} {{index .Config.Labels "basedef.component"}}"#,
                container,
            ],
            None,
        )?;
        ensure!(
            owner == format!("{} {name} {kind}", m.base),
            "container {container} is not the {kind} enrolled as {name}"
        );
        Ok(true)
    };
    let current = owned(&agent, "agent")?;
    let routing = owned(&switchboard, "switchboard")?;
    ensure!(
        !exists(&format!("{agent}-next"))? && !exists(&format!("{agent}-previous"))?,
        "Host upgrade in progress or interrupted; resolve it before enrollment"
    );
    let profile = iroh_profile(m)?;
    if !replace && current {
        ensure!(env.is_empty(), "use --replace to update agent environment");
        check_iroh_profile(host, &agent, &profile)?;
        if routing {
            check_iroh_profile(host, &switchboard, &profile)?;
            execute(host, &["start", &switchboard], None)?;
        }
        execute(host, &["start", &agent], None)?;
        return Ok(());
    }
    ensure!(
        !routing || replace,
        "Switchboard exists without its agent; inspect state before using --replace"
    );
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
        iroh: m.iroh.clone(),
    };
    let mut archive = tar::Builder::new(Vec::new());
    archive::append_file(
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
    if current || routing {
        if current {
            execute(host, &["stop", "--timeout", "4", &agent], None)?;
            execute(host, &["rm", &agent], None)?;
        }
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
        if routing {
            execute(host, &["stop", "--timeout", "4", &switchboard], None)?;
            execute(host, &["rm", &switchboard], None)?;
        }
    }
    let label = format!("basedef.host={name}");
    let base = format!("basedef.base={}", m.base);
    let profile_label = format!("basedef.iroh-profile={profile}");
    let volume = format!("{prefix}-state:/state");
    let binding =
        wire::tailnet_binding(m, name).map(|address| format!("{address}:{}", wire::PEER_PORT));
    for (container, component, command) in [
        (
            &switchboard,
            "basedef.component=switchboard",
            "internal-switchboard",
        ),
        (&agent, "basedef.component=agent", "agent"),
    ] {
        let mut args = vec![
            "create",
            "--name",
            container,
            "--label",
            &label,
            "--label",
            &base,
            "--label",
            component,
            "--restart",
            "unless-stopped",
            "--network",
            &prefix,
            "-v",
            "/var/run/docker.sock:/var/run/docker.sock",
            "-v",
            &volume,
        ];
        if !profile.is_empty() {
            args.extend(["--label", &profile_label]);
        }
        if container == &switchboard {
            args.extend(["--network", &wire_network, "--cap-add", "NET_ADMIN"]);
            if let Some(binding) = &binding {
                args.extend(["--publish", binding]);
            }
        }
        for key in env {
            args.extend(["--env", key.as_str()]);
        }
        args.extend([
            "--pull=never",
            "--entrypoint",
            "/basedef",
            image.as_str(),
            command,
        ]);
        execute(host, &args, None)?;
    }
    execute(host, &["cp", "-", &format!("{agent}:/state")], Some(&tar))?;
    execute(host, &["start", &switchboard], None)?;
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
    let activity = Activity::new("Enroll", Some(hosts.len()));
    for name in hosts {
        activity.detail(format_args!("{name}"));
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
        activity.advance();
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
    let operation = lease::operation(req);
    let emit = |line: &str| output::host(name, operation, line);
    match operation {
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
            control::call(id, m.iroh.as_deref(), req, emit)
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
    owner: Option<LeaseId>,
) -> Result<()> {
    output::protect(files.values().flat_map(|values| values.values()));
    let manifest = std::sync::Arc::new(m.clone());
    batches(m, hosts, true, Phase::Change("Apply", None), |name| {
        let req = Request::Apply {
            manifest: manifest.clone(),
            dotenv: files.remove(name).expect("preflighted every selected Host"),
        };
        let req = match owner {
            Some(id) => lease::locked(id, req),
            None => req,
        };
        async move { call(m, name, &req).await }
    })
    .await
}

#[derive(Clone, Copy)]
enum Phase<'a> {
    Change(&'a str, Option<&'a str>),
    Query(&'static str),
    Stream,
}

pub async fn batch(m: &Manifest, hosts: &[String], req: Request) -> Result<()> {
    if let Request::Logs { options, .. } = &req {
        ensure!(
            !options.follow || !report::machine() || report::streaming(),
            "use --jsonl instead of --json to follow logs"
        );
    }
    let operation = lease::operation(&req);
    let phase = match operation {
        Request::Deploy { service, .. } | Request::Accessory { service, .. } => {
            Phase::Change("Deploy", Some(service))
        }
        Request::Rollback { service, .. } => Phase::Change("Rollback", Some(service)),
        Request::Pull { service, .. } => Phase::Change("Pull", Some(service)),
        Request::Prune(service) => Phase::Change("Prune", Some(service)),
        Request::Lifecycle { action, service } => Phase::Change(action, Some(service)),
        Request::Ingress => Phase::Change("Sync ingress", None),
        Request::Pair(_) => Phase::Change("Pair Host", None),
        Request::Lock(Some(true)) => Phase::Change("Lock", None),
        Request::Lock(Some(false)) => Phase::Change("Unlock", None),
        Request::Status(_) => Phase::Query("Status"),
        Request::Routes => Phase::Query("Switchboard"),
        Request::History(_) => Phase::Query("Releases"),
        Request::SecretsCheck => Phase::Query("Check secrets"),
        Request::SecretsStatus => Phase::Query("Secrets"),
        Request::Lock(None) => Phase::Query("Locks"),
        _ => Phase::Stream,
    };
    let rolling = matches!(
        operation,
        Request::Deploy { .. }
            | Request::Accessory { .. }
            | Request::Rollback { .. }
            | Request::Lifecycle { .. }
    );
    batches(m, hosts, rolling, phase, |name| call(m, name, &req)).await
}

async fn batches<'a, F: Future<Output = Result<()>>>(
    m: &Manifest,
    hosts: &'a [String],
    rolling: bool,
    phase: Phase<'_>,
    mut dispatch: impl FnMut(&'a str) -> F,
) -> Result<()> {
    if hosts.is_empty() {
        bail!("no matching Hosts");
    }
    let size = if rolling { m.boot.limit } else { hosts.len() };
    let activity = match phase {
        Phase::Change(label, _) => Activity::new(label, Some(hosts.len())),
        Phase::Query(label) => {
            terminal::heading(label, &m.base);
            Activity::new(label, None)
        }
        Phase::Stream => Activity::new("", None),
    };
    for (index, group) in hosts.chunks(size).enumerate() {
        if rolling && index > 0 {
            activity.detail(format_args!("Next batch in {}s", m.boot.wait));
            tokio::time::sleep(Duration::from_secs(m.boot.wait)).await;
        }
        if let [name] = group {
            activity.detail(format_args!("{name}"));
        } else {
            activity.detail(format_args!("{} Hosts", group.len()));
        }
        let jobs = group.iter().map(|name| {
            let task = dispatch(name);
            let activity = &activity;
            async move {
                if let Phase::Change(action, service) = phase && report::streaming() {
                    report::emit(serde_json::json!({"event":"start", "host":name, "action":action, "service":service}));
                }
                let result = task.await;
                if result.is_ok() {
                    activity.advance();
                }
                if let Phase::Change(action, service) = phase && report::machine() {
                    report::emit(serde_json::json!({"event":"operation", "host":name, "action":action, "service":service, "ok":result.is_ok()}));
                }
                result
            }
        });
        // Let all members finish before propagating failure; never start the next batch on failure.
        let results = futures_util::future::join_all(jobs).await;
        for result in results {
            result?;
        }
    }
    Ok(())
}
