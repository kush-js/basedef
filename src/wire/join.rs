//! The first stream delegates a controller's Wire access to the authenticated
//! QUIC endpoint. Subsequent streams carry only a session-local route index,
//! never an address, a dial port, or a request to resolve a name.
use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use iroh::{
    Endpoint, EndpointId, PublicKey, SecretKey, Signature,
    address_lookup::{DnsAddressLookup, PkarrResolver},
    endpoint::{
        Connection, PortmapperConfig, QuicTransportConfig, RecvStream, SendStream, presets,
    },
};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{self, AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

use crate::{control, manifest::label};

pub(super) const ALPN: &[u8] = b"basedef/wire-join/1";
pub(super) const SETUP: Duration = Duration::from_secs(30);
// The bridge admits at most 2045 names, each at most three DNS labels + .wire.
const MAX_REGISTRY: usize = 512 * 1024;

pub(super) fn transport() -> Result<QuicTransportConfig> {
    // Detect a killed Switchboard or sleeping laptop without timing out quiet
    // but healthy TCP pools. Both endpoints send keepalives.
    Ok(QuicTransportConfig::builder()
        .keep_alive_interval(Duration::from_secs(3))
        .max_idle_timeout(Some(Duration::from_secs(10).try_into()?))
        .max_concurrent_uni_streams(0u32.into())
        .datagram_receive_buffer_size(None)
        .build())
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Route {
    pub name: String,
    pub port: u16,
}

// The subject is implicit: the Switchboard supplies the authenticated remote
// EndpointId after the full TLS handshake. A copied certificate is useless on
// another connection without possession of that session's private key.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Delegation {
    pub(super) issuer: PublicKey,
    base: String,
    pub(super) wire: String,
    gateway: EndpointId,
    signature: Signature,
}

fn message(
    issuer: PublicKey,
    base: &str,
    wire: &str,
    gateway: EndpointId,
    subject: EndpointId,
) -> Result<Vec<u8>> {
    ensure!(
        label(base) && base.len() <= 50 && label(wire) && issuer != subject && gateway != subject,
        "invalid Wire delegation"
    );
    Ok(serde_json::to_vec(&(
        ALPN, issuer, base, wire, gateway, subject,
    ))?)
}

impl Delegation {
    pub(super) fn verify(
        &self,
        base: &str,
        gateway: EndpointId,
        subject: EndpointId,
    ) -> Result<()> {
        ensure!(
            self.base == base && self.gateway == gateway,
            "wrong Wire gateway or Base"
        );
        self.issuer.verify(
            &message(self.issuer, base, &self.wire, gateway, subject)?,
            &self.signature,
        )?;
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Credential {
    key: SecretKey,
    delegation: Delegation,
}

impl Credential {
    pub(crate) fn issue(base: &str, wire: &str, gateway: &str) -> Result<Self> {
        let gateway = gateway.parse().context("invalid Host Wire identity")?;
        Self::sign(&control::wire_controller()?, base, wire, gateway)
    }

    fn sign(controller: &SecretKey, base: &str, wire: &str, gateway: EndpointId) -> Result<Self> {
        let key = SecretKey::generate();
        let issuer = controller.public();
        let signature = controller.sign(&message(issuer, base, wire, gateway, key.public())?);
        Ok(Self {
            key,
            delegation: Delegation {
                issuer,
                base: base.into(),
                wire: wire.into(),
                gateway,
                signature,
            },
        })
    }

    pub(crate) fn validate(&self, base: &str, wire: &str) -> Result<()> {
        ensure!(self.delegation.wire == wire, "wrong Wire delegation");
        self.delegation
            .verify(base, self.delegation.gateway, self.key.public())
    }

    pub(crate) async fn connect(&self) -> Result<Session> {
        // Outgoing only: resolve the enrolled gateway without publishing the
        // laptop, accepting connections, or requesting a router port mapping.
        let client = Endpoint::builder(presets::N0)
            .secret_key(self.key.clone())
            .portmapper_config(PortmapperConfig::Disabled)
            .clear_address_lookup()
            .address_lookup(PkarrResolver::n0_dns())
            .address_lookup(DnsAddressLookup::n0_dns())
            .transport_config(transport()?)
            .bind()
            .await?;
        self.join(client).await
    }

    async fn join(&self, client: Endpoint) -> Result<Session> {
        let connection = timeout(SETUP, client.connect(self.delegation.gateway, ALPN))
            .await
            .context("Wire gateway connection timed out")??;
        let routes = timeout(SETUP, async {
            let (mut send, mut recv) = connection.open_bi().await?;
            send.write_chunk(serde_json::to_vec(&self.delegation)?.into())
                .await?;
            send.finish()?;
            let bytes = recv.read_to_end(MAX_REGISTRY).await?;
            let routes: Vec<Route> = serde_json::from_slice(&bytes)?;
            ensure!(
                (1..=2045).contains(&routes.len()) && routes.windows(2).all(|r| r[0] < r[1]),
                "invalid Wire route registry"
            );
            Ok::<_, anyhow::Error>(routes)
        })
        .await
        .context("Wire join timed out")?
        .context(
            "Wire join denied or unavailable; check the enrolled controller, Wire and Callsigns",
        )?;
        Ok(Session {
            routes,
            connection,
            _endpoint: client,
        })
    }
}

pub(crate) struct Session {
    pub routes: Vec<Route>,
    connection: Connection,
    _endpoint: Endpoint,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.connection.close(0u32.into(), b"");
    }
}

impl Session {
    pub(crate) async fn closed(&self) {
        self.connection.closed().await;
    }

    pub(crate) async fn forward(&self, route: &Route, stream: TcpStream) -> Result<()> {
        let mut local = Transfer::new(stream);
        let index = self
            .routes
            .binary_search(route)
            .ok()
            .context("unregistered Wire route")?;
        let mut remote = timeout(SETUP, async {
            let (mut send, recv) = self.connection.open_bi().await?;
            send.write_u16(index.try_into()?).await?;
            let mut remote = Transfer::new(io::join(recv, send));
            ensure!(remote.inner.read_u8().await? == 0, "Wire route unavailable");
            Ok::<_, anyhow::Error>(remote)
        })
        .await??;
        // Do not read even one application byte before the final replica is
        // connected. A failure from here on is terminal, never a replay.
        io::copy_bidirectional(&mut local.inner, &mut remote.inner).await?;
        local.finish();
        remote.finish();
        Ok(())
    }
}

// copy_bidirectional propagates half-closes. On error or cancellation a plain
// drop would instead synthesize a successful FIN, even for a truncated reply.
pub(super) trait Reset {
    fn reset(&mut self);
}

impl Reset for TcpStream {
    fn reset(&mut self) {
        let _ = self.set_zero_linger();
    }
}

impl Reset for io::Join<RecvStream, SendStream> {
    fn reset(&mut self) {
        let _ = self.writer_mut().reset(1u32.into());
    }
}

pub(super) struct Transfer<T: Reset> {
    pub(super) inner: T,
    finished: bool,
}

impl<T: Reset> Transfer<T> {
    pub(super) fn new(inner: T) -> Self {
        Self {
            inner,
            finished: false,
        }
    }

    pub(super) fn finish(mut self) {
        self.finished = true;
    }
}

impl<T: Reset> Drop for Transfer<T> {
    fn drop(&mut self) {
        if !self.finished {
            self.inner.reset();
        }
    }
}

#[cfg(test)]
mod tests;
