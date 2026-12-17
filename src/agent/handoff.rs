//! Only the active worker runs reconciliation and control. Switchboard keeps
//! serving DNS and existing private connections independently of this handoff.

use super::{Context, Supervisor, logs};
use crate::{control, deploy, save, wire};
use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{fs, os::unix::fs::OpenOptionsExt, path::Path, time::Duration};
use tokio::{
    net::UnixListener,
    signal::unix::{SignalKind, signal},
    sync::{mpsc, oneshot},
    task::JoinSet,
    time::Instant,
};

// Private to this container. A restart of a staged or retired worker must not
// contend for the running worker's endpoints, even if Docker restarts both.
const STANDBY: &str = "/.basedef-standby";

#[derive(Debug, Deserialize, Serialize)]
pub(crate) enum Action {
    Standby,
    Quiesce,
    Activate,
    Active,
}

pub(super) type Command = (Action, oneshot::Sender<Result<()>>);

pub(super) async fn request(tx: mpsc::Sender<Command>, action: Action) -> Result<()> {
    let (reply, result) = oneshot::channel();
    tx.send((action, reply))
        .await
        .map_err(|_| anyhow::anyhow!("agent shutting down"))?;
    result.await?
}

async fn preflight(ctx: &Context) -> Result<()> {
    wire::identity(ctx).await?;
    if ctx.root.join("manifest.json").try_exists()? {
        let m = ctx.manifest()?;
        m.validate()?;
        ensure!(
            m.base == ctx.base && m.hosts.contains_key(&ctx.host),
            "wrong enrolled Manifest"
        );
        // Read current containers and probe them without publishing a single
        // route, refreshing a certificate or restarting an unhealthy Service.
        deploy::scan(ctx, &m).await?;
    }
    Ok(())
}

struct Active {
    _owner: fs::File,
    endpoint: iroh::Endpoint,
}

impl Active {
    async fn start(
        ctx: &Context,
        tasks: &mut JoinSet<Result<()>>,
        promoting: bool,
    ) -> Result<Self> {
        let (owner, _) = crate::state::open_regular(
            &ctx.root.join("active-worker.lock"),
            fs::File::options().create(true).append(true).mode(0o600),
        )?;
        owner.try_lock().context("another agent is active")?;
        let mut supervisor = Supervisor {
            monitor: Default::default(),
            refresh_at: Instant::now(),
            interval: Duration::from_secs(1),
        };
        if promoting {
            // Refresh again under exclusive ownership: a rollout may have
            // finished between staging and the old worker's acknowledgement.
            wire::identity(ctx).await?;
            if ctx.root.join("manifest.json").try_exists()? {
                // Reconcile existing proxy pools, in particular when a legacy
                // upgrade has just moved listeners to the new Switchboard.
                ctx.configure(&ctx.manifest()?).await?;
            }
            supervisor.refresh_at += Duration::from_secs(3600);
        } else {
            // A broken installed Manifest must still be repairable over RPC.
            supervisor.tick(ctx).await;
        }
        let endpoint = control::bind(ctx).await?;
        if promoting {
            fs::remove_file(STANDBY)?;
            fs::File::open("/")?.sync_all()?;
        }
        eprintln!("INFO agent ready for {} on {}", ctx.base, ctx.host);
        let active = ctx.clone();
        let remote = endpoint.clone();
        tasks.spawn(async move { control::serve(active, &remote).await });
        let active = ctx.clone();
        tasks.spawn(async move {
            supervisor.run(active).await;
            Ok(())
        });
        Ok(Self {
            _owner: owner,
            endpoint,
        })
    }

    async fn stop(self, ctx: &Context, tasks: &mut JoinSet<Result<()>>) {
        tasks.shutdown().await;
        tokio::join!(self.endpoint.close(), logs::shutdown(ctx));
        // Drop the file lock only after the old writer and endpoint are gone.
    }
}

pub(super) async fn serve(ctx: &Context, socket: UnixListener) -> Result<()> {
    let (tx, mut commands) = mpsc::channel(1);
    let mut tasks = JoinSet::new();
    let mut terminate = signal(SignalKind::terminate())?;
    let (mut active, mut paused) = if Path::new(STANDBY).try_exists()? {
        (None, Some(ctx.lease.admit(None)?))
    } else {
        (Some(Active::start(ctx, &mut tasks, false).await?), None)
    };
    loop {
        let (action, reply) = tokio::select! {
            _ = terminate.recv() => {
                if let Some(worker) = active {
                    worker.stop(ctx, &mut tasks).await;
                }
                return Ok(());
            }
            result = tasks.join_next(), if !tasks.is_empty() => {
                let task = result.context("missing agent task")?;
                task??;
                bail!("agent task ended unexpectedly");
            }
            // Accept local commands only after acquiring the active writer
            // lock or fencing mutations for the entire standby period.
            client = socket.accept() => {
                let (stream, _) = client?;
                let ctx = ctx.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    if let Err(e) = super::local(ctx, stream, tx).await {
                        eprintln!("local request: {e:#}");
                    }
                });
                continue;
            }
            command = commands.recv() => command.context("agent control socket closed")?,
        };
        let transition = async {
            match action {
                Action::Standby => {
                    ensure!(active.is_none(), "agent is not on standby");
                    preflight(ctx).await?;
                }
                Action::Active => ensure!(active.is_some(), "agent is not active"),
                Action::Quiesce if active.is_some() => {
                    // Refuse a concurrent Deploy, then wait for an in-flight
                    // supervisor tick before suspending the writer.
                    let guard = ctx.lease.admit(None)?;
                    let _gate = ctx.gate.lock().await;
                    save(Path::new(STANDBY), b"standby\n")?;
                    paused = Some(guard);
                    active.take().unwrap().stop(ctx, &mut tasks).await;
                }
                Action::Activate if active.is_none() => {
                    active = Some(Active::start(ctx, &mut tasks, true).await?);
                    paused.take();
                }
                _ => {}
            }
            Ok(())
        };
        let _ = reply.send(transition.await);
    }
}
