//! Per-agent reservations are deliberately not persisted. A restarted Host must
//! reject subsequent mutations from the old CLI, not reconstruct its ownership.

use super::{LEASE_TTL, LeaseAction, LeaseId};
use anyhow::{Context as _, Result, anyhow, ensure};
use std::{
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

const BUSY: &str = "Another Deploy or Host change is in progress; run `basedef lock status`";
const LOST: &str = "Deploy lock expired or belongs to another operation; run `basedef lock status`";

struct Lease {
    owner: LeaseId,
    service: Option<String>,
    expires: Instant,
}

impl Lease {
    fn remaining(&self) -> Option<Duration> {
        self.expires
            .checked_duration_since(Instant::now())
            .filter(|ttl| !ttl.is_zero())
    }
}

#[derive(Default)]
pub(crate) struct State {
    // Never held across I/O. Renewals must not queue behind Docker or the supervisor.
    current: Mutex<Option<Lease>>,
    // Only mutating RPCs contend for admission, not the supervisor. A second
    // start must fail, not wait for an in-flight rollout to finish and expire.
    mutation: tokio::sync::Mutex<()>,
}

impl State {
    fn live(&self) -> MutexGuard<'_, Option<Lease>> {
        let mut slot = self.current.lock().unwrap();
        slot.take_if(|lease| lease.remaining().is_none());
        slot
    }

    pub(super) fn status(&self) -> String {
        let remaining = self
            .current
            .lock()
            .unwrap()
            .as_ref()
            .and_then(Lease::remaining);
        if let Some(ttl) = remaining {
            let seconds = ttl.as_secs() + u64::from(ttl.subsec_nanos() != 0);
            format!("locked (automatic Deploy, expires in {seconds}s)")
        } else if self.mutation.try_lock().is_err() {
            "locked (operation in progress)".into()
        } else {
            "unlocked".into()
        }
    }

    pub(crate) fn admit(&self, owner: Option<LeaseId>) -> Result<tokio::sync::MutexGuard<'_, ()>> {
        self.check(owner)?;
        self.mutation.try_lock().map_err(|_| anyhow!(BUSY))
    }

    pub(super) fn check(&self, owner: Option<LeaseId>) -> Result<()> {
        let slot = self.live();
        if let Some(owner) = owner {
            ensure!(slot.as_ref().is_some_and(|l| l.owner == owner), LOST);
        } else {
            ensure!(slot.is_none(), BUSY);
        }
        Ok(())
    }

    pub(super) fn change(
        &self,
        action: LeaseAction,
        owner: LeaseId,
        service: Option<String>,
    ) -> Result<()> {
        let mut slot = self.live();
        match action {
            LeaseAction::Acquire => {
                ensure!(slot.is_none(), BUSY);
                *slot = Some(Lease {
                    owner,
                    service,
                    expires: Instant::now() + LEASE_TTL,
                });
            }
            LeaseAction::Renew | LeaseAction::Release => {
                let lease = slot
                    .as_mut()
                    .filter(|l| l.owner == owner && l.service == service)
                    .context(LOST)?;
                if action == LeaseAction::Renew {
                    lease.expires = Instant::now() + LEASE_TTL;
                } else {
                    *slot = None;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Context,
        agent::test_context,
        rpc::{Request, run},
        save,
    };
    use futures_util::{FutureExt, poll};
    use serde_json::json;
    use tokio::sync::mpsc;

    fn lock(action: LeaseAction, owner: LeaseId, service: Option<&str>) -> Request {
        Request::DeployLock {
            action,
            owner,
            service: service.map(str::to_owned),
        }
    }

    async fn call(ctx: &Context, req: Request) -> Result<()> {
        let (tx, _rx) = mpsc::channel(1);
        Box::pin(run(ctx, req, tx)).await
    }

    #[tokio::test]
    async fn racing_starts_fail_fast_and_queued_work_rechecks_ownership() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let ctx = test_context(tmp.path())?;
        let owner = [1; 16];
        let other = [2; 16];
        let acquire = |owner| lock(LeaseAction::Acquire, owner, None);
        let gate = ctx.gate.lock().await;
        let first = call(&ctx, acquire(owner));
        tokio::pin!(first);
        assert!(poll!(&mut first).is_pending());
        let conflict = call(&ctx, acquire(other))
            .now_or_never()
            .unwrap()
            .unwrap_err();
        assert!(conflict.to_string().contains("lock status"));
        drop(gate);
        first.await?;

        let gate = ctx.gate.lock().await;
        let queued = call(
            &ctx,
            Request::Locked {
                owner,
                request: Box::new(Request::Rollback {
                    service: "api".into(),
                    version: None,
                }),
            },
        );
        tokio::pin!(queued);
        assert!(poll!(&mut queued).is_pending());
        let expires = Instant::now() + Duration::from_secs(30);
        ctx.lease.current.lock().unwrap().as_mut().unwrap().expires = expires;
        let renew = || call(&ctx, lock(LeaseAction::Renew, owner, None));
        renew().now_or_never().expect("heartbeat queued on gate")?;
        assert!(ctx.lease.current.lock().unwrap().as_ref().unwrap().expires > expires);
        ctx.lease.current.lock().unwrap().as_mut().unwrap().expires = Instant::now();
        assert!(renew().now_or_never().unwrap().is_err());
        drop(gate);
        assert!(queued.await.unwrap_err().to_string().contains("expired"));

        call(&ctx, acquire(other)).await?;
        let stale = lock(LeaseAction::Release, owner, None);
        assert!(call(&ctx, stale).await.is_err());
        call(&ctx, lock(LeaseAction::Release, other, None)).await?;
        Ok(())
    }

    #[tokio::test]
    async fn scoped_lease_fences_accepted_work_even_after_expiry() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let ctx = test_context(tmp.path())?;
        let manifest = json!({
            "base": ctx.base, "hosts": {"edge": {}, "other": {}},
            "services": {
                "api": {"hosts": ["edge"], "artifact": "api"},
                "remote": {"hosts": ["other"], "artifact": "remote"}
            },
            "accessories": {"db": {"hosts": ["edge"], "artifact": "db"}}
        });
        save(
            &ctx.root.join("manifest.json"),
            &serde_json::to_vec(&manifest)?,
        )?;
        let history = json!({"stopped":false, "releases":[{
            "version":"v1", "image":"db:v1", "containers":["existing"], "volume":null
        }]});
        save(
            &ctx.root.join("releases/db.json"),
            &serde_json::to_vec(&history)?,
        )?;
        let owner = [1; 16];
        let api = Some("api");
        for service in ["missing", "remote"] {
            let acquire = lock(LeaseAction::Acquire, owner, Some(service));
            assert!(call(&ctx, acquire).await.is_err());
        }
        call(&ctx, lock(LeaseAction::Acquire, owner, api)).await?;
        for action in [LeaseAction::Renew, LeaseAction::Release] {
            for (id, scope) in [(owner, None), (owner, Some("db")), ([2; 16], api)] {
                assert!(call(&ctx, lock(action, id, scope)).await.is_err());
            }
        }

        // The first service scopes the lease, not subsequent, separately
        // authorized RPCs. Stall the real accessory reply on a full channel.
        let keep = Request::Locked {
            owner,
            request: Box::new(Request::Accessory {
                service: "db".into(),
                version: "v1".into(),
                local: false,
                replace: false,
            }),
        };
        let (tx, mut rx) = mpsc::channel(1);
        tx.try_send(String::new())?;
        let mut work = Box::pin(run(&ctx, keep.clone(), tx));
        assert!(poll!(&mut work).is_pending());
        ctx.lease.current.lock().unwrap().as_mut().unwrap().expires = Instant::now();
        let competing = lock(LeaseAction::Acquire, [2; 16], None);
        assert!(
            call(&ctx, competing.clone())
                .now_or_never()
                .unwrap()
                .is_err()
        );
        assert_eq!(rx.recv().await.as_deref(), Some(""));
        work.await?;
        assert_eq!(
            rx.recv().await.as_deref(),
            Some("db: keeping existing accessory")
        );
        assert!(call(&ctx, keep).await.is_err());
        call(&ctx, competing).await?;
        Ok(())
    }
}
