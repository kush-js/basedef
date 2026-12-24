//! Only Release operations are available to scoped CI credentials. Manifest changes are administrative.

#[cfg(target_os = "linux")]
pub(crate) mod lease;

#[cfg(target_os = "linux")]
use crate::{Context, build, control, deploy, ingress, save, wire};
use crate::{manifest::Manifest, secrets};
#[cfg(target_os = "linux")]
use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::{
    fs,
    io::Write,
    time::{SystemTime, UNIX_EPOCH},
};
#[cfg(target_os = "linux")]
use tokio::sync::mpsc::Sender;

#[derive(Serialize, Deserialize, Clone, clap::Args)]
#[group(id = "log_options")]
pub struct Logs {
    /// Stream new lines. Use --jsonl for structured output.
    #[arg(short, long)]
    pub follow: bool,
    /// Number of recent lines per container.
    #[arg(short = 'n', long, default_value_t = 100)]
    pub lines: usize,
    /// Include Docker timestamps.
    #[arg(short, long)]
    pub timestamps: bool,
    #[arg(long, help = "Unix epoch seconds")]
    pub since: Option<u64>,
    /// Keep lines containing this exact substring.
    #[arg(long)]
    pub grep: Option<String>,
}

pub type LeaseId = [u8; 16];
pub const LEASE_TTL: std::time::Duration = std::time::Duration::from_secs(120);

#[derive(Serialize, Deserialize, Copy, Clone, PartialEq, Eq, Debug)]
pub enum LeaseAction {
    Acquire,
    Renew,
    Release,
}

#[derive(Serialize, Deserialize, Clone)]
pub enum Request {
    Identity,
    Apply {
        manifest: Arc<Manifest>,
        dotenv: secrets::dotenv::Values,
    },
    Status(Option<String>),
    Routes,
    Deploy {
        service: String,
        version: String,
        local: bool,
    },
    Accessory {
        service: String,
        version: String,
        local: bool,
        replace: bool,
    },
    Pull {
        service: String,
        version: String,
    },
    Rollback {
        service: String,
        version: Option<String>,
    },
    Lifecycle {
        service: String,
        action: String,
    },
    Prune(String),
    Logs {
        service: String,
        options: Logs,
    },
    Exec {
        service: String,
        argv: Vec<String>,
    },
    History(String),
    Audit,
    Lock(Option<bool>),
    DeployLock {
        action: LeaseAction,
        owner: LeaseId,
        service: Option<String>,
    },
    Locked {
        owner: LeaseId,
        request: Box<Request>,
    },
    SecretsStatus,
    SecretsCheck,
    Pair(String),
    Ingress,
}
impl Request {
    fn lockable(&self) -> bool {
        matches!(
            self,
            Self::Apply { .. }
                | Self::Deploy { .. }
                | Self::Accessory { .. }
                | Self::Rollback { .. }
        )
    }

    pub fn scope(&self) -> (&'static str, Option<&str>) {
        match self {
            Self::Locked { request, .. } if request.lockable() => request.scope(),
            Self::DeployLock {
                service: Some(service),
                ..
            }
            | Self::Deploy {
                service,
                local: false,
                ..
            }
            | Self::Accessory {
                service,
                local: false,
                ..
            }
            | Self::Pull { service, .. } => ("deploy", Some(service)),
            Self::Logs { service, .. } | Self::History(service) => ("read", Some(service)),
            Self::Status(name) => ("read", name.as_deref()),
            Self::Exec { service, .. } => ("exec", Some(service)),
            Self::Identity
            | Self::Audit
            | Self::Routes
            | Self::Lock(None)
            | Self::SecretsStatus => ("read", None),
            _ => ("admin", None),
        }
    }
}

