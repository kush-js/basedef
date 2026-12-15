use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use anyhow::{Context as _, Result, bail, ensure};
use iroh::{
    Endpoint, EndpointId, SecretKey,
    endpoint::{Connection, QuicTransportConfig, RecvStream, SendStream, presets},
};
use tokio::{
    io::{self, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, copy_bidirectional},
    net::{TcpListener, TcpStream},
    sync::{Mutex, Semaphore},
    task::JoinSet,
    time::{sleep, timeout},
};
use tokio_rustls::{TlsConnector, client::TlsStream, rustls::pki_types::ServerName};

use super::{
    CALL_PORT, PEER_PORT, SOCKS_PORT, Transport, is_tailnet,
    sidecars::{Destination, Topology},
    tls,
};
use crate::{Context, manifest::Manifest};

const SETUP: Duration = Duration::from_secs(8);
const MAX_LABEL: usize = 63;

/// Stream setup sends exactly one length-prefixed Service key. A positive
/// acknowledgement means the final Host has connected a healthy replica. No
/// client bytes are consumed until then, so a failed route can be skipped
/// safely, including for protocols where the server speaks first.
async fn request<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S, service: &str) -> Result<()> {
    ensure!(
        (1..=MAX_LABEL).contains(&service.len()),
        "invalid Wire route"
    );
    let mut frame = [0u8; MAX_LABEL + 1];
    frame[0] = service.len() as u8;
    frame[1..=service.len()].copy_from_slice(service.as_bytes());
    stream.write_all(&frame[..=service.len()]).await?;
    stream.flush().await?;
    ensure!(stream.read_u8().await? == 0, "remote Service unavailable");
    Ok(())
}

async fn read_route<'a, S: AsyncRead + Unpin>(
    stream: &mut S,
    label: &'a mut [u8; MAX_LABEL],
) -> Result<&'a str> {
    let len = stream.read_u8().await? as usize;
    ensure!((1..=MAX_LABEL).contains(&len), "invalid Wire route");
    stream.read_exact(&mut label[..len]).await?;
    Ok(std::str::from_utf8(&label[..len])?)
}

async fn socks(host: &str, port: u16) -> Result<TcpStream> {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, SOCKS_PORT)).await?;
    socks_connect(&mut stream, host, port).await?;
    Ok(stream)
}

// RFC 1928 CONNECT via the Tailscale sidecar's private loopback listener.
// Send names to the sidecar for MagicDNS; never resolve them in Docker DNS.
async fn socks_connect<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    host: &str,
    port: u16,
) -> Result<()> {
    stream.write_all(&[5, 1, 0]).await?;
    ensure!(
        stream.read_u16().await? == 0x0500,
        "Tailscale SOCKS authentication rejected"
    );
    let mut buf = [0u8; 262];
    buf[..3].copy_from_slice(&[5, 1, 0]);
    let end = if let Ok(ip) = host.parse::<Ipv4Addr>() {
        buf[3] = 1;
        buf[4..8].copy_from_slice(&ip.octets());
        8
    } else {
        buf[3] = 3;
        buf[4] = host.len().try_into()?;
        buf[5..5 + host.len()].copy_from_slice(host.as_bytes());
        5 + host.len()
    };
    buf[end..end + 2].copy_from_slice(&port.to_be_bytes());
    stream.write_all(&buf[..end + 2]).await?;
    stream.read_exact(&mut buf[..4]).await?;
    ensure!(
        buf[..3] == [5, 0, 0],
        "Tailscale refused the Wire connection"
    );
    let len = match buf[3] {
        1 => 4,
        3 => stream.read_u8().await? as usize,
        4 => 16,
        _ => bail!("invalid SOCKS reply"),
    };
    stream.read_exact(&mut buf[..len + 2]).await?;
    Ok(())
}

enum Peer {
    Iroh {
        endpoint: Endpoint,
        id: EndpointId,
        alpn: Arc<[u8]>,
        connection: Mutex<Option<Connection>>,
    },
    Layer3 {
        destination: Destination,
        connector: TlsConnector,
    },
}

