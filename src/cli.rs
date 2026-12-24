//! Commands shared by operator workstations, CI runners, and the agent image.

#[cfg(target_os = "linux")]
use crate::agent;
use crate::{
    build, control, host, laptop,
    manifest::{Manifest, Service},
    output, report,
    rpc::{LeaseId, Logs, Request},
    secrets, terminal, wire,
};
use anyhow::{Context as _, Result, bail, ensure};
use clap::{Args, Parser, Subcommand};
use std::{io::IsTerminal, path::PathBuf, process::Stdio, time::Instant};
use tokio::process::Command as Process;

#[derive(Parser)]
#[command(
    name = "basedef",
    version,
    about = "Deploy Services to Linux Hosts using plain Docker",
    styles = terminal::styles(),
    color = if terminal::enabled() { clap::ColorChoice::Auto } else { clap::ColorChoice::Never },
    max_term_width = 104,
    after_help = "Quick start:\n  basedef init\n  basedef manifest check\n  basedef deploy api --dry-run\n\nAutomation:\n  basedef --json status api\n  basedef --jsonl logs api --follow"
)]
struct Cli {
    /// Read this Manifest directly, relative to the project root unless absolute.
    #[arg(short = 'c', long, global = true, default_value = crate::init::DEFAULT_MANIFEST, help_heading = "Target")]
    manifest: PathBuf,
    /// Merge a sibling destination overlay and select its dotenv file.
    #[arg(short = 'd', long, global = true, help_heading = "Target")]
    destination: Option<String>,
    /// Select Hosts by name, separated by commas.
    #[arg(long, global = true, value_delimiter = ',', help_heading = "Target")]
    host: Vec<String>,
    /// Limit operations to a Site.
    #[arg(long, global = true, help_heading = "Target")]
    site: Option<String>,
    /// Filter Hosts by tag, not image version.
    #[arg(long, global = true, help_heading = "Target")]
    tag: Option<String>,
    /// One JSON result on stdout. Implies --non-interactive.
    #[arg(long, global = true, conflicts_with = "jsonl", help_heading = "Output")]
    json: bool,
    /// Stream JSON events, one per line. Implies --non-interactive.
    #[arg(long, global = true, help_heading = "Output")]
    jsonl: bool,
    /// Plain output, no prompts. Never implies --yes.
    #[arg(long, global = true, help_heading = "Output")]
    non_interactive: bool,
    #[command(subcommand)]
    cmd: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Create a starter Manifest, private secrets template, hook samples and ignore rules.
    Init,
    /// Update this local CLI only. Use `host upgrade` for enrolled agents.
    Upgrade {
        /// Compare versions without downloading or installing the executable.
        #[arg(long)]
        check: bool,
        /// Select a release tag (e.g. v1.2.3) instead of the latest stable release.
        #[arg(long, env = "BASEDEF_VERSION", value_name = "TAG")]
        version: Option<String>,
    },
    /// Enroll Docker-ready Hosts, apply the Manifest, boot accessories and deploy.
    Setup {
        #[command(flatten)]
        deploy: Deploy,
        /// Forward an exported variable to the agent by name. Repeat for multiple variables.
        #[arg(long)]
        env: Vec<String>,
        #[command(flatten)]
        agent: AgentSource,
    },
    /// Apply the Manifest, then build, push and roll out a Release.
    Deploy {
        #[command(flatten)]
        options: Deploy,
        /// Use installed settings and secrets. Automatic with Deploy tokens or GitHub OIDC.
        #[arg(long)]
        skip_apply: bool,
        /// Preview image, Apply scope and rollout targets without contacting Hosts or running hooks.
        #[arg(long)]
        dry_run: bool,
    },
    /// Roll out a prebuilt Artifact without rebuilding.
    Redeploy(Deploy),
    /// Roll back to a retained Release, defaulting to the previous one.
    Rollback {
        version: Option<String>,
        #[arg(long)]
        service: Option<String>,
    },
    /// Build, publish or prefetch an Artifact.
    #[command(subcommand)]
    Build(Build),
    /// Validate and print the merged Manifest, or apply it as an administrator.
    Manifest {
        #[command(subcommand)]
        action: Option<ManifestAction>,
    },
    /// Show Host health, ready replicas and active Releases.
    #[command(alias = "details")]
    Status { service: Option<String> },
    /// Read or follow a workload's Docker logs.
    Logs {
        service: String,
        #[command(flatten)]
        options: Logs,
    },
    /// Manage Services, inspect Releases or run a command.
    #[command(subcommand, alias = "app")]
    Service(Workload),
    /// Manage databases, caches and other dependencies.
    #[command(subcommand)]
    Accessory(Workload),
    /// Prepare Docker, enroll Hosts and upgrade agents.
    #[command(subcommand)]
    Host(HostCmd),
    /// Sync public routing and TLS or inspect proxy logs.
    #[command(subcommand, alias = "proxy")]
    Ingress(Ingress),
    /// Access private Callsigns from this computer, using the original names and ports.
    #[command(subcommand)]
    Wire(laptop::Wire),
    /// Inspect the installed Wire routing directory.
    #[command(subcommand)]
    Switchboard(Switchboard),
    /// Print a private address. Use --host to target a specific placement.
    Callsign {
        service: String,
        /// Select one Wire membership, e.g. default or asia.
        #[arg(long)]
        wire: Option<String>,
    },
    /// Verify secret references or pair a vault.
    #[command(subcommand)]
    Secrets(Secrets),
    /// Manage the builder's Docker login.
    #[command(subcommand)]
    Registry(Registry),
    /// Inspect, acquire or release maintenance locks.
    #[command(subcommand)]
    Lock(Lock),
    /// Print your controller ID or issue a Deploy token.
    #[command(subcommand)]
    Auth(Auth),
    /// Read the selected Hosts' operation journals.
    Audit,
    /// Remove Releases beyond the retention limit.
    Prune { service: Option<String> },
    #[command(hide = true)]
    InternalWireAdmin,
    #[command(hide = true)]
    InternalWireRun { id: String },
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    Agent,
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    InternalSwitchboard,
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    InternalRpc,
    #[cfg(target_os = "linux")]
    #[command(name = "_alderson", hide = true)]
    InternalAlderson {
        #[arg(long)]
        ready: bool,
    },
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    InternalUpgrade {
        base: String,
        name: String,
        endpoint: String,
        wire: String,
        image: String,
    },
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    DeadboltJoin,
    #[command(external_subcommand)]
    Alias(Vec<String>),
}

