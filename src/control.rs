//! One authenticated request per QUIC connection. A fresh client transport key
//! lets parallel CLI processes share a controller without competing at a relay.
//! Both signed proofs and GitHub tokens are bound to this exact TLS session.

mod auth;
mod github;

use std::time::Duration;
#[cfg(target_os = "linux")]
use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
#[cfg(target_os = "linux")]
use iroh::endpoint::Incoming;
#[cfg(any(target_os = "linux", test))]
use iroh::endpoint::{QuicTransportConfig, SendStream};
use iroh::{
    Endpoint, PublicKey,
    address_lookup::{DnsAddressLookup, PkarrResolver},
    endpoint::{Connection, presets},
};
#[cfg(target_os = "linux")]
use tokio::sync::{Semaphore, mpsc};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    time::timeout,
};

use crate::rpc::Request;
#[cfg(target_os = "linux")]
use crate::{Context, rpc};
use auth::Proof;
#[cfg(target_os = "linux")]
pub use auth::agent_id;
pub(crate) use auth::wire_controller;
#[cfg(target_os = "linux")]
pub(crate) use auth::{Grant, now};
pub use auth::{Policy, admin_policy, controller_id, token};

const ALPN: &[u8] = b"basedef/control/1";
const MAX_REQUEST: usize = 2 * 1024 * 1024;
const MAX_LINE: usize = 8 * 1024 * 1024;
const HANDSHAKE: Duration = Duration::from_secs(30);
#[cfg(any(target_os = "linux", test))]
const WRITE_TIMEOUT: Duration = Duration::from_secs(60);

fn channel(connection: &Connection) -> Result<[u8; 32]> {
    let mut binding = [0; 32];
    connection
        .export_keying_material(&mut binding, b"EXPORTER-basedef-control", ALPN)
        .map_err(|_| anyhow!("could not bind credentials to the control connection"))?;
    Ok(binding)
}

#[cfg(any(target_os = "linux", test))]
fn transport() -> QuicTransportConfig {
    QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(1u32.into())
        .max_concurrent_uni_streams(0u32.into())
        .datagram_receive_buffer_size(None)
        .receive_window((256 * 1024u32).into())
        .send_window(1024 * 1024)
        .build()
}

#[cfg(target_os = "linux")]
pub async fn bind(ctx: &Context) -> Result<Endpoint> {
    ctx.policy.validate()?;
    Ok(Endpoint::builder(presets::N0)
        .clear_ip_transports()
        .secret_key(auth::agent_key(ctx)?)
        .alpns(vec![ALPN.to_vec()])
        .transport_config(transport())
        .bind()
        .await?)
}

#[cfg(target_os = "linux")]
pub async fn serve(ctx: Context, endpoint: &Endpoint) -> Result<()> {
    let state = Arc::new((ctx, github::Verifier::default()));
    let slots = Arc::new(Semaphore::new(32));
    while let Some(incoming) = endpoint.accept().await {
        let Ok(slot) = slots.clone().try_acquire_owned() else {
            incoming.refuse();
            continue;
        };
        let state = state.clone();
        tokio::spawn(async move {
            let _slot = slot;
            if handle(incoming, &state.0, &state.1).await.is_err() {
                // Transport errors can contain untrusted peer-supplied text.
                eprintln!("control connection interrupted");
            }
        });
    }
    bail!("control endpoint closed")
}

#[cfg(target_os = "linux")]
async fn handle(incoming: Incoming, ctx: &Context, verifier: &github::Verifier) -> Result<()> {
    // Complete the handshake before accepting data; never execute in 0-RTT.
    let (connection, mut send, mut recv) = timeout(HANDSHAKE, async {
        let connection = incoming.await?;
        let (send, recv) = connection.accept_bi().await?;
        Ok::<_, anyhow::Error>((connection, send, recv))
    })
    .await??;
    let bytes = timeout(HANDSHAKE, recv.read_to_end(MAX_REQUEST)).await??;
    let request = async {
        let (proof, req): (Proof, Request) = serde_json::from_slice(&bytes)?;
        drop(bytes);
        let (actor, expires) = proof
            .authorize(
                &ctx.policy,
                &ctx.base,
                req.scope(),
                &channel(&connection)?,
                verifier,
            )
            .await?;
        Ok::<_, anyhow::Error>((actor, expires, req))
    }
    .await;
    match request {
        Ok((actor, expires, req)) => {
            let (action, service) = req.scope();
            eprintln!("control allowed {actor:?} {action} {service:?}");
            execute(ctx, req, &mut send, expires).await?;
        }
        Err(_) => {
            eprintln!("control rejected {}", connection.remote_id());
            send_text(
                &mut send,
                ERROR,
                "control request denied; check credentials and permissions".into(),
            )
            .await?;
        }
    }
    send.finish()?;
    // A QUIC close discards pending delivery. The client closes after consuming
    // the terminal status, not merely acknowledging the packets.
    let _ = timeout(HANDSHAKE, connection.closed()).await;
    Ok(())
}