#[cfg(target_os = "linux")]
async fn send(out: &Sender<String>, msg: String) -> Result<()> {
    out.send(msg).await.context("client disconnected")
}
#[cfg(target_os = "linux")]
fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
#[cfg(target_os = "linux")]
pub(crate) fn audit(ctx: &Context, event: &str) -> Result<()> {
    let mut f = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(ctx.root.join("audit.log"))?;
    writeln!(f, "{} {} {}", timestamp(), ctx.host, event)?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn active(ctx: &Context, m: &Manifest, name: &str) -> Result<Vec<String>> {
    m.workload(name)?;
    let h = deploy::history(ctx, name)?;
    let r = h
        .releases
        .into_iter()
        .next()
        .with_context(|| format!("{name}: no Release"))?;
    Ok(r.containers)
}

#[cfg(target_os = "linux")]
async fn logs(
    ctx: &Context,
    m: &Manifest,
    name: &str,
    options: &Logs,
    out: &Sender<String>,
) -> Result<()> {
    let containers = match name {
        "@agent" | "@switchboard" | "@cloudflared" | "@alderson" => vec![ctx.component(&name[1..])],
        "@ingress" => {
            let ingress = m
                .ingress
                .as_ref()
                .context("no ingress configured on Host")?;
            vec![ctx.component(ingress.proxy.component())]
        }
        _ => active(ctx, m, name)?,
    };
    futures_util::future::try_join_all(
        containers
            .iter()
            .map(|id| ctx.docker.logs(id, options, out)),
    )
    .await?;
    Ok(())
}

#[cfg(target_os = "linux")]
async fn status(
    ctx: &Context,
    m: &Manifest,
    filter: Option<&str>,
    out: &Sender<String>,
) -> Result<()> {
    if let Some(name) = filter {
        m.workload(name)?;
    }
    send(out, format!("Host {} online; Base {}", ctx.host, ctx.base)).await?;
    for (name, svc) in m
        .workloads()
        .filter(|(name, s)| s.hosts.contains(&ctx.host) && filter.is_none_or(|v| v == *name))
    {
        let h = deploy::history(ctx, name)?;
        let Some(active) = h.releases.first() else {
            send(out, format!("{name} not deployed")).await?;
            continue;
        };
        let ready = deploy::probe(ctx, svc, active).await?.ready;
        let state = if h.stopped {
            "stopped"
        } else if ready == svc.replicas as usize {
            "healthy"
        } else {
            "degraded"
        };
        send(
            out,
            format!(
                "{name} {state} {ready}/{} Release {}",
                svc.replicas, active.version
            ),
        )
        .await?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn assigned(ctx: &Context, m: &Manifest, service: &str) -> Result<()> {
    ensure!(
        m.workload(service)?.hosts.contains(&ctx.host),
        "{service} is not assigned to this Host"
    );
    Ok(())
}

#[cfg(target_os = "linux")]
pub async fn run(ctx: &Context, req: Request, out: Sender<String>) -> Result<()> {
    let (owner, req) = match req {
        Request::Locked { owner, request } => {
            ensure!(request.lockable(), "invalid locked operation");
            (Some(owner), *request)
        }
        // Neither heartbeat nor cleanup needs Docker. An accepted mutation
        // retains its own admission guard even if the caller goes away.
        Request::DeployLock {
            action,
            owner,
            service,
        } if action != LeaseAction::Acquire => return ctx.lease.change(action, owner, service),
        req => (None, req),
    };
    let lock_path = ctx.root.join("deploy.lock");
    match &req {
        Request::Identity => {
            let id = control::agent_id(ctx)?;
            let peer = wire::identity(ctx).await?;
            return send(&out, format!("{} {id} {peer}", ctx.host)).await;
        }
        Request::Lock(None) => {
            let status = if lock_path.try_exists()? {
                "locked (manual)".into()
            } else {
                ctx.lease.status()
            };
            return send(&out, status).await;
        }
        Request::Audit => {
            let file = ctx.root.join("audit.log");
            if file.try_exists()? {
                for line in fs::read_to_string(file)?.lines() {
                    send(&out, line.into()).await?;
                }
            }
            return Ok(());
        }
        Request::Logs { service, options } => {
            return logs(ctx, &ctx.manifest()?, service, options, &out).await;
        }
        Request::Status(filter) => {
            return status(ctx, &ctx.manifest()?, filter.as_deref(), &out).await;
        }
        Request::History(name) => {
            ctx.manifest()?.workload(name)?;
            for (index, r) in deploy::history(ctx, name)?.releases.iter().enumerate() {
                send(
                    &out,
                    format!(
                        "{} {} {} {}",
                        if index == 0 { "current" } else { "retained" },
                        r.version,
                        r.image,
                        r.containers.join(" ")
                    ),
                )
                .await?;
            }
            return Ok(());
        }
        Request::Exec { service, argv } => {
            ensure!(!argv.is_empty(), "command required");
            let id = active(ctx, &ctx.manifest()?, service)?
                .into_iter()
                .next()
                .context("no active replica")?;
            let stdout = ctx
                .docker
                .exec(&id, &argv.iter().map(String::as_str).collect::<Vec<_>>())
                .await?;
            audit(ctx, &format!("exec {service}"))?;
            for line in String::from_utf8_lossy(&stdout).lines() {
                send(&out, line.into()).await?;
            }
            return Ok(());
        }
        Request::Routes => {
            let m = ctx.manifest()?;
            send(
                &out,
                format!("switchboard.wire:53 -> {} (DNS)", ctx.wire.ip),
            )
            .await?;
            for entry in wire::entries(&m)? {
                let mut targets = Vec::new();
                for &host in &entry.hosts {
                    let target = match entry.workload {
                        Some(name) if host == ctx.host => {
                            let replicas = ctx.targets(name).await;
                            if replicas.is_empty() {
                                "unavailable".to_owned()
                            } else {
                                replicas.join(", ")
                            }
                        }
                        Some(_) => format!("Wire peer {host}"),
                        None => format!(
                            "iroh peer {}/{}",
                            m.wires[entry.scope].peers[host].base, host
                        ),
                    };
                    send(
                        &out,
                        format!("{}:{} -> {target}", entry.address(Some(host)), entry.port),
                    )
                    .await?;
                    if target != "unavailable" {
                        targets.push(target);
                    }
                }
                let target = if targets.is_empty() {
                    "unavailable".into()
                } else {
                    targets.join(", ")
                };
                send(&out, format!("{} -> {target}", entry.key())).await?;
            }
            return Ok(());
        }
        _ => {}
    }
    let mutation = if matches!(req, Request::SecretsStatus | Request::SecretsCheck) {
        None
    } else {
        Some(ctx.lease.admit(owner)?)
    };
    let _guard = ctx.gate.lock().await;
    if mutation.is_some() {
        // The lease may have expired or been released while the supervisor ran.
        ctx.lease.check(owner)?;
    }
    if let Request::Lock(Some(acquire)) = req {
        if acquire {
            ensure!(!lock_path.try_exists()?, "already locked");
            save(&lock_path, b"locked\n")?;
        } else {
            fs::remove_file(lock_path)?;
        }
        return audit(
            ctx,
            if acquire {
                "lock acquired"
            } else {
                "lock released"
            },
        );
    }
    if mutation.is_some() && lock_path.try_exists()? {
        bail!("Deploy lock is held")
    }
    if let Request::DeployLock {
        action,
        owner,
        service,
    } = req
    {
        if let Some(name) = &service {
            assigned(ctx, &ctx.manifest()?, name)?;
        }
        return ctx.lease.change(action, owner, service);
    }
    if let Request::Apply { manifest, dotenv } = req {
        let mut manifest = Arc::unwrap_or_clone(manifest);
        manifest.secrets.values = dotenv;
        ctx.apply(&manifest).await?;
        audit(ctx, "Manifest applied")?;
        return send(&out, "Manifest applied".into()).await;
    }
    let m = ctx.manifest()?;
    if matches!(
        req,
        Request::Deploy { .. } | Request::Accessory { .. } | Request::Rollback { .. }
    ) {
        // A persisted Manifest may predate the current Wire namespace.
        wire::entries(&m)?;
    }
    let event = match &req {
        Request::Deploy { service, .. }
        | Request::Accessory { service, .. }
        | Request::Rollback { service, .. }
        | Request::Pull { service, .. }
        | Request::Lifecycle { service, .. }
        | Request::Prune(service) => {
            assigned(ctx, &m, service)?;
            format!(
                "{} {service}",
                match req {
                    Request::Deploy { .. } => {
                        ensure!(
                            m.services.contains_key(service),
                            "{service} is not a Service"
                        );
                        "deploy"
                    }
                    Request::Accessory { replace, .. } => {
                        ensure!(
                            m.accessories.contains_key(service),
                            "{service} is not an accessory"
                        );
                        if !replace && !deploy::history(ctx, service)?.releases.is_empty() {
                            return send(&out, format!("{service}: keeping existing accessory"))
                                .await;
                        }
                        "deploy"
                    }
                    Request::Rollback { .. } => "rollback",
                    Request::Pull { .. } => "pull",
                    Request::Lifecycle { .. } => "lifecycle",
                    _ => "prune",
                }
            )
        }
        Request::Ingress => "ingress sync".into(),
        Request::Pair(_) => "pair Host".into(),
        Request::SecretsStatus => return send(&out, secrets::status(ctx, &m).await?).await,
        Request::SecretsCheck => {
            secrets::check(ctx, &m).await?;
            return send(&out, "secret references resolved".into()).await;
        }
        _ => unreachable!(),
    };
    audit(ctx, &format!("start {event}"))?;
    let result = match req {
        Request::Deploy {
            service,
            version,
            local,
        }
        | Request::Accessory {
            service,
            version,
            local,
            ..
        } => {
            deploy::roll(
                ctx,
                &m,
                &service,
                deploy::Rollout::Deploy {
                    version: &version,
                    local,
                },
                Some(&out),
            )
            .await
        }
        Request::Rollback { service, version } => {
            deploy::roll(
                ctx,
                &m,
                &service,
                deploy::Rollout::Rollback(version.as_deref()),
                Some(&out),
            )
            .await
        }
        Request::Pull { service, version } => {
            build::pull(ctx, &m, m.workload(&service)?, &version, false)
                .await
                .map(|_| ())
        }
        Request::Lifecycle { service, action } => {
            deploy::lifecycle(ctx, &m, &service, &action).await
        }
        Request::Prune(service) => deploy::prune(ctx, &service, m.boot.retain).await,
        Request::Pair(code) => secrets::pair(ctx, &m, &code).await,
        Request::Ingress => ingress::reconcile(ctx, &m).await,
        _ => unreachable!(),
    };
    audit(
        ctx,
        &format!("{} {event}", if result.is_ok() { "ok" } else { "failed" }),
    )?;
    result
}