impl Command {
    // Match the parsed operation, never an alias name or a raw argument vector.
    fn deploy_command(&self) -> Option<&'static str> {
        Some(match self {
            Self::Setup { .. } => "setup",
            Self::Deploy { dry_run: false, .. } => "deploy",
            Self::Redeploy(_) => "redeploy",
            Self::Rollback { .. } => "rollback",
            Self::Build(Build::Dev(_)) => "build dev",
            Self::Build(Build::Push(_)) => "build push",
            Self::Build(Build::Pull(_)) => "build pull",
            Self::Build(Build::Deliver(_)) => "build deliver",
            Self::Service(Workload::Boot(_)) => "service boot",
            Self::Service(Workload::Reboot(_)) => "service reboot",
            Self::Accessory(Workload::Boot(_)) => "accessory boot",
            Self::Accessory(Workload::Reboot(_)) => "accessory reboot",
            Self::Manifest {
                action: Some(ManifestAction::Apply),
            } => "manifest apply",
            _ => return None,
        })
    }
}
#[derive(Subcommand)]
enum ManifestAction {
    /// Validate the merged Manifest locally.
    Check,
    /// Install configuration and reconcile infrastructure on selected Hosts.
    Apply,
}
#[derive(Subcommand)]
enum Switchboard {
    /// Show private addresses, local targets and remote peers.
    Routes,
    /// Read the stable Wire networking container's logs.
    Logs(Logs),
}
#[derive(Subcommand)]
enum Lock {
    /// Check whether changes are blocked.
    Status,
    /// Block new changes on selected Hosts.
    Acquire,
    /// Allow changes on selected Hosts again.
    Release,
}
#[derive(Subcommand)]
enum Registry {
    /// Authenticate the local builder using the configured registry.
    Login,
    /// Remove the local registry login.
    Logout,
}
#[derive(Subcommand)]
enum Secrets {
    /// Show secret sources or pairing state without values.
    Status,
    /// Resolve installed references on each selected Host.
    Check,
    /// Read a pairing code from stdin for one Host.
    PairHost,
    /// Initialize the explicitly configured Deadbolt adapter on this workstation.
    Init { vault: String },
}
#[derive(Subcommand)]
enum Auth {
    /// Print the public controller identity.
    Id,
    /// Issue a short-lived credential. Output is secret.
    Token {
        /// Restrict the credential to this workload.
        #[arg(long)]
        service: Option<String>,
        /// Lifetime in seconds.
        #[arg(long, default_value_t = 600)]
        ttl: u64,
    },
}
#[derive(Subcommand)]
enum HostCmd {
    /// Install or renew opkssh + Pigeons for one Host, without touching Docker.
    Access(host::access::Login),
    /// Write a self-contained Linux cloud-init script for a new VPS. No SSH needed.
    CloudInit(host::access::Options),
    /// Prepare Docker over SSH, then enroll the containerized agent. Does not deploy Services.
    Setup(Enrollment),
    /// Enroll the agent through an existing Docker Engine (local or SSH).
    Bootstrap(Enrollment),
    /// Upgrade enrolled agents to this CLI version without changing enrollment or environment.
    Upgrade(AgentSource),
    /// Read the agent container logs.
    Logs(Logs),
    /// Show the Host and its workloads.
    Status,
}
#[derive(Args)]
struct AgentSource {
    /// Use the bundled Linux executable instead of pulling the agent from GHCR.
    #[arg(long)]
    offline: bool,
}
#[derive(Args)]
struct Enrollment {
    #[command(flatten)]
    source: AgentSource,
    /// Establish and verify opkssh + Pigeons, then enroll over that private SSH route.
    #[arg(long)]
    opkssh: bool,
    #[command(flatten)]
    access: host::access::Login,
    /// Forward an exported variable to the agent by name. Repeat for multiple variables.
    #[arg(long)]
    env: Vec<String>,
    /// Replace the agent container and enrollment policy, preserving its state volume.
    #[arg(long)]
    replace: bool,
}