// Responses are a tag, then (for text) a u32 big-endian byte length and UTF-8.
// A dropped connection is never mistaken for a successful Deploy.
const OUTPUT: u8 = 1;
const ERROR: u8 = 2;
const DONE: u8 = 3;

#[cfg(any(target_os = "linux", test))]
async fn send_text(send: &mut SendStream, kind: u8, text: String) -> Result<()> {
    ensure!(text.len() <= MAX_LINE, "control output line too large");
    let mut header = [kind, 0, 0, 0, 0];
    header[1..].copy_from_slice(&(text.len() as u32).to_be_bytes());
    timeout(WRITE_TIMEOUT, async {
        send.write_all(&header).await?;
        if !text.is_empty() {
            send.write_chunk(text.into()).await?;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

#[cfg(target_os = "linux")]
async fn pump(send: &mut SendStream, lines: &mut mpsc::Receiver<String>) -> Result<()> {
    while let Some(line) = lines.recv().await {
        send_text(send, OUTPUT, line).await?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
async fn execute(
    ctx: &Context,
    req: Request,
    send: &mut SendStream,
    expires: Option<u64>,
) -> Result<()> {
    let interactive = matches!(req.scope().0, "read" | "exec");
    let (tx, mut rx) = mpsc::channel(8);
    let work = rpc::run(ctx, req, tx);
    let result = if interactive {
        // Even a quiet logs --follow must end on disconnect or grant expiry.
        let stopped = send.stopped();
        let stream = async {
            tokio::select! {
                _ = stopped => bail!("control reader disconnected"),
                result = pump(send, &mut rx) => result,
            }
        };
        // Preserve any queued output before forwarding a command error.
        let run = async { tokio::try_join!(async { Ok(work.await) }, stream) };
        match expires {
            Some(exp) => {
                let remaining = Duration::from_secs(exp)
                    .checked_sub(SystemTime::now().duration_since(UNIX_EPOCH)?)
                    .context("controller authorization expired")?;
                timeout(remaining, run).await??.0
            }
            None => run.await?.0,
        }
    } else {
        // Never cancel a rollout halfway through because a laptop went away.
        let (result, delivery) = tokio::join!(work, async {
            let delivered = pump(send, &mut rx).await;
            if delivered.is_err() {
                while rx.recv().await.is_some() {}
            }
            delivered
        });
        delivery?;
        result
    };
    match result {
        Ok(()) => timeout(WRITE_TIMEOUT, send.write_all(&[DONE])).await??,
        Err(error) => send_text(send, ERROR, error.to_string()).await?,
    }
    Ok(())
}

pub async fn call(endpoint: &str, req: &Request, emit: impl FnMut(&str) + Send) -> Result<()> {
    let host = endpoint
        .parse::<PublicKey>()
        .context("invalid Host control endpoint")?;
    let client = Endpoint::builder(presets::N0)
        .clear_ip_transports()
        .clear_address_lookup()
        .address_lookup(PkarrResolver::n0_dns())
        .address_lookup(DnsAddressLookup::n0_dns())
        .bind()
        .await?;
    let result = async {
        // connect authenticates the peer's TLS identity against the pinned id;
        // neither the address lookup service nor the relay is trusted with it.
        let connection = timeout(HANDSHAKE, client.connect(host, ALPN))
            .await
            .context("control connection timed out")??;
        let proof = Proof::create(&channel(&connection)?, req.scope().0).await?;
        let bytes = serde_json::to_vec(&(proof, req))?;
        ensure!(bytes.len() <= MAX_REQUEST, "control request too large");
        let mut recv = timeout(HANDSHAKE, async {
            let (mut send, recv) = connection.open_bi().await?;
            send.write_chunk(bytes.into()).await?;
            send.finish()?;
            Ok::<_, anyhow::Error>(recv)
        })
        .await??;
        let result = receive(&mut recv, emit).await;
        connection.close(0u32.into(), b"");
        result
    }
    .await;
    client.close().await;
    result
}

async fn receive(reader: &mut (impl AsyncRead + Unpin), mut emit: impl FnMut(&str)) -> Result<()> {
    let mut bytes = Vec::new();
    loop {
        let tag = reader
            .read_u8()
            .await
            .context("control stream ended before completion")?;
        match tag {
            DONE => return Ok(()),
            OUTPUT | ERROR => {
                let len = reader.read_u32().await? as usize;
                ensure!(len <= MAX_LINE, "control output line too large");
                bytes.resize(len, 0);
                reader.read_exact(&mut bytes).await?;
                let text = std::str::from_utf8(&bytes)?;
                if tag == ERROR {
                    bail!("{text}");
                }
                emit(text);
            }
            _ => bail!("unknown control response"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    #[tokio::test]
    async fn missing_status_and_oversize_frames_fail_closed() {
        for bytes in [
            [OUTPUT, 0, 0, 0, 0],
            [OUTPUT, 0xff, 0xff, 0xff, 0xff],
            [ERROR, 0, 0, 0, 1],
        ] {
            assert!(receive(&mut bytes.as_slice(), |_| {}).await.is_err());
        }
    }

    pub(super) struct Loopback {
        host: Endpoint,
        client: Endpoint,
    }

    impl Loopback {
        pub(super) async fn bind() -> Result<Self> {
            let endpoint = || {
                Endpoint::builder(presets::Minimal)
                    .clear_ip_transports()
                    .bind_addr("127.0.0.1:0")
            };
            let host = endpoint()?
                .alpns(vec![ALPN.to_vec()])
                .transport_config(transport())
                .bind()
                .await?;
            let client = endpoint()?.bind().await?;
            Ok(Self { host, client })
        }

        async fn connect(&self) -> Result<Connection> {
            let address =
                iroh::EndpointAddr::new(self.host.id()).with_ip_addr(self.host.bound_sockets()[0]);
            Ok(self.client.connect(address, ALPN).await?)
        }

        #[cfg(target_os = "linux")]
        pub(super) async fn request(
            &self,
            ctx: &Context,
            req: Request,
            sign: impl FnOnce(&[u8; 32]) -> Proof,
        ) -> Result<Vec<String>> {
            // Production spawns the Host handler independently. Keep that
            // large future out of the loopback client's nested join frames.
            let server = Box::pin(async {
                let incoming = self.host.accept().await.context("listener closed")?;
                handle(incoming, ctx, &github::Verifier::default()).await
            });
            let caller = async {
                let connection = self.connect().await?;
                let proof = sign(&channel(&connection)?);
                let (mut send, mut recv) = connection.open_bi().await?;
                send.write_chunk(serde_json::to_vec(&(proof, req))?.into())
                    .await?;
                send.finish()?;

                let mut lines = Vec::new();
                let result = receive(&mut recv, |line| lines.push(line.to_owned())).await;
                // Even on rejection, consume the terminal frame and FIN before closing.
                assert_eq!(recv.read(&mut [0]).await?, None);
                connection.close(0u32.into(), b"");
                Ok::<_, anyhow::Error>((lines, result))
            };
            let ((), (lines, result)) = timeout(Duration::from_secs(5), async {
                tokio::try_join!(server, caller)
            })
            .await??;
            if let Err(error) = &result {
                assert!(
                    lines.is_empty(),
                    "unexpected output before {error}: {lines:?}"
                );
            }
            result?;
            Ok(lines)
        }
    }

    fn controller(key: &SecretKey) -> impl Fn(&[u8; 32]) -> Proof {
        move |binding| Proof::Controller(key.public(), key.sign(binding))
    }

    #[cfg(target_os = "linux")]
    pub(super) fn assert_denied(reply: Result<Vec<String>>) {
        assert_eq!(
            reply.unwrap_err().to_string(),
            "control request denied; check credentials and permissions"
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn scoped_reader_only_sees_its_service() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut ctx = crate::agent::test_context(tmp.path())?;
        let reader = SecretKey::generate();
        ctx.policy.controllers.push(auth::Grant {
            id: reader.public().to_string(),
            scopes: vec!["read".into()],
            service: Some("api".into()),
            wire: None,
            expires: None,
        });
        let manifest = serde_json::json!({
            "base": ctx.base,
            "hosts": {"edge": {}},
            "services": {
                "api": {"hosts": ["edge"], "artifact": "api"},
                "db": {"hosts": ["edge"], "artifact": "db"}
            }
        });
        std::fs::write(
            ctx.root.join("manifest.json"),
            serde_json::to_vec(&manifest)?,
        )?;

        let net = Loopback::bind().await?;
        let call = |req| net.request(&ctx, req, controller(&reader));
        assert_eq!(
            call(Request::Status(Some("api".into()))).await?,
            [
                format!("Host edge online; Base {}", ctx.base),
                "api not deployed".into()
            ]
        );
        assert_denied(call(Request::Status(None)).await);
        assert_denied(call(Request::Status(Some("db".into()))).await);
        assert_denied(
            call(Request::Exec {
                service: "api".into(),
                argv: vec!["id".into()],
            })
            .await,
        );
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn lock_mutations_require_a_fresh_admin_proof() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut ctx = crate::agent::test_context(tmp.path())?;
        let admin = SecretKey::generate();
        let reader = SecretKey::generate();
        ctx.policy = admin_policy(&admin.public().to_string());
        ctx.policy.controllers.push(auth::Grant {
            id: reader.public().to_string(),
            scopes: vec!["read".into()],
            service: None,
            wire: None,
            expires: None,
        });

        // Both actors use the same transport identity, but each request has its own TLS session.
        let net = Loopback::bind().await?;
        let read = |req| net.request(&ctx, req, controller(&reader));
        let lock = |acquire| Request::Lock(Some(acquire));
        assert_denied(read(lock(true)).await);
        assert_eq!(read(Request::Lock(None)).await?, ["unlocked"]);

        let sign = controller(&admin);
        let mut previous = [0; 32];
        net.request(&ctx, lock(true), |binding| {
            previous = *binding;
            sign(binding)
        })
        .await?;
        assert_denied(read(lock(false)).await);
        assert_eq!(read(Request::Lock(None)).await?, ["locked (manual)"]);
        let error = net.request(&ctx, lock(true), &sign).await.unwrap_err();
        assert_eq!(error.to_string(), "already locked");

        net.request(&ctx, lock(false), &sign).await?;
        assert_denied(net.request(&ctx, lock(true), |_| sign(&previous)).await);
        assert_eq!(read(Request::Lock(None)).await?, ["unlocked"]);
        let audit = read(Request::Audit).await?;
        assert_eq!(audit.len(), 2);
        assert!(audit[0].ends_with(" edge lock acquired"));
        assert!(audit[1].ends_with(" edge lock released"));
        Ok(())
    }

    #[tokio::test]
    async fn quic_proof_and_output_arrive_before_terminal_error() -> Result<()> {
        let net = Loopback::bind().await?;
        let key = SecretKey::generate();
        let policy = admin_policy(&key.public().to_string());
        let seen = tokio::sync::Notify::new();
        let server = async {
            let connection = net.host.accept().await.context("listener closed")?.await?;
            let (mut send, mut recv) = connection.accept_bi().await?;
            let proof: Proof = serde_json::from_slice(&recv.read_to_end(MAX_REQUEST).await?)?;
            proof
                .authorize(
                    &policy,
                    "base",
                    ("read", None),
                    &channel(&connection)?,
                    &github::Verifier::default(),
                )
                .await?;
            send_text(&mut send, OUTPUT, "first\nsecond".into()).await?;
            seen.notified().await;
            send_text(&mut send, ERROR, "exited 1".into()).await?;
            send.finish()?;
            connection.closed().await;
            Ok::<_, anyhow::Error>(())
        };
        let caller = async {
            let connection = net.connect().await?;
            let proof = controller(&key)(&channel(&connection)?);
            let (mut send, mut recv) = connection.open_bi().await?;
            send.write_all(&serde_json::to_vec(&proof)?).await?;
            send.finish()?;
            let error = receive(&mut recv, |text| {
                assert_eq!(text, "first\nsecond");
                seen.notify_one();
            })
            .await
            .unwrap_err();
            connection.close(0u32.into(), b"");
            assert_eq!(error.to_string(), "exited 1");
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(5), async {
            tokio::try_join!(caller, server)
        })
        .await??;
        Ok(())
    }
}
