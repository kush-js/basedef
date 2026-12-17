//! Only agents mounting this Host's private state volume can update the data
//! plane. One framed exchange per connection, never a Docker or TCP proxy.
use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    net::Ipv4Addr,
    os::unix::fs::{FileTypeExt, OpenOptionsExt, PermissionsExt},
    path::Path,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    signal::unix::{SignalKind, signal},
    task::JoinSet,
    time::{sleep, timeout},
};

use super::{Bridge, wire_key};
use crate::{Context, agent, control, deploy, manifest::Manifest, secrets::dotenv::Values};

const SOCKET: &str = "switchboard.sock";
const MAX_REQUEST: usize = 8 * 1024 * 1024;
const MAX_REPLY: usize = 128 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(5);

type Targets = BTreeMap<String, Vec<String>>;
type Ports = BTreeMap<String, u16>;

// Borrow the agent's snapshot when encoding it. Effective dotenv values are
// deliberately separate from the Manifest, which never serializes secrets.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Request<M, D, T, S, V> {
    Identity,
    Configure { manifest: M, dotenv: D, targets: T },
    Refresh { generation: u64, targets: T },
    Publish { service: S, ready: V },
    Members,
    Backends { service: S, hosts: V },
}

type Incoming = Request<Box<Manifest>, Values, Targets, String, Vec<String>>;
type Outgoing<'a> =
    Request<&'a Manifest, BTreeMap<&'a str, &'a str>, &'a Targets, &'a str, &'a [String]>;

#[derive(Serialize, Deserialize)]
enum Reply {
    Identity(Identity),
    Applied(u64),
    Configure,
    Backends(Vec<String>),
    Rejected,
}

#[derive(Clone, Serialize, Deserialize)]
struct Identity {
    base: String,
    host: String,
    control: String,
    wire: String,
    ip: Ipv4Addr,
    generation: u64,
}

impl Identity {
    fn check(&self, ctx: &Context) -> Result<()> {
        ensure!(
            self.base == ctx.base && self.host == ctx.host && self.ip.is_private(),
            "Switchboard does not belong to this Host"
        );
        ensure!(
            ctx.root.join("control.key").try_exists()?
                && ctx.root.join("wire.key").try_exists()?
                && self.control == control::agent_id(ctx)?
                && self.wire == wire_key(ctx)?.public().to_string()
                && self.control != self.wire,
            "Switchboard keys do not match the enrolled Host"
        );
        Ok(())
    }

    fn pins(&self, m: &Manifest) -> Result<()> {
        let host = m.hosts.get(&self.host).context("Host not in Base")?;
        ensure!(
            m.base == self.base
                && host
                    .endpoint
                    .as_ref()
                    .is_none_or(|pin| *pin == self.control)
                && m.wire
                    .peers
                    .get(&self.host)
                    .is_none_or(|pin| *pin == self.wire),
            "Manifest does not match this Host's control and Wire identities"
        );
        Ok(())
    }
}

async fn send(stream: &mut UnixStream, value: &impl Serialize, max: usize) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() <= max, "Switchboard message too large");
    stream.write_u32(bytes.len() as u32).await?;
    stream.write_all(&bytes).await?;
    Ok(())
}

async fn receive<T: DeserializeOwned>(stream: &mut UnixStream, max: usize) -> Result<T> {
    let length = stream.read_u32().await? as usize;
    ensure!(
        (1..=max).contains(&length),
        "invalid Switchboard frame size"
    );
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).await?;
    // A serde error can contain the offending input, including a credential.
    serde_json::from_slice(&bytes).map_err(|_| anyhow!("invalid Switchboard message"))
}

async fn exchange(mut stream: UnixStream, request: Outgoing<'_>) -> Result<Reply> {
    let limit = if matches!(request, Outgoing::Configure { .. }) {
        // Transport provisioning can pull an image and enroll a companion.
        Duration::from_secs(180)
    } else {
        IO_TIMEOUT
    };
    timeout(IO_TIMEOUT, send(&mut stream, &request, MAX_REQUEST)).await??;
    match timeout(limit, receive(&mut stream, MAX_REPLY)).await?? {
        Reply::Rejected => bail!("Switchboard rejected the request; check the Switchboard logs"),
        reply => Ok(reply),
    }
}

async fn call(ctx: &Context, request: Outgoing<'_>) -> Result<Reply> {
    let stream = timeout(IO_TIMEOUT, UnixStream::connect(ctx.root.join(SOCKET)))
        .await?
        .context("connecting to the Host Switchboard")?;
    exchange(stream, request).await
}

fn verified(ctx: &Context, reply: Reply) -> Result<Identity> {
    let Reply::Identity(id) = reply else {
        bail!("missing Switchboard identity")
    };
    id.check(ctx)?;
    if ctx.wire.remote.is_some() {
        ensure!(id.ip == ctx.wire.ip, "Switchboard bridge address changed");
    }
    Ok(id)
}