impl Enrollment {
    async fn run(self, m: &mut Manifest, hosts: &[String], setup: bool) -> Result<()> {
        if self.opkssh {
            host::validate_env(&self.env)?;
            self.access
                .connect(m, hosts, if setup { "setup" } else { "bootstrap" })?;
        } else {
            self.access.require_plain()?;
            ensure!(
                !setup
                    || self.access.options.yes
                    || hosts
                        .iter()
                        .all(|h| m.hosts[h].address.as_deref() == Some("local")),
                "host setup on {} requires --yes to install Docker, enable startup at boot and grant root-equivalent Docker access over SSH",
                hosts.join(", ")
            );
            ensure!(
                setup || !self.access.options.yes,
                "host bootstrap --yes requires --opkssh"
            );
        }
        if setup {
            host::setup(m, hosts, &self.env, self.replace, self.source.offline).await
        } else {
            host::bootstrap(m, hosts, &self.env, self.replace, self.source.offline).await
        }
    }
}

#[derive(Subcommand)]
enum Ingress {
    /// Reconcile installed routes, certificates, DNS and ingress sidecars.
    Sync,
    /// Read proxy, tunnel connector or Alderson logs.
    Logs {
        /// Read cloudflared instead of the reverse proxy.
        #[arg(long, conflicts_with = "alderson")]
        tunnel: bool,
        /// Read the experimental Alderson sidecar instead of the reverse proxy.
        #[arg(long)]
        alderson: bool,
        #[command(flatten)]
        options: Logs,
    },
}
#[derive(Subcommand)]
enum Build {
    /// Build and push to the registry.
    Push(Deploy),
    /// Build, push and prefetch on target Hosts.
    Deliver(Deploy),
    /// Prefetch an Artifact without switching traffic.
    Pull(Deploy),
    /// Build and load into the local Docker Engine.
    Dev(Deploy),
}
#[derive(Subcommand)]
enum Workload {
    /// Create a Release from a prebuilt image.
    Boot(Deploy),
    /// Recreate from a prebuilt image and installed settings.
    Reboot(Deploy),
    /// Start the existing containers.
    Start { service: String },
    /// Drain traffic and stop, retaining containers.
    Stop { service: String },
    /// Restart the current containers without changing settings.
    Restart { service: String },
    /// Delete all Releases of this workload. Requires --yes.
    Remove {
        service: String,
        /// Confirm removal of every Release on the selected Hosts.
        #[arg(long, required = true)]
        yes: bool,
    },
    /// Read or follow the active containers' Docker logs.
    Logs {
        service: String,
        #[command(flatten)]
        options: Logs,
    },
    /// Run a command in the first replica on each selected Host.
    Exec {
        service: String,
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        argv: Vec<String>,
    },
    /// Inspect this workload's health and active Release.
    #[command(alias = "details")]
    Status { service: String },
    /// List the active and retained Releases.
    #[command(alias = "containers", alias = "artifacts")]
    Releases { service: String },
}
#[derive(Args)]
#[group(id = "DeployOptions")]
struct Deploy {
    /// By default deploy all Services in the Manifest.
    service: Option<String>,
    /// Pull a prebuilt Artifact. Do not build or push.
    #[arg(short = 'P', long)]
    skip_push: bool,
    /// Use an Artifact already present on each Host. Skip build, push and pull.
    #[arg(long, conflicts_with = "skip_push")]
    local_image: bool,
    /// Build without reusing the Docker build cache.
    #[arg(long,conflicts_with_all=["skip_push","local_image"])]
    no_cache: bool,
    /// Release tag (default: Git HEAD, or the tag of a pinned prebuilt Artifact).
    #[arg(long)]
    version: Option<String>,
}

const STARTER: &str = r#"base: demo
hosts:
  dev:
    address: local  # Or deploy@server.example.org for Docker over SSH
services:
  api:
    artifact: registry.example.com/team/api
    hosts: [dev]
    port: 3000
    # callsign: api  # Opt into receiving private TCP traffic at api.wire:3000
    health: {path: /health, timeout: 60, on_failure: restart}
    # Default: env.secret reads basedef/secrets, no secret manager required.
    # env:
    #   secret: [DATABASE_URL, API_KEY]
# Point DNS to the ingress Host, or explicitly enable Cloudflare manage_dns.
# For a dedicated iroh front Host, see https://basedef.sh/docs/load-balancers/
# ingress:
#   proxy: caddy  # default; or haproxy
#   hosts: [dev]
#   routes: {api.example.com: api}
#   tls:
#     email: ops@example.com
#     cloudflare: {zone_id: YOUR_ZONE_ID, token: dotenv://CF_API_TOKEN, proxied: true, manage_dns: false}
"#;