enum Backend {
    Local(TcpStream),
    Iroh(io::Join<RecvStream, SendStream>),
    Layer3(Box<TlsStream<TcpStream>>),
}

impl Backend {
    async fn relay<S: AsyncRead + AsyncWrite + Unpin>(self, stream: &mut S) -> Result<()> {
        match self {
            Self::Local(mut backend) => copy_bidirectional(stream, &mut backend).await?,
            Self::Iroh(mut backend) => copy_bidirectional(stream, &mut backend).await?,
            Self::Layer3(mut backend) => copy_bidirectional(stream, &mut backend).await?,
        };
        Ok(())
    }
}

impl Peer {
    async fn dial(&self, name: &str) -> Result<Backend> {
        timeout(SETUP, self.open(name)).await?
    }

    async fn open(&self, name: &str) -> Result<Backend> {
        match self {
            Self::Iroh {
                endpoint,
                id,
                alpn,
                connection,
            } => {
                // Serialize handshakes, not streams. Keep the connection alive
                // across short requests so QUIC can reuse its path and keys.
                let conn = {
                    let mut cached = connection.lock().await;
                    if cached.as_ref().is_none_or(|c| c.close_reason().is_some()) {
                        *cached = Some(endpoint.connect(*id, alpn).await?);
                    }
                    cached.as_ref().unwrap().clone()
                };
                let (send, recv) = conn.open_bi().await?;
                let mut stream = io::join(recv, send);
                request(&mut stream, name).await?;
                Ok(Backend::Iroh(stream))
            }
            Self::Layer3 {
                destination,
                connector,
            } => {
                let stream = match destination {
                    Destination::Tcp(address) => TcpStream::connect(address).await?,
                    Destination::Socks { host, port } => socks(host, *port).await?,
                };
                stream.set_nodelay(true)?;
                let mut stream = connector
                    .connect(ServerName::try_from("basedef.wire")?, stream)
                    .await?;
                request(&mut stream, name).await?;
                Ok(Backend::Layer3(Box::new(stream)))
            }
        }
    }
}

fn rotate<'a, T>(targets: &'a [T], cursor: &AtomicUsize) -> impl Iterator<Item = &'a T> {
    let index = cursor.fetch_add(1, Ordering::Relaxed) % targets.len().max(1);
    let (rest, first) = targets.split_at(index);
    first.iter().chain(rest)
}

async fn replica(targets: &[String], cursor: &AtomicUsize) -> Result<Backend> {
    for target in rotate(targets, cursor) {
        let addr = target.parse::<SocketAddr>()?;
        if let Ok(Ok(stream)) = timeout(Duration::from_secs(1), TcpStream::connect(addr)).await {
            stream.set_nodelay(true)?;
            return Ok(Backend::Local(stream));
        }
    }
    bail!("no healthy local replica")
}

enum Placement {
    Local,
    Remote(Arc<Peer>),
}

#[derive(Default)]
struct Route {
    hosts: Vec<Placement>,
    next_host: AtomicUsize,
    next_replica: AtomicUsize,
}

impl Route {
    async fn select(&self, ctx: &Context, name: &str, from_peer: bool) -> Result<Backend> {
        // Never bounce a request from another Host across the Wire again.
        // This also excludes stale local containers after a placement change.
        if from_peer {
            ensure!(
                self.hosts.iter().any(|h| matches!(h, Placement::Local)),
                "not a local Service"
            );
            return replica(&ctx.targets(name).await, &self.next_replica).await;
        }
        for host in rotate(&self.hosts, &self.next_host) {
            let attempt = match host {
                Placement::Local => replica(&ctx.targets(name).await, &self.next_replica).await,
                Placement::Remote(peer) => peer.dial(name).await,
            };
            if let Ok(backend) = attempt {
                return Ok(backend);
            }
        }
        bail!("no reachable Host for {name}")
    }
}

