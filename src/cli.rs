//! Commands shared by operator workstations, CI runners, and the agent image.

#[cfg(target_os = "linux")]
use crate::agent;
use crate::{
    build, control, host,
    manifest::{Manifest, Service},
    output,
    rpc::{Logs, Request},
    secrets, wire,
};
use anyhow::{Context as _, Result, bail, ensure};
use clap::{Args, Parser, Subcommand};
use std::{path::PathBuf, process::Stdio};
use tokio::process::Command as Process;

#[derive(Parser)]
#[command(
    name = "basedef",
    version,
    about = "Deploy Services to Linux Hosts using plain Docker"
)]
struct Cli {
    /// Read this Manifest directly, relative to the project root unless absolute.
    #[arg(short = 'c', long, global = true, default_value = crate::init::DEFAULT_MANIFEST)]
    manifest: PathBuf,
    /// Merge a sibling destination overlay and select its dotenv file.
    #[arg(short = 'd', long, global = true)]
    destination: Option<String>,
    #[arg(long, global = true, value_delimiter = ',')]
    host: Vec<String>,
    #[arg(long, global = true)]
    site: Option<String>,
    #[arg(long, global = true)]
    tag: Option<String>,
    #[command(subcommand)]
    cmd: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Create a starter Manifest, private secrets template, hook samples and ignore rules.
    Init,
    /// Enroll Docker-ready Hosts, apply the Manifest, boot accessories and deploy.
    Setup {
        #[command(flatten)]
        deploy: Deploy,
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
    },
    /// Roll out a prebuilt Artifact without rebuilding.
    Redeploy(Deploy),
    /// Roll back to a retained Release, defaulting to the previous one.
    Rollback {
        version: Option<String>,
        #[arg(long)]
        service: Option<String>,
    },
    #[command(subcommand)]
    Build(Build),
    /// Validate and print the merged Manifest, or apply it as an administrator.
    Manifest {
        #[command(subcommand)]
        action: Option<ManifestAction>,
    },
    #[command(alias = "details")]
    Status {
        service: Option<String>,
    },
    Logs {
        service: String,
        #[command(flatten)]
        options: Logs,
    },
    #[command(subcommand, alias = "app")]
    Service(Workload),
    #[command(subcommand)]
    Accessory(Workload),
    #[command(subcommand)]
    Host(HostCmd),
    #[command(subcommand, alias = "proxy")]
    Ingress(Ingress),
    #[command(subcommand)]
    Switchboard(Switchboard),
    /// Print a private address. Use --host to target a specific placement.
    Callsign {
        service: String,
        /// Select one Wire membership, e.g. default or asia.
        #[arg(long)]
        wire: Option<String>,
    },
    #[command(subcommand)]
    Secrets(Secrets),
    #[command(subcommand)]
    Registry(Registry),
    #[command(subcommand)]
    Lock(Lock),
    #[command(subcommand)]
    Auth(Auth),
    Audit,
    Prune {
        service: Option<String>,
    },
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    Agent,
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    InternalRpc,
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
            Self::Deploy { .. } => "deploy",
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
    Check,
    Apply,
}
#[derive(Subcommand)]
enum Switchboard {
    Routes,
}
#[derive(Subcommand)]
enum Lock {
    Status,
    Acquire,
    Release,
}
#[derive(Subcommand)]
enum Registry {
    Login,
    Logout,
}
#[derive(Subcommand)]
enum Secrets {
    Status,
    Check,
    PairHost,
    /// Initialize the explicitly configured Deadbolt adapter on this workstation.
    Init {
        vault: String,
    },
}
#[derive(Subcommand)]
enum Auth {
    Id,
    Token {
        #[arg(long)]
        service: Option<String>,
        #[arg(long, default_value_t = 600)]
        ttl: u64,
    },
}
#[derive(Subcommand)]
enum HostCmd {
    /// Prepare Docker over SSH, then enroll the containerized agent. Does not deploy Services.
    Setup {
        /// Allow remote Docker installation, startup at boot and root-equivalent Docker group access.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        agent: Enrollment,
    },
    /// Enroll the agent through an existing Docker Engine (local or SSH).
    Bootstrap(Enrollment),
    /// Upgrade enrolled agents to this CLI version without changing enrollment or environment.
    Upgrade(AgentSource),
    Logs(Logs),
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
    /// Forward an exported variable to the agent by name. Repeat for multiple variables.
    #[arg(long)]
    env: Vec<String>,
    /// Replace the agent container and enrollment policy, preserving its state volume.
    #[arg(long)]
    replace: bool,
}
#[derive(Subcommand)]
enum Ingress {
    Sync,
    Logs {
        #[arg(long)]
        tunnel: bool,
        #[command(flatten)]
        options: Logs,
    },
}
#[derive(Subcommand)]
enum Build {
    Push(Deploy),
    Deliver(Deploy),
    Pull(Deploy),
    Dev(Deploy),
}
#[derive(Subcommand)]
enum Workload {
    Boot(Deploy),
    Reboot(Deploy),
    Start {
        service: String,
    },
    Stop {
        service: String,
    },
    Restart {
        service: String,
    },
    Remove {
        service: String,
        #[arg(long, required = true)]
        yes: bool,
    },
    Logs {
        service: String,
        #[command(flatten)]
        options: Logs,
    },
    Exec {
        service: String,
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        argv: Vec<String>,
    },
    #[command(alias = "details")]
    Status {
        service: String,
    },
    #[command(alias = "containers", alias = "artifacts")]
    Releases {
        service: String,
    },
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
    Deploy,
    Push,
    Deliver,
    Pull,
    Dev,
    Accessory,
    SetupAccessory,
}