fn selected(m: &Manifest, hosts: &[String], service: &str) -> Result<Vec<String>> {
    let svc = m.workload(service)?;
    Ok(svc
        .hosts
        .iter()
        .filter(|h| hosts.contains(h))
        .cloned()
        .collect())
}

#[derive(PartialEq, Clone, Copy)]
enum Flow<'a> {
    ApplyAndDeploy { destination: Option<&'a str> },
    Plan { apply: bool },
    Deploy,
    Push,
    Deliver,
    Pull,
    Dev,
    Accessory,
    SetupAccessory(LeaseId),
    SetupService(LeaseId),
}

async fn apply_manifest(m: &Manifest, hosts: &[String], destination: Option<&str>) -> Result<()> {
    let files = secrets::dotenv::prepare(m, hosts, destination)?;
    host::apply(m, hosts, files, None).await
}

async fn deliver(m: &Manifest, hosts: &[String], opts: &Deploy, flow: Flow<'_>) -> Result<()> {
    let accessory = matches!(flow, Flow::Accessory | Flow::SetupAccessory(_));
    let services = if accessory {
        &m.accessories
    } else {
        &m.services
    };
    if let Some(name) = &opts.service {
        ensure!(
            services.contains_key(name),
            "unknown Service or accessory {name}"
        );
    }
    let skip = opts.skip_push || opts.local_image || accessory || flow == Flow::Pull;
    ensure!(
        !skip || !matches!(flow, Flow::Push | Flow::Dev | Flow::Deliver),
        "build requires a buildable Artifact"
    );
    let mut matched = false;
    let mut releases = Vec::new();
    for name in services
        .keys()
        .filter(|name| opts.service.as_ref().is_none_or(|s| s == *name))
    {
        let target = selected(m, hosts, name)?;
        if target.is_empty() {
            continue;
        }
        let svc = &services[name];
        let version = build::version(svc, opts.version.as_deref(), skip).await?;
        let image = build::artifact(svc, &version)?;
        ensure!(
            skip || !image.contains('@'),
            "digest-pinned Artifacts require --skip-push"
        );
        if let Flow::Plan { apply } = flow {
            let apply_hosts = if apply { hosts } else { &[] };
            if report::machine() {
                report::emit(serde_json::json!({
                    "event":"plan", "base":m.base, "service":name, "artifact":image, "version":version,
                    "hosts":target, "apply_hosts":apply_hosts, "build":!skip, "pull":!opts.local_image
                }));
            } else {
                if !matched {
                    let scope = if apply {
                        hosts.join(", ")
                    } else {
                        "skipped".to_owned()
                    };
                    terminal::progress(format_args!("Manifest Apply: {scope}"));
                }
                let steps = if opts.local_image {
                    "local image"
                } else if skip {
                    "pull"
                } else {
                    "build, push, pull"
                };
                terminal::progress(format_args!(
                    "{name}: {image} ({steps}) → {}",
                    target.join(", ")
                ));
            }
            matched = true;
            continue;
        }
        matched = true;
        if matches!(flow, Flow::Push | Flow::Dev | Flow::Deliver | Flow::Pull) {
            output::service(name);
            output::release(&version);
            output::progress(format_args!("{name}: {image}"));
            if !skip {
                build::build(m, name, &version, opts.no_cache, flow != Flow::Dev).await?;
            }
            if matches!(flow, Flow::Deliver | Flow::Pull) {
                host::batch(
                    m,
                    &target,
                    Request::Pull {
                        service: name.clone(),
                        version,
                    },
                )
                .await?;
            }
        } else {
            releases.push((name, target, version, image));
        }
    }
    ensure!(matched, "no matching workloads on the selected Hosts");
    if releases.is_empty() {
        return Ok(());
    }

    // Finish local validation before contacting any Host. Reserve even the
    // last batch before installing a Manifest or starting the first hook.
    let files = match flow {
        Flow::ApplyAndDeploy { destination } => {
            Some(secrets::dotenv::prepare(m, hosts, destination)?)
        }
        _ => None,
    };
    let mut targets = Vec::new();
    if !matches!(flow, Flow::SetupAccessory(_) | Flow::SetupService(_)) {
        for host in hosts {
            if files.is_some() {
                targets.push((host.as_str(), None));
            } else if let Some((service, ..)) =
                releases.iter().find(|(_, to, ..)| to.contains(host))
            {
                let scope = (!opts.local_image).then_some(service.as_str());
                targets.push((host.as_str(), scope));
            }
        }
    }
    let deploy = async |owner| {
        if let Some(files) = files {
            host::apply(m, hosts, files, Some(owner))
                .await
                .context("Manifest Apply failed; no Services deployed")?;
        }
        for (name, target, version, image) in releases {
            output::service(name);
            output::release(&version);
            output::progress(format_args!("{name}: {image}"));
            if !skip {
                build::build(m, name, &version, opts.no_cache, true).await?;
            }
            build::hook("pre-deploy", &m.base, name, &version).await?;
            let request = if accessory {
                Request::Accessory {
                    service: name.clone(),
                    version: version.clone(),
                    local: opts.local_image,
                    replace: flow == Flow::Accessory,
                }
            } else {
                Request::Deploy {
                    service: name.clone(),
                    version: version.clone(),
                    local: opts.local_image,
                }
            };
            host::batch(m, &target, host::lease::locked(owner, request)).await?;
            build::hook("post-deploy", &m.base, name, &version).await?;
        }
        Ok(())
    };
    match flow {
        Flow::SetupAccessory(owner) | Flow::SetupService(owner) => deploy(owner).await,
        _ => host::lease::run(m, targets, deploy).await,
    }
}