struct Directory {
    ctx: Context,
    services: BTreeMap<String, Route>,
    allowed: BTreeSet<EndpointId>,
    slots: Arc<Semaphore>,
}

async fn respond<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    directory: Arc<Directory>,
    from_peer: bool,
) -> Result<()> {
    let mut label = [0u8; MAX_LABEL];
    let name = timeout(SETUP, read_route(&mut stream, &mut label)).await??;
    let route = directory
        .services
        .get(name)
        .context("unregistered Wire route")?;
    let selected = route.select(&directory.ctx, name, from_peer).await;
    drop(directory);
    stream.write_u8(u8::from(selected.is_err())).await?;
    stream.flush().await?;
    selected?.relay(&mut stream).await
}

async fn serve_iroh(endpoint: Endpoint, directory: Arc<Directory>) {
    let mut sessions = JoinSet::new();
    loop {
        tokio::select! {
            _ = sessions.join_next(), if !sessions.is_empty() => (),
            incoming = endpoint.accept() => {
                let Some(incoming) = incoming else { return; };
                if sessions.len() >= 1024 {
                    incoming.refuse();
                    continue;
                }
                let directory = directory.clone();
                sessions.spawn(async move {
                    let Ok(Ok(conn)) = timeout(SETUP, async { incoming.await }).await else { return; };
                    if !directory.allowed.contains(&conn.remote_id()) {
                        conn.close(1u32.into(), b"unauthorized");
                        return;
                    }
                    while let Ok((send, recv)) = conn.accept_bi().await {
                        let Ok(permit) = directory.slots.clone().try_acquire_owned() else { continue; };
                        let directory = directory.clone();
                        tokio::spawn(async move {
                            let _permit = permit;
                            let _ = respond(io::join(recv, send), directory, true).await;
                        });
                    }
                });
            }
        }
    }
}

async fn listen<F, Fut>(listener: Arc<TcpListener>, slots: Arc<Semaphore>, handle: F)
where
    F: Fn(TcpStream) -> Fut,
    Fut: Future<Output = Result<()>> + Send + 'static,
{
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(e) => {
                eprintln!("Wire accept: {e}");
                sleep(Duration::from_millis(250)).await;
                continue;
            }
        };
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            continue;
        };
        let _ = stream.set_nodelay(true);
        let work = handle(stream);
        tokio::spawn(async move {
            let _permit = permit;
            // Client resets, failed health checks, and unauthenticated peer
            // connections are per-stream events, not agent failures.
            let _ = work.await;
        });
    }
}

/// Hidden companion entrypoint. An alias forwards to a fixed route on the
/// agent. Host Tailscale forwards opaque mTLS to a fixed private listener.
pub async fn forward(listen_addr: SocketAddr, target: &str) -> Result<()> {
    let (listener, address, route) = if let Some((address, name)) = target.split_once('/') {
        ensure!(
            listen_addr.ip().is_unspecified() && !name.is_empty(),
            "invalid Callsign forwarding rule"
        );
        (TcpListener::bind(listen_addr).await?, address, Some(name))
    } else {
        ensure!(
            matches!(listen_addr.ip(), IpAddr::V4(ip) if is_tailnet(ip)),
            "not a Tailscale address"
        );
        let dest = target.parse::<SocketAddr>()?;
        ensure!(
            dest.port() == PEER_PORT && dest.is_ipv4(),
            "not an agent Wire listener"
        );
        let socket = tokio::net::TcpSocket::new_v4()?;
        socket.set_reuseaddr(true)?;
        #[cfg(target_os = "linux")]
        socket.bind_device(Some(b"tailscale0"))?;
        socket.bind(listen_addr)?;
        (socket.listen(1024)?, target, None)
    };
    let address: Arc<str> = address.into();
    let route = route.map(Arc::<str>::from);
    listen(
        Arc::new(listener),
        Arc::new(Semaphore::new(1024)),
        move |mut client| {
            let address = address.clone();
            let route = route.clone();
            async move {
                let mut upstream = timeout(SETUP, TcpStream::connect(address.as_ref())).await??;
                upstream.set_nodelay(true)?;
                if let Some(name) = route {
                    timeout(SETUP * 3, request(&mut upstream, &name)).await??;
                }
                copy_bidirectional(&mut client, &mut upstream).await?;
                Ok(())
            }
        },
    )
    .await;
    Ok(())
}

