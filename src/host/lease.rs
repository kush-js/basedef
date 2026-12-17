//! Reserve every affected Host before Apply, builds, hooks or traffic changes.
//! The agent checks both the normal RPC authorization and the per-run owner.

use super::call;
use crate::{
    manifest::Manifest,
    rpc::{LEASE_TTL, LeaseAction, LeaseId, Request},
};
use anyhow::{Context as _, Result, ensure};
use futures_util::future::join_all;
use tokio::time::{Instant, sleep_until, timeout};

// A release-only controller authenticates the reservation with one of the
// Services it is deploying on this Host. Apply and rollback require admin.
pub(crate) type Target<'a> = (&'a str, Option<&'a str>);

pub(crate) fn locked(owner: LeaseId, request: Request) -> Request {
    Request::Locked {
        owner,
        request: Box::new(request),
    }
}

pub(super) fn operation(req: &Request) -> &Request {
    match req {
        Request::Locked { request, .. } => request,
        _ => req,
    }
}

async fn change(
    m: &Manifest,
    (host, service): Target<'_>,
    owner: LeaseId,
    action: LeaseAction,
) -> Result<()> {
    let req = Request::DeployLock {
        owner,
        action,
        service: service.map(str::to_owned),
    };
    timeout(LEASE_TTL / 2, call(m, host, &req))
        .await
        .context("Deploy lock request timed out")?
        .with_context(|| format!("{host}: {action:?} Deploy lock"))
}

async fn renew(m: &Manifest, held: &[Target<'_>], owner: LeaseId, start: Instant) -> Result<()> {
    let mut next = start + LEASE_TTL / 4;
    loop {
        sleep_until(next).await;
        next = Instant::now() + LEASE_TTL / 4;
        futures_util::future::try_join_all(
            held.iter()
                .map(|&t| change(m, t, owner, LeaseAction::Renew)),
        )
        .await?;
    }
}

pub(crate) async fn run(
    m: &Manifest,
    targets: Vec<Target<'_>>,
    work: impl AsyncFnOnce(LeaseId) -> Result<()>,
) -> Result<()> {
    ensure!(!targets.is_empty(), "no matching Hosts");
    let owner = rand::random();
    let start = Instant::now();
    // Drain every response, even on a partial failure, so we can release all
    // confirmed acquisitions. Lost replies are bounded by the Host lease.
    let replies = join_all(
        targets
            .iter()
            .map(|&t| change(m, t, owner, LeaseAction::Acquire)),
    )
    .await;
    let mut held = Vec::with_capacity(targets.len());
    let mut acquired = Ok(());
    for (target, reply) in targets.into_iter().zip(replies) {
        if reply.is_ok() {
            held.push(target);
        } else if acquired.is_ok() {
            acquired = reply;
        }
    }
    let result = match acquired {
        Err(err) => Err(err.context("Could not reserve all Hosts; check lock status and upgrade older agents with `basedef host upgrade`")),
        Ok(()) => tokio::select! {
            result = work(owner) => result,
            lost = renew(m, &held, owner, start) => lost.context("Lost Deploy lock; check each Host before retrying"),
        },
    };
    let releases = join_all(
        held.iter()
            .map(|&t| change(m, t, owner, LeaseAction::Release)),
    )
    .await;
    for release in releases {
        if let Err(err) = release {
            eprintln!("warning: {err:#}; check lock status before retrying");
        }
    }
    result
}