pub(crate) async fn attach(ctx: &mut Context) -> Result<()> {
    // Docker may restart both containers together. Only wait for the owner to
    // bind its socket; a bad identity or incompatible protocol is a hard error.
    let path = ctx.root.join(SOCKET);
    let stream = timeout(Duration::from_secs(60), async {
        loop {
            match UnixStream::connect(&path).await {
                Err(e)
                    if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) =>
                {
                    sleep(Duration::from_millis(100)).await;
                }
                result => break result,
            }
        }
    })
    .await
    .context("waiting for the Host Switchboard")??;
    let id = verified(ctx, exchange(stream, Outgoing::Identity).await?)?;
    if ctx.root.join("manifest.json").try_exists()? {
        id.pins(&ctx.manifest()?)?;
    }
    ctx.wire = Bridge::new(&ctx.prefix, id.ip);
    ctx.wire.remote = Some(Arc::new(id.generation.into()));
    Ok(())
}

pub(super) async fn identity(ctx: &Context) -> Result<String> {
    Ok(verified(ctx, call(ctx, Outgoing::Identity).await?)?.wire)
}

fn configuration<'a>(host: &str, m: &'a Manifest, targets: &'a Targets) -> Result<Outgoing<'a>> {
    // Do not forward unrelated Service, registry or ingress credentials.
    let dotenv = super::secret_refs(m, host)
        .into_iter()
        .filter_map(|r| r.strip_prefix("dotenv://"))
        .map(|key| {
            Ok((
                key,
                crate::secrets::dotenv::required(&m.secrets.values, key)?,
            ))
        })
        .collect::<Result<_>>()?;
    Ok(Outgoing::Configure {
        manifest: m,
        dotenv,
        targets,
    })
}

pub(super) async fn configure(ctx: &Context, m: &Manifest, targets: &Targets) -> Result<()> {
    let request = configuration(&ctx.host, m, targets)?;
    let Reply::Applied(generation) = call(ctx, request).await.context("configuring Wire")? else {
        bail!("missing Switchboard configuration acknowledgement")
    };
    ctx.wire
        .remote
        .as_ref()
        .unwrap()
        .store(generation, Ordering::Relaxed);
    Ok(())
}

pub(crate) async fn refresh(ctx: &Context, m: &Manifest, targets: &Targets) -> Result<bool> {
    let Some(remote) = &ctx.wire.remote else {
        ctx.wire.access.refresh().await?;
        return Ok(false);
    };
    let request = Outgoing::Refresh {
        generation: remote.load(Ordering::Relaxed),
        targets,
    };
    match call(ctx, request).await? {
        Reply::Applied(_) => Ok(false),
        Reply::Configure => {
            // A restarted Switchboard allocates new remote ingress sockets,
            // even if every local replica still has exactly the same address.
            verified(ctx, call(ctx, Outgoing::Identity).await?)?.pins(m)?;
            configure(ctx, m, targets).await?;
            Ok(true)
        }
        _ => bail!("missing Switchboard refresh acknowledgement"),
    }
}

pub(crate) async fn publish(ctx: &Context, service: &str, ready: &[String]) -> Result<()> {
    if ctx.wire.remote.is_some() {
        let reply = call(ctx, Outgoing::Publish { service, ready }).await?;
        ensure!(matches!(reply, Reply::Applied(_)), "Wire is not configured");
    }
    Ok(())
}

pub(crate) async fn members(ctx: &Context) -> Result<()> {
    if ctx.wire.remote.is_none() {
        return ctx.wire.access.refresh().await;
    }
    ensure!(
        matches!(call(ctx, Outgoing::Members).await?, Reply::Applied(_)),
        "missing Wire membership acknowledgement"
    );
    Ok(())
}

pub(super) async fn backends(
    ctx: &Context,
    service: &str,
    hosts: &[String],
) -> Result<Vec<String>> {
    let Reply::Backends(addrs) = call(ctx, Outgoing::Backends { service, hosts }).await? else {
        bail!("missing Switchboard ingress addresses")
    };
    Ok(addrs)
}

struct Runtime {
    identity: Identity,
    ports: Option<Ports>,
}

impl Runtime {
    async fn install(&mut self, ctx: &Context, m: &Manifest, targets: Targets) -> Result<()> {
        self.identity.check(ctx)?;
        self.identity.pins(m)?;
        let ports = m
            .workloads()
            .filter(|(_, svc)| svc.hosts.contains(&ctx.host))
            .filter_map(|(name, svc)| svc.port.map(|port| (name.clone(), port)))
            .collect();
        ctx.wire.access.refresh().await?;
        ctx.wire.access.validate_targets(&ports, &targets).await?;
        super::apply(ctx, m).await?;
        *ctx.live.write().await = targets;
        self.ports = Some(ports);
        Ok(())
    }