async fn bind(old: Option<&Arc<TcpListener>>, ip: Ipv4Addr, port: u16) -> Result<Arc<TcpListener>> {
    if let Some(listener) = old {
        let addr = listener.local_addr()?;
        if addr.ip() == ip && (port == 0 || port == addr.port()) {
            return Ok(listener.clone());
        }
    }
    Ok(Arc::new(TcpListener::bind((ip, port)).await?))
}

/// One instance per long-running Host agent. Reuse unchanged sockets on
/// updates, revoke old accept loops, and leave established TCP streams to
/// drain independently of subsequent Deploys.
#[derive(Default)]
pub struct Switchboard {
    plan: Vec<u8>,
    calls: Option<Arc<TcpListener>>,
    tunnel: Option<Arc<TcpListener>>,
    endpoint: Option<Endpoint>,
    ingress: BTreeMap<String, BTreeMap<String, Arc<TcpListener>>>,
    workers: JoinSet<()>,
}

impl Switchboard {
    pub(super) async fn shutdown(&mut self) {
        self.plan.clear();
        self.workers.shutdown().await;
        *self = Self::default();
    }

    pub(super) fn backend(&self, service: &str, host: &str) -> Result<SocketAddr> {
        Ok(self
            .ingress
            .get(service)
            .and_then(|r| r.get(host))
            .with_context(|| {
                format!("missing Switchboard route {service} on {host}; reconcile Wire first")
            })?
            .local_addr()?)
    }