async fn workload(m: &Manifest, hosts: &[String], op: Workload, accessory: bool) -> Result<()> {
    let (name, request) = match op {
        Workload::Boot(mut opts) | Workload::Reboot(mut opts) => {
            opts.skip_push = true;
            return deliver(
                m,
                hosts,
                &opts,
                if accessory {
                    Flow::Accessory
                } else {
                    Flow::Deploy
                },
            )
            .await;
        }
        Workload::Status { service } => (service.clone(), Request::Status(Some(service))),
        Workload::Releases { service } => (service.clone(), Request::History(service)),
        Workload::Exec { service, argv } => (service.clone(), Request::Exec { service, argv }),
        Workload::Logs { service, options } => {
            (service.clone(), Request::Logs { service, options })
        }
        other => {
            let (service, action) = match other {
                Workload::Start { service } => (service, "start"),
                Workload::Stop { service } => (service, "stop"),
                Workload::Restart { service } => (service, "restart"),
                Workload::Remove { service, yes: true } => (service, "remove"),
                _ => bail!("removal requires --yes"),
            };
            (
                service.clone(),
                Request::Lifecycle {
                    service,
                    action: action.into(),
                },
            )
        }
    };
    ensure!(
        if accessory {
            m.accessories.contains_key(&name)
        } else {
            m.services.contains_key(&name)
        },
        "unknown workload {name}"
    );
    host::batch(m, &selected(m, hosts, &name)?, request).await
}

// clap treats aliases as external commands and leaves everything after the
// name unparsed. Resolve selectors before looking up the expansion: the alias
// may exist only in the chosen file, or mean something different there.
fn resolve_alias(cli: Cli) -> Result<(Cli, Manifest)> {
    let Command::Alias(args) = &cli.cmd else {
        let m = Manifest::load(&cli.manifest, cli.destination.as_deref())?;
        return Ok((cli, m));
    };
    let expand = |command: &[String]| {
        let argv = std::env::args_os();
        let prefix = argv.len() - args.len();
        Cli::try_parse_from(
            argv.take(prefix).chain(
                command
                    .iter()
                    .chain(&args[1..])
                    .map(std::ffi::OsString::from),
            ),
        )
    };
    // Let clap recognize program arguments in an exec alias (e.g. psql -c).
    // It also handles aliases that supply their own selectors.
    if let Ok(original) = Manifest::load(&cli.manifest, cli.destination.as_deref())
        && let Some(command) = original.aliases.get(&args[0])
        && let Ok(parsed) = expand(command)
    {
        if parsed.manifest == cli.manifest && parsed.destination == cli.destination {
            return Ok((parsed, original));
        }
        let selected = Manifest::load(&parsed.manifest, parsed.destination.as_deref())?;
        if selected.aliases.get(&args[0]) == Some(command) {
            return Ok((parsed, selected));
        }
    }
    // The original Manifest or alias may be missing, or its command may
    // reject options accepted by the override. Extract only the selectors.
    let mut manifest = cli.manifest.as_path();
    let mut destination = cli.destination.as_deref();
    let mut tail = args[1..]
        .iter()
        .map(String::as_str)
        .take_while(|s| *s != "--");
    while let Some(arg) = tail.next() {
        let (option, value) = match arg {
            "-c" | "--manifest" | "-d" | "--destination" => (
                arg,
                tail.next()
                    .with_context(|| format!("{arg} requires a value"))?,
            ),
            _ if arg.starts_with("-c") || arg.starts_with("-d") => {
                (&arg[..2], arg[2..].strip_prefix('=').unwrap_or(&arg[2..]))
            }
            _ => match arg.split_once('=') {
                Some(pair) => pair,
                None => continue,
            },
        };
        match option {
            "-c" | "--manifest" => manifest = value.as_ref(),
            "-d" | "--destination" => destination = Some(value),
            _ => {}
        }
    }
    let mut m = Manifest::load(manifest, destination)?;
    let command = m
        .aliases
        .get(&args[0])
        .with_context(|| format!("unknown command {}", args[0]))?;
    let expanded = expand(command)?;
    if expanded.manifest != manifest || expanded.destination.as_deref() != destination {
        // An expansion can supply a destination of its own.
        m = Manifest::load(&expanded.manifest, expanded.destination.as_deref())?;
    }
    Ok((expanded, m))
}