    async fn restore(&mut self, ctx: &Context, m: &Manifest) -> Result<()> {
        // Restore from the installed journal, never a dying agent's cache or
        // the list of all running containers (which includes candidates).
        m.validate()?;
        deploy::scan(ctx, m).await?;
        let targets = std::mem::take(&mut *ctx.live.write().await);
        self.install(ctx, m, targets).await
    }

    async fn dispatch(&mut self, ctx: &Context, request: Incoming) -> Result<Reply> {
        match request {
            Incoming::Identity => return Ok(Reply::Identity(self.identity.clone())),
            Incoming::Configure {
                mut manifest,
                dotenv,
                targets,
            } => {
                manifest.validate()?;
                manifest.secrets.values = dotenv;
                self.install(ctx, &manifest, targets).await?;
            }
            Incoming::Refresh {
                generation,
                targets,
            } => {
                let Some(ports) = &self.ports else {
                    return Ok(Reply::Configure);
                };
                if generation != self.identity.generation {
                    return Ok(Reply::Configure);
                }
                ctx.wire.access.refresh().await?;
                ctx.wire.access.validate_targets(ports, &targets).await?;
                *ctx.live.write().await = targets;
            }
            Incoming::Publish { service, ready } => {
                let ports = self.ports.as_ref().context("Wire is not configured")?;
                ctx.wire.access.refresh().await?;
                ctx.wire
                    .access
                    .validate_targets(ports, [(&service, &ready)])
                    .await?;
                ctx.live.write().await.insert(service, ready);
            }
            Incoming::Members => ctx.wire.access.refresh().await?,
            Incoming::Backends { service, hosts } => {
                ensure!(hosts.len() <= 2045, "too many Wire placements");
                let board = ctx.switchboard.lock().await;
                let mut addresses = Vec::new();
                for host in hosts.iter().filter(|host| **host != ctx.host) {
                    addresses.push(board.backend(&service, host)?.to_string());
                }
                return Ok(Reply::Backends(addresses));
            }
        }
        Ok(Reply::Applied(self.identity.generation))
    }

    async fn client(&mut self, ctx: &Context, mut stream: UnixStream) -> Result<()> {
        let request = timeout(IO_TIMEOUT, receive(&mut stream, MAX_REQUEST)).await??;
        let reply = match self.dispatch(ctx, request).await {
            Ok(reply) => reply,
            Err(error) => {
                eprintln!("Switchboard request failed: {error:#}");
                Reply::Rejected
            }
        };
        timeout(IO_TIMEOUT, send(&mut stream, &reply, MAX_REPLY)).await??;
        Ok(())
    }
}