    pub(super) async fn apply(
        &mut self,
        ctx: &Context,
        m: &Manifest,
        mut topology: Topology,
        key: Option<SecretKey>,
    ) -> Result<()> {
        let placements: Vec<_> = m
            .workloads()
            .filter(|(_, svc)| svc.port.is_some())
            .map(|(name, svc)| (name, &svc.hosts))
            .collect();
        let plan = serde_json::to_vec(&(&m.base, &m.wire, &topology, &placements))?;
        if plan == self.plan {
            return Ok(());
        }
        let mut next = Self {
            plan,
            ..Self::default()
        };
        let mut peers = BTreeMap::new();
        let mut allowed = BTreeSet::new();
        let mut acceptor = None;
        let alpn: Arc<[u8]> = format!("basedef/wire/1/{}", m.base).into_bytes().into();
        if let Some(key) = key {
            let tls = if m.wire.transport == Transport::Iroh {
                next.endpoint = Some(match &self.endpoint {
                    Some(ep) if ep.id() == key.public() && !ep.is_closed() => ep.clone(),
                    _ => {
                        Endpoint::builder(presets::N0)
                            .secret_key(key)
                            .alpns(vec![alpn.to_vec()])
                            .transport_config(
                                QuicTransportConfig::builder()
                                    .keep_alive_interval(Duration::from_secs(10))
                                    .build(),
                            )
                            .bind()
                            .await?
                    }
                });
                None
            } else {
                next.tunnel = Some(bind(self.tunnel.as_ref(), topology.inbound, PEER_PORT).await?);
                Some(tls::Identity::new(&key, &alpn)?)
            };
            for (host, pin) in &m.wire.peers {
                if host == &ctx.host {
                    continue;
                }
                let id = pin.parse::<EndpointId>()?;
                allowed.insert(id);
                let peer = match &tls {
                    None => Peer::Iroh {
                        endpoint: next.endpoint.as_ref().unwrap().clone(),
                        id,
                        alpn: alpn.clone(),
                        connection: Mutex::new(None),
                    },
                    Some(identity) => Peer::Layer3 {
                        destination: topology
                            .destinations
                            .remove(host)
                            .context("missing Wire transport address")?,
                        connector: identity.connector(id)?,
                    },
                };
                peers.insert(host.clone(), Arc::new(peer));
            }
            if let Some(identity) = tls {
                acceptor = Some(identity.acceptor(allowed.iter().copied().collect())?);
            }
        }
        next.calls = Some(bind(self.calls.as_ref(), topology.bridge, CALL_PORT).await?);
        let mut services = BTreeMap::new();
        for (name, hosts) in placements {
            let mut route = Route::default();
            for host in hosts {
                let placement = if host == &ctx.host {
                    Placement::Local
                } else {
                    let old = self.ingress.get(name).and_then(|r| r.get(host));
                    let listener = bind(old, topology.bridge, 0).await?;
                    next.ingress
                        .entry(name.clone())
                        .or_default()
                        .insert(host.clone(), listener);
                    Placement::Remote(peers.get(host).context("unknown Wire Host")?.clone())
                };
                route.hosts.push(placement);
            }
            services.insert(name.clone(), route);
        }
        // Drop the back-reference to our own JoinSet. The shared ready-target
        // registry is retained and queried for every new inbound connection.
        let mut targets = ctx.clone();
        targets.switchboard = Default::default();
        let directory = Arc::new(Directory {
            ctx: targets,
            services,
            allowed,
            slots: Arc::new(Semaphore::new(4096)),
        });
        self.shutdown().await;
        let routes = directory.clone();
        next.workers.spawn(listen(
            next.calls.as_ref().unwrap().clone(),
            directory.slots.clone(),
            move |stream| respond(stream, routes.clone(), false),
        ));
        if let Some(endpoint) = &next.endpoint {
            next.workers
                .spawn(serve_iroh(endpoint.clone(), directory.clone()));
        }
        if let (Some(socket), Some(acceptor)) = (&next.tunnel, acceptor) {
            let routes = directory.clone();
            next.workers.spawn(listen(
                socket.clone(),
                directory.slots.clone(),
                move |stream| {
                    let routes = routes.clone();
                    let acceptor = acceptor.clone();
                    let alpn = alpn.clone();
                    async move {
                        let tls = timeout(SETUP, acceptor.accept(stream)).await??;
                        ensure!(
                            tls.get_ref().1.alpn_protocol() == Some(&*alpn),
                            "wrong Wire protocol"
                        );
                        respond(tls, routes, true).await
                    }
                },
            ));
        }
        for (service, hosts) in &next.ingress {
            let service: Arc<str> = service.as_str().into();
            for (host, listener) in hosts {
                let service = service.clone();
                let peer = peers[host].clone();
                next.workers.spawn(listen(
                    listener.clone(),
                    directory.slots.clone(),
                    move |mut stream| {
                        let service = service.clone();
                        let peer = peer.clone();
                        async move { peer.dial(&service).await?.relay(&mut stream).await }
                    },
                ));
            }
        }
        *self = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::{
        EndpointAddr,
        address_lookup::memory::MemoryLookup,
        endpoint::{ConnectionError, NetReportConfig, PortmapperConfig},
    };

    fn smtp_routes(ctx: Context, host: Placement, allowed: BTreeSet<EndpointId>) -> Arc<Directory> {
        let route = Route {
            hosts: vec![host],
            ..Route::default()
        };
        Arc::new(Directory {
            ctx,
            services: [("smtp".into(), route)].into(),
            allowed,
            slots: Arc::new(Semaphore::new(4)),
        })
    }

    #[tokio::test]
    async fn calls_follow_ready_replicas_and_open_streams_drain_after_shutdown() -> Result<()> {
        timeout(SETUP, async {
            let tmp = tempfile::tempdir()?;
            let ctx = crate::agent::test_context(tmp.path())?;
            let routes = smtp_routes(ctx.clone(), Placement::Local, BTreeSet::new());
            let calls = bind(None, Ipv4Addr::LOCALHOST, 0).await?;
            let addr = calls.local_addr()?;
            let mut board = Switchboard::default();
            board
                .workers
                .spawn(listen(calls, routes.slots.clone(), move |stream| {
                    respond(stream, routes.clone(), false)
                }));

            let open = async |replica: &TcpListener| -> Result<_> {
                ctx.live
                    .write()
                    .await
                    .insert("smtp".into(), vec![replica.local_addr()?.to_string()]);
                let mut caller = TcpStream::connect(addr).await?;
                request(&mut caller, "smtp").await?;
                Ok((caller, replica.accept().await?.0))
            };
            let old = TcpListener::bind("127.0.0.1:0").await?;
            let new = TcpListener::bind("127.0.0.1:0").await?;
            let first = open(&old).await?;
            let second = open(&new).await?;

            ctx.live.write().await.clear();
            let mut failed = TcpStream::connect(addr).await?;
            failed.write_all(b"\x04smtp").await?;
            assert_eq!(
                failed.read_u8().await?,
                1,
                "must reject an unavailable Service"
            );
            board.shutdown().await;

            for ((mut caller, mut backend), greeting) in
                [(first, b"220 old\r\n"), (second, b"220 new\r\n")]
            {
                backend.write_all(greeting).await?;
                backend.shutdown().await?;
                let mut received = [0; 9];
                caller.read_exact(&mut received).await?;
                assert_eq!(&received, greeting);
                assert_eq!(caller.read(&mut received).await?, 0);
            }
            Ok(())
        })
        .await?
    }

    #[tokio::test]
    async fn iroh_pins_peers_and_only_routes_inbound_streams_to_local_services() -> Result<()> {
        timeout(SETUP, async {
            let tmp = tempfile::tempdir()?;
            let mut ctx = crate::agent::test_context(tmp.path())?;
            let replica = TcpListener::bind("127.0.0.1:0").await?;
            ctx.live
                .write()
                .await
                .insert("smtp".into(), vec![replica.local_addr()?.to_string()]);

            let alpn = format!("basedef/wire/1/{}", ctx.base).into_bytes();
            let endpoint = || -> Result<_> {
                Ok(Endpoint::builder(presets::Minimal)
                    .portmapper_config(PortmapperConfig::Disabled)
                    .net_report_config(NetReportConfig::minimal())
                    .clear_ip_transports()
                    .bind_addr("127.0.0.1:0")?)
            };
            let server = endpoint()?.alpns(vec![alpn.clone()]).bind().await?;
            let addr = EndpointAddr::new(server.id()).with_ip_addr(server.bound_sockets()[0]);
            let client = endpoint()?
                .address_lookup(MemoryLookup::from_endpoint_info([addr.clone()]))
                .bind()
                .await?;
            let routes = smtp_routes(ctx.clone(), Placement::Local, [client.id()].into());
            let worker = tokio::spawn(serve_iroh(server.clone(), routes));

            let stranger = endpoint()?.bind().await?;
            let denied = stranger.connect(addr, &alpn).await?;
            let ConnectionError::ApplicationClosed(close) = denied.closed().await else {
                bail!("expected the Wire listener to reject the unpinned peer");
            };
            assert_eq!(close.reason.as_ref(), b"unauthorized");

            let peer = Peer::Iroh {
                endpoint: client,
                id: server.id(),
                alpn: alpn.into(),
                connection: Mutex::new(None),
            };
            // On the calling Host, a stale local target is still ready after a
            // placement change. An inbound request must not use it or bounce.
            let stale = TcpListener::bind("127.0.0.1:0").await?;
            ctx.live = Default::default();
            ctx.live
                .write()
                .await
                .insert("smtp".into(), vec![stale.local_addr()?.to_string()]);
            let remote = smtp_routes(ctx, Placement::Remote(Arc::new(peer)), BTreeSet::new());
            let (mut inbound, stream) = io::duplex(128);
            let rejected = tokio::spawn(respond(stream, remote.clone(), true));
            inbound.write_all(b"\x04smtp").await?;
            assert_eq!(inbound.read_u8().await?, 1);
            assert!(rejected.await?.is_err());

            let (mut caller, stream) = io::duplex(128);
            let relay = tokio::spawn(respond(stream, remote.clone(), false));
            request(&mut caller, "smtp").await?;
            let (mut backend, _) = replica.accept().await?;
            backend.write_all(b"220 ready\r\n").await?;
            let mut greeting = [0; 11];
            caller.read_exact(&mut greeting).await?;
            assert_eq!(&greeting, b"220 ready\r\n");
            caller.write_all(b"QUIT\r\n").await?;
            caller.shutdown().await?;
            let mut bytes = Vec::new();
            backend.read_to_end(&mut bytes).await?;
            assert_eq!(bytes, b"QUIT\r\n");
            backend.write_all(b"221 bye\r\n").await?;
            backend.shutdown().await?;
            bytes.clear();
            caller.read_to_end(&mut bytes).await?;
            assert_eq!(bytes, b"221 bye\r\n");
            relay.await??;
            server.close().await;
            worker.await?;
            Ok(())
        })
        .await?
    }

    #[tokio::test]
    async fn round_robin_skips_dead_replicas_and_recovers() {
        let a = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let b = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addresses = [
            a.local_addr().unwrap().to_string(),
            b.local_addr().unwrap().to_string(),
        ];
        let cursor = AtomicUsize::default();
        for expected in [&a, &b] {
            let Backend::Local(stream) = replica(&addresses, &cursor).await.unwrap() else {
                panic!()
            };
            assert_eq!(stream.peer_addr().unwrap(), expected.local_addr().unwrap());
        }
        let dead = tokio::net::TcpSocket::new_v4().unwrap();
        dead.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let unavailable = [dead.local_addr().unwrap().to_string(), addresses[1].clone()];
        let Backend::Local(stream) = replica(&unavailable, &cursor).await.unwrap() else {
            panic!()
        };
        assert_eq!(stream.peer_addr().unwrap(), b.local_addr().unwrap());
        assert!(replica(&[], &cursor).await.is_err());
    }

    #[tokio::test]
    async fn frame_preserves_server_first_payload_and_rejects_bad_lengths() {
        let (mut client, mut server) = io::duplex(128);
        let mut label = [0; MAX_LABEL];
        let (res, ()) = tokio::join!(request(&mut client, "smtp"), async {
            assert_eq!(read_route(&mut server, &mut label).await.unwrap(), "smtp");
            server.write_all(b"\0hello").await.unwrap();
        });
        res.unwrap();
        let mut greeting = [0; 5];
        client.read_exact(&mut greeting).await.unwrap();
        assert_eq!(&greeting, b"hello");
        let (rejected, ()) = tokio::join!(request(&mut client, "smtp"), async {
            read_route(&mut server, &mut label).await.unwrap();
            server.write_u8(1).await.unwrap();
        });
        assert!(rejected.is_err());
        for n in [0, 64, 255] {
            client.write_u8(n).await.unwrap();
            assert!(read_route(&mut server, &mut label).await.is_err());
        }
    }

    #[tokio::test]
    async fn proxy_resolves_magic_dns_and_consumes_only_the_socks_reply() {
        let (mut agent, mut daemon) = io::duplex(128);
        let (result, ()) = tokio::join!(socks_connect(&mut agent, "bd-prod-api", 443), async {
            let mut hello = [0; 3];
            daemon.read_exact(&mut hello).await.unwrap();
            assert_eq!(hello, [5, 1, 0]);
            daemon.write_all(&[5, 0]).await.unwrap();
            let mut msg = [0; 18];
            daemon.read_exact(&mut msg).await.unwrap();
            assert_eq!(&msg, b"\x05\x01\x00\x03\x0bbd-prod-api\x01\xbb");
            daemon.write_all(&[5, 0, 0, 4]).await.unwrap();
            daemon.write_all(&[0; 18]).await.unwrap();
            daemon.write_u8(0x16).await.unwrap();
        });
        result.unwrap();
        assert_eq!(agent.read_u8().await.unwrap(), 0x16);
    }
}