pub async fn run() -> Result<()> {
    // Clap can return help, version or a usage error before producing a Cli.
    // Only use this early selection for diagnostics; parsed flags win for exec.
    let (mut json, mut jsonl, mut plain) = (false, false, false);
    for arg in std::env::args_os().skip(1).take_while(|a| a != "--") {
        json |= arg == "--json";
        jsonl |= arg == "--jsonl";
        plain |= arg == "--non-interactive";
    }
    report::configure(json, jsonl && !json, plain);
    let cli = Cli::try_parse()?;
    let alias = matches!(cli.cmd, Command::Alias(_));
    if !alias {
        report::configure(cli.json, cli.jsonl, cli.non_interactive);
    }
    if let Command::Wire(op) = &cli.cmd
        && op.local()
    {
        return op.run(None, &[]).await;
    }
    match cli.cmd {
        Command::Upgrade { check, version } => {
            ensure!(
                cli.host.is_empty() && cli.site.is_none() && cli.tag.is_none(),
                "upgrade only updates the local CLI; use `basedef host upgrade` for Hosts"
            );
            return crate::upgrade::run(check, version.as_deref()).await;
        }
        Command::InternalWireAdmin => return laptop::admin().await,
        Command::InternalWireRun { id } => return laptop::daemon(&id).await,
        #[cfg(target_os = "linux")]
        Command::Agent => return agent::serve().await,
        #[cfg(target_os = "linux")]
        Command::InternalSwitchboard => return wire::serve().await,
        #[cfg(target_os = "linux")]
        Command::InternalRpc => return agent::proxy().await,
        #[cfg(target_os = "linux")]
        Command::InternalAlderson { ready } => return crate::ingress::alderson::run(ready).await,
        #[cfg(target_os = "linux")]
        Command::InternalUpgrade {
            base,
            name,
            endpoint,
            wire,
            image,
        } => {
            return host::upgrade::replace(&base, &name, &endpoint, &wire, &image).await;
        }
        #[cfg(target_os = "linux")]
        Command::DeadboltJoin => return secrets::deadbolt_join().await,
        Command::Init => {
            crate::init::init(&cli.manifest, STARTER)?;
            if report::machine() {
                report::emit(serde_json::json!({"event":"init","path":cli.manifest}));
            } else {
                terminal::progress(format_args!(
                    "Created {}. Review basedef/secrets, basedef/hooks and the ignore rules.",
                    cli.manifest.display()
                ));
            }
            return Ok(());
        }
        Command::Auth(Auth::Id) => {
            let id = control::controller_id()?;
            if report::machine() {
                report::emit(serde_json::json!({"event":"identity","id":id}));
            } else {
                println!("{id}");
            }
            return Ok(());
        }
        _ => {}
    }
    let (cli, mut m) = resolve_alias(cli)?;
    if alias {
        report::configure(cli.json, cli.jsonl, cli.non_interactive);
    }
    ensure!(crate::manifest::label(&m.base), "invalid Base name");
    host::hydrate(&mut m)?;
    m.validate()?;
    // Only the operator uses output. Neither Apply nor setup's subsequent
    // validation and Apply should have access to this configuration.
    let Some(command) = cli.cmd.deploy_command() else {
        return dispatch(cli, m).await;
    };
    let session = m
        .output
        .take()
        .and_then(|config| config.start(&m, command, cli.destination.as_deref()));
    let start = Instant::now();
    terminal::heading(command, &m.base);
    let operation = dispatch(cli, m);
    if let Some(session) = session {
        session.run(operation).await?;
    } else {
        operation.await?;
    }
    terminal::complete(command, start);
    Ok(())
}