async fn apply_manifest(m: &Manifest, hosts: &[String], destination: Option<&str>) -> Result<()> {
    let files = secrets::dotenv::prepare(m, hosts, destination)?;
    host::apply(m, hosts, files).await
}

async fn deliver(m: &Manifest, hosts: &[String], opts: &Deploy, flow: Flow<'_>) -> Result<()> {
    let accessory = matches!(flow, Flow::Accessory | Flow::SetupAccessory);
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
        // Apply once, only after finding an actual rollout. The Service narrows
        // Releases, not the Hosts that need the full Wire and ingress config.
        if !matched && let Flow::ApplyAndDeploy { destination } = flow {
            apply_manifest(m, hosts, destination)
                .await
                .context("Manifest Apply failed; no Services deployed")?;
        }
        matched = true;
        output::service(name);
        output::release(&version);
        output::progress(format_args!("{name}: {image}"));
        if !skip {
            build::build(m, name, &version, opts.no_cache, flow != Flow::Dev).await?;
        }
        match flow {
            Flow::Push | Flow::Dev => {}
            Flow::Deliver | Flow::Pull => {
                host::batch(
                    m,
                    &target,
                    Request::Pull {
                        service: name.clone(),
                        version,
                    },
                )
                .await?
            }
            Flow::ApplyAndDeploy { .. } | Flow::Deploy | Flow::Accessory | Flow::SetupAccessory => {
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
                host::batch(m, &target, request).await?;
                build::hook("post-deploy", &m.base, name, &version).await?;
            }
        }
    }
    ensure!(matched, "no matching workloads on the selected Hosts");
    Ok(())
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
    let expanded = expand(command).unwrap_or_else(|err| err.exit());
    if expanded.manifest != manifest || expanded.destination.as_deref() != destination {
        // An expansion can supply a destination of its own.
        m = Manifest::load(&expanded.manifest, expanded.destination.as_deref())?;
    }
    Ok((expanded, m))
}

