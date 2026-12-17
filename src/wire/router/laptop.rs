//! A join session owns all its streams. Unlike ordinary workload streams,
//! none may outlive the applied directory or the user's authority to dial it.
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, ensure};
use futures_util::{StreamExt as _, stream::FuturesUnordered};
use iroh::{EndpointId, endpoint::Connection};
use tokio::{
    io::{self, AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

use super::{Call, Directory, SETUP, connect};
use crate::{
    control,
    wire::join::{self, Delegation, Route, Transfer},
};

struct Member {
    id: String,
    wire: String,
}

impl Member {
    fn grant<'a>(
        &self,
        directory: &'a Directory,
        call: &Call,
        now: u64,
    ) -> Option<&'a control::Grant> {
        if call.scope.as_ref() != self.wire.as_str() {
            return None;
        }
        directory.ctx.policy.grant(
            &self.id,
            "wire",
            call.workload.as_deref(),
            Some(&self.wire),
            now,
        )
    }
}

// Dropping the accept loop on Apply closes the old registry on the laptop
// immediately, even when the same Endpoint remains bound for the new plan.
struct Lease(Connection);

impl Drop for Lease {
    fn drop(&mut self) {
        self.0.close(1u32.into(), b"Wire session ended");
    }
}

pub(super) async fn serve(
    conn: Connection,
    gateway: EndpointId,
    directory: &Directory,
) -> Result<()> {
    let lease = Lease(conn);
    let connection = &lease.0;
    let (mut reply, member) = timeout(SETUP, async {
        let (send, mut recv) = connection.accept_bi().await?;
        let delegation: Delegation = serde_json::from_slice(&recv.read_to_end(2048).await?)?;
        delegation.verify(&directory.ctx.base, gateway, connection.remote_id())?;
        let member = Member {
            id: delegation.issuer.to_string(),
            wire: delegation.wire,
        };
        Ok::<_, anyhow::Error>((send, member))
    })
    .await??;

    let now = control::now()?;
    let mut routes = Vec::new();
    let mut expiry = None;
    for (route, call) in &directory.calls {
        if let Some(grant) = member.grant(directory, call, now) {
            routes.push(route);
            if let Some(at) = grant.expires {
                expiry = Some(expiry.map_or(at, |earliest: u64| earliest.min(at)));
            }
        }
    }
    ensure!(!routes.is_empty(), "no authorized Wire routes");
    // At the first loss of a route, disconnect and require a fresh registry.
    // The policy selects the longest-lived covering grant for each route.
    let run = async {
        let bytes = serde_json::to_vec(&routes)?;
        timeout(SETUP, reply.write_chunk(bytes.into())).await??;
        reply.finish()?;
        forward(connection, directory, &member, &routes).await
    };
    if let Some(at) = expiry {
        let remaining = Duration::from_secs(at)
            .checked_sub(SystemTime::now().duration_since(UNIX_EPOCH)?)
            .context("Wire grant expired")?;
        timeout(remaining, run).await?
    } else {
        run.await
    }
}

async fn forward(
    connection: &Connection,
    directory: &Directory,
    member: &Member,
    routes: &[&Route],
) -> Result<()> {
    let mut streams = FuturesUnordered::new();
    loop {
        tokio::select! {
            _ = streams.next(), if !streams.is_empty() => (),
            stream = connection.accept_bi() => {
                let (send, recv) = stream?;
                let mut stream = Transfer::new(io::join(recv, send));
                let Ok(permit) = directory.slots.try_acquire() else { continue; };
                streams.push(async move {
                    let _permit = permit;
                    let index = timeout(SETUP, stream.inner.read_u16()).await??;
                    let route = *routes.get(index as usize).context("unknown Wire route")?;
                    // Bind both the name (including placement) and port to this
                    // exact installed directory. No address comes from a peer.
                    let call = &directory.calls[route];
                    member.grant(directory, call, control::now()?).context("Wire access denied")?;
                    let backend = timeout(join::SETUP, connect(directory, &call.key, &call.target)).await??;
                    stream.inner.write_u8(0).await?;
                    backend.relay(&mut stream.inner).await?;
                    stream.finish();
                    Ok::<_, anyhow::Error>(())
                });
            }
        }
    }
}
