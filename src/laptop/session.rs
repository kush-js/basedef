//! Both session modes use the same routing loop. Publish only a live gateway's
//! authorized names and tear down its TCP streams when that session ends.

use super::{Address, Profile, Route, View, admin, names, session_dir, session_id};
use crate::wire::join::Session;
use anyhow::{Context as _, Result, bail, ensure};
use std::{path::Path, sync::Arc, time::Duration};
use tokio::{
    net::TcpListener,
    sync::{Semaphore, oneshot},
    task::JoinSet,
    time::{sleep, timeout},
};

pub(super) async fn interrupt() -> Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate())?;
        let mut hup = signal(SignalKind::hangup())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result?,
            _ = term.recv() => (),
            _ = hup.recv() => (),
        }
    }
    #[cfg(windows)]
    tokio::signal::ctrl_c().await?;
    Ok(())
}

async fn stop(dir: &Path, parent: Option<oneshot::Receiver<()>>, persistent: bool) -> Result<()> {
    let detached = async {
        if let Some(parent) = parent {
            let _ = parent.await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    let leave = async {
        while !dir.join("stop").try_exists()? {
            sleep(Duration::from_millis(300)).await;
        }
        Ok(())
    };
    tokio::select! {
        // A Windows scheduled worker has detached its console. The leave
        // marker still stops it gracefully before Task Scheduler unregisters.
        result = interrupt(), if !cfg!(windows) || !persistent => result,
        _ = detached => Ok(()),
        result = leave => result,
    }
}

async fn listen(
    listener: TcpListener,
    route: Route,
    session: Arc<Session>,
    slots: Arc<Semaphore>,
) -> Result<()> {
    let mut streams = JoinSet::new();
    loop {
        tokio::select! {
            _ = streams.join_next(), if !streams.is_empty() => (),
            incoming = listener.accept() => {
                let (socket, from) = incoming?;
                if !from.ip().is_loopback() {continue;}
                let Ok(slot) = slots.clone().try_acquire_owned() else {continue};
                let session = session.clone();
                let route = route.clone();
                streams.spawn(async move {
                    let _slot = slot;
                    let _ = socket.set_nodelay(true);
                    // Each accepted socket gets one stream; never replay a
                    // database request after a partially delivered write.
                    let _ = session.forward(&route, socket).await;
                });
            }
        }
    }
}

async fn connect(profile: &Profile) -> Result<(&str, Session)> {
    let mut failure = None;
    for gateway in &profile.gateways {
        match gateway.credential.connect(profile.iroh.as_deref()).await {
            Ok(session) => {
                ensure!(
                    !session.routes.is_empty(),
                    "no authorized TCP routes on this Wire"
                );
                return Ok((&gateway.host, session));
            }
            Err(e) => failure = Some(e.context(format!("Switchboard {}", gateway.host))),
        }
    }
    Err(failure.context("no Wire gateway")?)
}

async fn serve(
    id: &str,
    host: &str,
    session: Session,
    view: &mut View,
    show: fn(&View) -> Result<()>,
) -> Result<()> {
    let session = Arc::new(session);
    let listeners = names::install(id, &view.wire, &session.routes)?;
    let slots = Arc::new(Semaphore::new(1024));
    let mut workers = JoinSet::new();
    for ((ip, listener), route) in listeners.into_iter().zip(&session.routes) {
        let socket = TcpListener::from_std(listener)?;
        workers.spawn(listen(
            socket,
            route.clone(),
            session.clone(),
            slots.clone(),
        ));
        view.routes.push(Address {
            name: route.name.clone(),
            port: route.port,
            ip,
        });
    }
    view.host = Some(host.to_string());
    view.state = "connected".into();
    view.reason = None;
    admin::save_view(&session_dir(id), view)?;
    show(view)?;
    tokio::select! {
        _ = session.closed() => Ok(()),
        result = workers.join_next() => {
            let listener = result.context("no TCP listeners")?;
            listener??;
            bail!("Wire listener terminated unexpectedly")
        }
    }
}

pub(super) async fn run(
    profile: &Profile,
    persistent: bool,
    show: fn(&View) -> Result<()>,
    parent: Option<oneshot::Receiver<()>>,
) -> Result<()> {
    let id = session_id(&profile.base, &profile.wire);
    let dir = session_dir(&id);
    let mut view = View::new(&profile.base, &profile.wire, persistent, "connecting");
    // Publish startup before touching the resolver. If it's locked, the
    // installer can detect a stopped worker and unregister it immediately.
    admin::save_view(&dir, &view)?;
    names::remove(&id)?;
    let online = async {
        let mut backoff = 1;
        loop {
            let connected = timeout(Duration::from_secs(60), connect(profile))
                .await
                .context("timed out reaching Wire gateways")
                .and_then(|r| r);
            let result = match connected {
                Ok((host, session)) => {
                    backoff = 1;
                    let outcome = serve(&id, host, session, &mut view, show).await;
                    names::remove(&id)?;
                    outcome
                }
                Err(e) => Err(e),
            };
            if !persistent && let Err(error) = result {
                return Err(error);
            }
            view.state = "offline".into();
            view.host = None;
            view.routes.clear();
            view.reason = result.err().map(|e| format!("{e:#}"));
            admin::save_view(&dir, &view)?;
            show(&view)?;
            sleep(Duration::from_secs(backoff)).await;
            backoff = (backoff * 2).min(30);
        }
    };
    let result = tokio::select! {
        biased;
        stopped = stop(&dir, parent, persistent) => stopped,
        failed = online => failed,
    };
    names::remove(&id).context("could not withdraw Wire names; retry wire leave")?;
    result
}