pub async fn run() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        #[cfg(target_os = "linux")]
        Command::Agent => return agent::serve().await,
        #[cfg(target_os = "linux")]
        Command::InternalRpc => return agent::proxy().await,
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
            println!(
                "Created {}. Review basedef/secrets, basedef/hooks and the ignore rules.",
                cli.manifest.display()
            );
            return Ok(());
        }
        Command::Auth(Auth::Id) => {
            println!("{}", control::controller_id()?);
            return Ok(());
        }
        _ => {}
    }
    let (cli, mut m) = resolve_alias(cli)?;
    ensure!(crate::manifest::label(&m.base), "invalid Base name");
    host::hydrate(&mut m)?;
    m.validate()?;
    // Only the operator uses output. Neither Apply nor setup's subsequent
    // validation and Apply should have access to this configuration.
    if let Some(command) = cli.cmd.deploy_command()
        && let Some(config) = m.output.take()
        && let Some(session) = config.start(&m, command, cli.destination.as_deref())
    {
        return session.run(dispatch(cli, m)).await;
    }
    dispatch(cli, m).await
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
            print!("{}", serde_yaml_ng::to_string(&m)?);
            return Ok(());
        }
        Command::Manifest {
            action: Some(ManifestAction::Check),
        } => {
            println!("{}: valid Manifest", m.base);
            return Ok(());
        }
        Command::Manifest {
            action: Some(ManifestAction::Apply),
        } => return apply_manifest(&m, &hosts, cli.destination.as_deref()).await,
        Command::Host(HostCmd::Setup { yes, agent }) => {
            ensure!(
                yes || hosts
                    .iter()
                    .all(|h| m.hosts[h].address.as_deref() == Some("local")),
                "host setup on {} requires --yes to install Docker, enable startup at boot and grant root-equivalent Docker access over SSH",
                hosts.join(", ")
            );
            return host::setup(
                &mut m,
                &hosts,
                &agent.env,
                agent.replace,
                agent.source.offline,
            )
            .await;
        }
        Command::Host(HostCmd::Bootstrap(opts)) => {
            return host::bootstrap(&mut m, &hosts, &opts.env, opts.replace, opts.source.offline)
                .await;
        }
        Command::Host(HostCmd::Upgrade(source)) => {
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
            host::apply(&m, &hosts, files).await?;
            if m.accessories.values().any(placed) {
                let opt = Deploy {
                    service: None,
                    version: None,
                    skip_push: true,
                    local_image: deploy.local_image,
                    no_cache: false,
                };
                deliver(&m, &hosts, &opt, Flow::SetupAccessory).await?;
            }
            if m.services.values().any(placed) {
                deliver(&m, &hosts, &deploy, Flow::Deploy).await?;
            }
            return Ok(());
        }
        Command::Deploy {
            options,
            skip_apply,
        } => {
            let flow = if skip_apply || host::ci_auth() {
                Flow::Deploy
            } else {
                Flow::ApplyAndDeploy {
                    destination: cli.destination.as_deref(),
                }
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
            return host::batch(
                &m,
                &target,
                Request::Rollback {
                    service: name,
                    version,
                },
            )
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
                Ingress::Logs { tunnel, options } => Request::Logs {
                    service: if tunnel { "@cloudflared" } else { "@ingress" }.into(),
                    options,
                },
            };
            return host::batch(&m, &targets, req).await;
        }
        Command::Switchboard(Switchboard::Routes) => Request::Routes,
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
            let Some(port) = svc.port else {
                ensure!(cli.host.is_empty(), "workload has no Wire port");
                println!("{callsign}");
                return Ok(());
            };
            for scope in svc
                .wires
                .iter()
                .filter(|s| wire.as_ref().is_none_or(|w| w == *s))
            {
                let suffix = wire::suffix(scope);
                if cli.host.is_empty() {
                    println!("{callsign}.{suffix}:{port}");
                } else {
                    for host in &hosts {
                        println!("{callsign}.{host}.{suffix}:{port}");
                    }
                }
            }
            return Ok(());
        }
        Command::Secrets(Secrets::PairHost) => {
            ensure!(hosts.len() == 1, "select one Host with --host");
            eprintln!("Deadbolt pairing code (stdin):");
            let mut code = String::new();
            std::io::stdin().read_line(&mut code)?;
            Request::Pair(code.trim().into())
        }
        Command::Secrets(Secrets::Init { vault }) => {
            ensure!(
                secrets::deadbolt_configured(&m),
                "secrets init requires a deadbolt:// reference or secrets.provider: deadbolt"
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
            println!("{}", control::token(&m.base, service.as_deref(), ttl)?);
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