fn bind(path: &Path) -> Result<UnixListener> {
    if let Some(meta) = crate::state::inspect(path)? {
        ensure!(
            meta.file_type().is_socket(),
            "invalid Switchboard socket path"
        );
        fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

pub(crate) async fn serve() -> Result<()> {
    let mut ctx = agent::context(true).await?;
    // A second process must never unlink a live socket or bind the same key.
    let (owner, _) = crate::state::open_regular(
        &ctx.root.join("switchboard.lock"),
        fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600),
    )?;
    owner
        .try_lock()
        .context("another Switchboard owns this Host")?;
    let installed = ctx.root.join("manifest.json").try_exists()?;
    let control = ctx.root.join("control.key").try_exists()?;
    let wire = ctx.root.join("wire.key").try_exists()?;
    ensure!(
        (control && wire) || (!installed && !control && !wire),
        "missing enrolled Host keys; restore the Host state volume"
    );
    let control = control::agent_id(&ctx)?;
    let wire = wire_key(&ctx)?.public().to_string();
    let mut dns = JoinSet::new();
    ctx.wire = Bridge::start(&ctx.docker, &ctx.agent, &ctx.prefix, &mut dns).await?;
    let mut runtime = Runtime {
        identity: Identity {
            base: ctx.base.clone(),
            host: ctx.host.clone(),
            control,
            wire,
            ip: ctx.wire.ip,
            generation: rand::random(),
        },
        ports: None,
    };
    runtime.identity.check(&ctx)?;
    if installed {
        let m = ctx.manifest()?;
        runtime.identity.pins(&m)?;
        if let Err(error) = runtime.restore(&ctx, &m).await {
            // An unpaired vault must still be repairable. The agent's next
            // refresh retries full configuration until it is acknowledged.
            eprintln!("restoring installed Wire configuration: {error:#}");
        }
    }
    let mut terminate = signal(SignalKind::terminate())?;
    let listener = bind(&ctx.root.join(SOCKET))?;
    eprintln!(
        "INFO Switchboard ready for Base {} on Host {}",
        ctx.base, ctx.host
    );
    loop {
        tokio::select! {
            _ = terminate.recv() => {
                ctx.switchboard.lock().await.close_iroh().await;
                return Ok(());
            }
            _ = dns.join_next() => bail!("Wire DNS listener exited"),
            accepted = listener.accept() => {
                // Serialize mutations through acknowledgement, including a
                // rollback sent after a timed-out or disconnected publisher.
                if let Err(error) = runtime.client(&ctx, accepted?.0).await {
                    eprintln!("Switchboard control: {error:#}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn worker_preflight_and_rejected_updates_preserve_the_live_directory() -> Result<()> {
        let root = tempfile::tempdir()?;
        let owner = agent::test_context(root.path())?;
        let mut worker = owner.clone();
        worker.live = Default::default();
        worker.switchboard = Default::default();
        let mut runtime = Runtime {
            identity: Identity {
                base: owner.base.clone(),
                host: owner.host.clone(),
                control: control::agent_id(&owner)?,
                wire: wire_key(&owner)?.public().to_string(),
                ip: "10.128.0.2".parse()?,
                generation: 1,
            },
            ports: Some([("api".into(), 80)].into()),
        };
        let m: Manifest = serde_json::from_value(json!({
            "base":owner.base, "hosts":{"edge":{"endpoint":runtime.identity.control}},
            "wire":{"peers":{"edge":runtime.identity.wire}},
            "services":{"api":{"artifact":"api","hosts":["edge"],"callsign":"api","port":80}}
        }))?;
        crate::save(&root.path().join("manifest.json"), &serde_json::to_vec(&m)?)?;
        let old = vec!["172.18.0.9:80".to_owned()];
        owner.live.write().await.insert("api".into(), old.clone());
        let stale = Incoming::Refresh {
            generation: 0,
            targets: Targets::new(),
        };
        assert!(matches!(
            runtime.dispatch(&owner, stale).await?,
            Reply::Configure
        ));
        assert_eq!(owner.targets("api").await, old);
        let socket = bind(&root.path().join(SOCKET))?;
        let server = async {
            for _ in 0..3 {
                runtime.client(&owner, socket.accept().await?.0).await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let client = async {
            attach(&mut worker).await?;
            deploy::scan(&worker, &m).await?;
            assert!(worker.targets("api").await.is_empty());
            assert_eq!(owner.targets("api").await, old);
            assert!(
                publish(&worker, "api", &["127.0.0.1:80".into()])
                    .await
                    .is_err()
            );
            assert_eq!(owner.targets("api").await, old);
            // A healthy socket alone is insufficient if either key changes.
            crate::save(&root.path().join("wire.key"), &[1; 32])?;
            assert!(identity(&worker).await.is_err());
            Ok::<_, anyhow::Error>(())
        };
        timeout(IO_TIMEOUT, async { tokio::try_join!(server, client) }).await??;
        Ok(())
    }

    #[tokio::test]
    async fn oversized_and_malformed_requests_never_echo_input() -> Result<()> {
        let (mut client, mut server) = UnixStream::pair()?;
        client.write_u32(MAX_REQUEST as u32 + 1).await?;
        assert!(receive::<Incoming>(&mut server, MAX_REQUEST).await.is_err());
        let bytes = br#"{\"sensitive-value\":{}}"#;
        client.write_u32(bytes.len() as u32).await?;
        client.write_all(bytes).await?;
        let Err(error) = receive::<Incoming>(&mut server, MAX_REQUEST).await else {
            bail!("invalid request was accepted")
        };
        assert!(!format!("{error:#}").contains("sensitive-value"));
        Ok(())
    }

    #[test]
    fn configuration_only_transfers_the_effective_transport_secret() -> Result<()> {
        let mut m: Manifest = serde_json::from_value(json!({
            "base":"demo", "hosts":{"edge":{},"data":{}},
            "wire":{"transport":"tailscale","tailscale":{"auth_key":"dotenv://TS"}},
            "services":{"api":{"artifact":"api","hosts":["edge"],"callsign":"api","port":80,
                                "env":{"secret":{"PASSWORD":"dotenv://APP"}}}}
        }))?;
        m.secrets.values = [
            ("TS".into(), "tailnet-key".into()),
            ("APP".into(), "unrelated-credential".into()),
        ]
        .into();
        let encoded = serde_json::to_vec(&configuration("edge", &m, &Targets::new())?)?;
        assert!(!std::str::from_utf8(&encoded)?.contains("unrelated-credential"));
        let Incoming::Configure { dotenv, .. } = serde_json::from_slice(&encoded)? else {
            unreachable!()
        };
        assert_eq!(dotenv["TS"], "tailnet-key");
        Ok(())
    }
}