async fn dispatch(cli: Cli, mut m: Manifest) -> Result<()> {
    for h in &cli.host {
        ensure!(m.hosts.contains_key(h), "unknown Host {h}");
    }
    let hosts: Vec<_> = m
        .hosts
        .iter()
        .filter(|(name, h)| {
            (cli.host.is_empty() || cli.host.contains(name))
                && cli.site.as_ref().is_none_or(|s| h.site.as_ref() == Some(s))
                && cli.tag.as_ref().is_none_or(|s| h.tags.contains(s))
        })
        .map(|(name, _)| name.clone())
        .collect();
    ensure!(!hosts.is_empty(), "no matching Hosts");
    let request = match cli.cmd {
        Command::Manifest { action: None } => {
            if report::machine() {
                report::emit(serde_json::json!({"event":"manifest","manifest":m}));
            } else {
                print!("{}", serde_yaml_ng::to_string(&m)?);
            }
            return Ok(());
        }
        Command::Manifest {
            action: Some(ManifestAction::Check),
        } => {
            if report::machine() {
                report::emit(serde_json::json!({"event":"check","base":m.base,"valid":true}));
            } else if terminal::enabled() {
                terminal::heading("manifest check", &m.base);
                println!(
                    "  {}  Valid Manifest  ·  Hosts {}  ·  Services {}  ·  Accessories {}",
                    console::style("✓").green().bright(),
                    m.hosts.len(),
                    m.services.len(),
                    m.accessories.len()
                );
            } else {
                println!("{}: valid Manifest", m.base);
            }
            return Ok(());
        }
        Command::Manifest {
            action: Some(ManifestAction::Apply),
        } => return apply_manifest(&m, &hosts, cli.destination.as_deref()).await,
        Command::Host(HostCmd::Access(options)) => {
            terminal::heading("host access", &m.base);
            return options.connect(&mut m, &hosts, "access");
        }
        Command::Host(HostCmd::CloudInit(options)) => {
            terminal::heading("host cloud-init", &m.base);
            return options.cloud_init(&m, &hosts);
        }
        Command::Host(HostCmd::Setup(options)) => {
            terminal::heading("host setup", &m.base);
            return options.run(&mut m, &hosts, true).await;
        }
        Command::Host(HostCmd::Bootstrap(options)) => {
            terminal::heading("host bootstrap", &m.base);
            return options.run(&mut m, &hosts, false).await;
        }
        Command::Host(HostCmd::Upgrade(source)) => {
            terminal::heading("host upgrade", &m.base);
            return host::upgrade_agents(&m, &hosts, source.offline);
        }
        Command::Host(HostCmd::Logs(options)) => Request::Logs {
            service: "@agent".into(),
            options,
        },
        Command::Host(HostCmd::Status) => Request::Status(None),
        Command::Setup { deploy, env, agent } => {
            let placed = |s: &Service| s.hosts.iter().any(|h| hosts.contains(h));
            // An explicit target must match before enrollment or Apply. With no
            // target, a data-only Host can finish setup without a Service Deploy.
            if let Some(name) = &deploy.service {
                let service = m
                    .services
                    .get(name)
                    .with_context(|| format!("unknown Service {name}"))?;
                ensure!(placed(service), "{name}: no matching Hosts");
            }
            let files = secrets::dotenv::prepare(&m, &hosts, cli.destination.as_deref())?;
            host::bootstrap(&mut m, &hosts, &env, false, agent.offline).await?;
            let targets = hosts.iter().map(|h| (h.as_str(), None)).collect();
            return host::lease::run(&m, targets, async |owner| {
                host::apply(&m, &hosts, files, Some(owner)).await?;
                if m.accessories.values().any(placed) {
                    let opt = Deploy {
                        service: None,
                        version: None,
                        skip_push: true,
                        local_image: deploy.local_image,
                        no_cache: false,
                    };
                    deliver(&m, &hosts, &opt, Flow::SetupAccessory(owner)).await?;
                }
                if m.services.values().any(placed) {
                    deliver(&m, &hosts, &deploy, Flow::SetupService(owner)).await?;
                }
                Ok(())
            })
            .await;
        }
        Command::Deploy {
            options,
            skip_apply,
            dry_run,
        } => {
            let apply = !skip_apply && !host::ci_auth();
            let flow = if dry_run {
                terminal::heading("deploy plan", &m.base);
                Flow::Plan { apply }
            } else if apply {
                Flow::ApplyAndDeploy {
                    destination: cli.destination.as_deref(),
                }
            } else {
                Flow::Deploy
            };
            return deliver(&m, &hosts, &options, flow).await;
        }
        Command::Redeploy(mut opts) => {
            opts.skip_push = true;
            return deliver(&m, &hosts, &opts, Flow::Deploy).await;
        }
        Command::Build(op) => {
            let (o, f) = match op {
                Build::Push(o) => (o, Flow::Push),
                Build::Dev(o) => (o, Flow::Dev),
                Build::Deliver(o) => (o, Flow::Deliver),
                Build::Pull(o) => (o, Flow::Pull),
            };
            return deliver(&m, &hosts, &o, f).await;
        }
        Command::Rollback { version, service } => {
            let name = service
                .or_else(|| {
                    (m.services.len() == 1).then(|| m.services.keys().next().unwrap().clone())
                })
                .context("specify --service for rollback")?;
            let target = selected(&m, &hosts, &name)?;
            output::service(&name);
            if let Some(version) = &version {
                output::release(version);
            }
            let targets = target.iter().map(|h| (h.as_str(), None)).collect();
            return host::lease::run(&m, targets, async |owner| {
                let request = Request::Rollback {
                    service: name,
                    version,
                };
                host::batch(&m, &target, host::lease::locked(owner, request)).await
            })
            .await;
        }
        Command::Service(op) => return workload(&m, &hosts, op, false).await,
        Command::Accessory(op) => return workload(&m, &hosts, op, true).await,
        Command::Status {
            service: Some(name),
        } => {
            return host::batch(
                &m,
                &selected(&m, &hosts, &name)?,
                Request::Status(Some(name)),
            )
            .await;
        }
        Command::Status { service: None } => Request::Status(None),
        Command::Logs { service, options } => {
            return host::batch(
                &m,
                &selected(&m, &hosts, &service)?,
                Request::Logs { service, options },
            )
            .await;
        }
        Command::Ingress(op) => {
            let ing = m.ingress.as_ref().context("no ingress configured")?;
            let targets = hosts
                .into_iter()
                .filter(|h| ing.hosts.contains(h))
                .collect::<Vec<_>>();
            let req = match op {
                Ingress::Sync => Request::Ingress,
                Ingress::Logs {
                    tunnel,
                    alderson,
                    options,
                } => Request::Logs {
                    service: if alderson {
                        ensure!(ing.alderson.is_some(), "no Alderson sidecar configured");
                        "@alderson"
                    } else if tunnel {
                        "@cloudflared"
                    } else {
                        "@ingress"
                    }
                    .into(),
                    options,
                },
            };
            return host::batch(&m, &targets, req).await;
        }
        Command::Wire(op) => return op.run(Some(&m), &hosts).await,
        Command::Switchboard(Switchboard::Routes) => Request::Routes,
        Command::Switchboard(Switchboard::Logs(options)) => Request::Logs {
            service: "@switchboard".into(),
            options,
        },
        Command::Callsign { service, wire } => {
            let svc = m.workload(&service)?;
            let callsign = svc.callsign.as_deref().with_context(|| {
                format!("{service} has no explicit Callsign; set callsign: to receive Wire traffic")
            })?;
            if let Some(scope) = &wire {
                ensure!(
                    svc.wires.contains(scope),
                    "{service} is not on Wire {scope}"
                );
            }
            if !cli.host.is_empty() {
                for host in &hosts {
                    ensure!(
                        svc.hosts.contains(host),
                        "{service} is not placed on {host}"
                    );
                }
            }
            let address = |value: std::fmt::Arguments<'_>| {
                if report::machine() {
                    report::emit(
                        serde_json::json!({"event":"callsign","service":service,"address":value.to_string()}),
                    );
                } else {
                    println!("{value}");
                }
            };
            let Some(port) = svc.port else {
                ensure!(cli.host.is_empty(), "workload has no Wire port");
                address(format_args!("{callsign}"));
                return Ok(());
            };
            for scope in svc
                .wires
                .iter()
                .filter(|s| wire.as_ref().is_none_or(|w| w == *s))
            {
                let suffix = wire::suffix(scope);
                if cli.host.is_empty() {
                    address(format_args!("{callsign}.{suffix}:{port}"));
                } else {
                    for host in &hosts {
                        address(format_args!("{callsign}.{host}.{suffix}:{port}"));
                    }
                }
            }
            return Ok(());
        }
        Command::Secrets(Secrets::PairHost) => {
            ensure!(hosts.len() == 1, "select one Host with --host");
            if report::unattended() {
                ensure!(
                    !std::io::stdin().is_terminal(),
                    "pipe the Deadbolt pairing code on stdin"
                );
            } else {
                eprintln!("Deadbolt pairing code (stdin):");
            }
            let mut code = String::new();
            std::io::stdin().read_line(&mut code)?;
            ensure!(
                !code.trim().is_empty(),
                "missing Deadbolt pairing code on stdin"
            );
            Request::Pair(code.trim().into())
        }
        Command::Secrets(Secrets::Init { vault }) => {
            ensure!(
                secrets::deadbolt_configured(&m),
                "secrets init requires a deadbolt:// reference or secrets.provider: deadbolt"
            );
            ensure!(
                !report::unattended(),
                "secrets init requires an interactive terminal"
            );
            return build::run(
                Process::new("deadbolt")
                    .arg("init")
                    .arg(vault)
                    .stdin(Stdio::inherit()),
            )
            .await;
        }
        Command::Secrets(Secrets::Status) => Request::SecretsStatus,
        Command::Secrets(Secrets::Check) => Request::SecretsCheck,
        Command::Auth(Auth::Token { service, ttl }) => {
            if let Some(s) = &service {
                m.workload(s)?;
            }
            let token = control::token(&m.base, service.as_deref(), ttl)?;
            if report::machine() {
                report::emit(serde_json::json!({"event":"token","token":token}));
            } else {
                println!("{token}");
            }
            return Ok(());
        }
        Command::Lock(op) => Request::Lock(match op {
            Lock::Acquire => Some(true),
            Lock::Release => Some(false),
            Lock::Status => None,
        }),
        Command::Registry(Registry::Login) => {
            return build::login(&m, cli.destination.as_deref()).await;
        }
        Command::Registry(Registry::Logout) => {
            return build::run(
                Process::new("docker")
                    .arg("logout")
                    .arg(&m.registry.context("registry required")?.server),
            )
            .await;
        }
        Command::Audit => Request::Audit,
        Command::Prune { service } => {
            if let Some(s) = &service {
                m.workload(s)?;
            }
            for (name, _) in m
                .workloads()
                .filter(|(n, _)| service.as_ref().is_none_or(|s| s == *n))
            {
                let group = selected(&m, &hosts, name)?;
                if !group.is_empty() {
                    host::batch(&m, &group, Request::Prune(name.clone())).await?;
                }
            }
            return Ok(());
        }
        _ => bail!("invalid command alias"),
    };
    host::batch(&m, &hosts, request).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_deploy_and_global_destinations() {
        let cli = Cli::try_parse_from([
            "basedef",
            "deploy",
            "api",
            "-P",
            "-d",
            "prod",
            "--version",
            "deadbeef",
        ])
        .unwrap();
        assert_eq!(cli.destination.as_deref(), Some("prod"));
        let Command::Deploy { options: opts, .. } = cli.cmd else {
            panic!()
        };
        assert!(opts.skip_push && opts.version.as_deref() == Some("deadbeef"));
        assert!(Cli::try_parse_from(["basedef", "deploy", "-P", "--no-cache"]).is_err());
    }
}
