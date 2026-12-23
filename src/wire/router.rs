mod laptop;

use std::{
    collections::{BTreeMap, BTreeSet},
    net::{Ipv4Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use anyhow::{Context as _, Result, bail, ensure};
#[cfg(test)]
use iroh::endpoint::presets;
use iroh::{
    Endpoint, EndpointAddr, EndpointId, SecretKey,
    endpoint::{Connection, RecvStream, SendStream},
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
    PEER_PORT, SOCKS_PORT, Transport, join,
    sidecars::{Destination, Topology},
    tls,
};
use crate::{Context, iroh_config, manifest::Manifest};

const SETUP: Duration = Duration::from_secs(8);
// Two DNS labels, separators, the Wire suffix and the declared TCP port.
const MAX_ROUTE: usize = 63 + 1 + 63 + 5 + 1 + 5;

/// Stream setup sends one length-prefixed Callsign, scope and port. A positive
/// acknowledgement means the final Host has connected a healthy replica. No
/// client bytes are consumed until then, so a failed route can be skipped
/// safely, including for protocols where the server speaks first.
async fn request<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S, service: &str) -> Result<()> {
    ensure!(
        (1..=MAX_ROUTE).contains(&service.len()),
        "invalid Wire route"
    );
    let mut frame = [0u8; MAX_ROUTE + 1];
    frame[0] = service.len() as u8;
    frame[1..=service.len()].copy_from_slice(service.as_bytes());
    stream.write_all(&frame[..=service.len()]).await?;
    stream.flush().await?;
    ensure!(stream.read_u8().await? == 0, "remote Service unavailable");
    Ok(())
}

async fn read_route<'a, S: AsyncRead + Unpin>(
    stream: &mut S,
    label: &'a mut [u8; MAX_ROUTE],
) -> Result<&'a str> {
    let len = stream.read_u8().await? as usize;
    ensure!((1..=MAX_ROUTE).contains(&len), "invalid Wire route");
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
        address: EndpointAddr,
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

impl join::Reset for Backend {
    fn reset(&mut self) {
        match self {
            Self::Local(stream) => join::Reset::reset(stream),
            Self::Iroh(stream) => join::Reset::reset(stream),
            Self::Layer3(stream) => join::Reset::reset(stream.get_mut().0),
        }
    }
}

impl Backend {
    async fn relay<S: AsyncRead + AsyncWrite + Unpin>(self, stream: &mut S) -> Result<()> {
        let mut transfer = join::Transfer::new(self);
        match &mut transfer.inner {
            Self::Local(backend) => copy_bidirectional(stream, backend).await?,
            Self::Iroh(backend) => copy_bidirectional(stream, backend).await?,
            Self::Layer3(backend) => copy_bidirectional(stream, backend).await?,
        };
        transfer.finish();
        Ok(())
    }
}

async fn iroh_stream(conn: &Connection, name: &str) -> Result<Backend> {
    let (send, recv) = conn.open_bi().await?;
    let mut stream = io::join(recv, send);
    request(&mut stream, name).await?;
    Ok(Backend::Iroh(stream))
}

impl Peer {
    async fn dial(&self, name: &str) -> Result<Backend> {
        timeout(SETUP, self.open(name)).await?
    }

    async fn open(&self, name: &str) -> Result<Backend> {
        match self {
            Self::Iroh {
                endpoint,
                address,
                alpn,
                connection,
            } => {
                // A crashed peer can leave QUIC looking open until its idle
                // timeout. Reserve part of the setup budget for a fresh path.
                // Only the route is sent here, never application data.
                let mut cached = connection.lock().await;
                if let Some(conn) = cached
                    .as_ref()
                    .filter(|c| c.close_reason().is_none())
                    .cloned()
                {
                    drop(cached);
                    match timeout(SETUP / 2, iroh_stream(&conn, name)).await {
                        Ok(result) if result.is_ok() || conn.close_reason().is_none() => {
                            return result;
                        }
                        _ => {}
                    }
                    cached = connection.lock().await;
                    // Another caller may already have replaced this session.
                    cached.take_if(|c| c.stable_id() == conn.stable_id());
                }

                // Serialize handshakes, not streams. Dropping the cache entry
                // must not close other streams on the old connection.
                if cached.as_ref().is_none_or(|c| c.close_reason().is_some()) {
                    *cached = Some(endpoint.connect(address.clone(), alpn).await?);
                }
                let conn = cached.as_ref().unwrap().clone();
                drop(cached);
                iroh_stream(&conn, name).await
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

#[derive(Default)]
struct Tier {
    peers: Vec<Arc<Peer>>,
    cursor: AtomicUsize,
}

#[derive(Default)]
struct Route {
    local: Option<String>,
    same_site: Tier,
    other_sites: Tier,
    next_replica: AtomicUsize,
}

impl Route {
    async fn local(&self, ctx: &Context) -> Result<Backend> {
        // Peers can request only a local, registered placement. Never relay
        // through a second Host or use stale replicas after a placement change.
        let name = self.local.as_deref().context("not a local Service")?;
        replica(&ctx.targets(name).await, &self.next_replica).await
    }

    async fn nearest(&self, ctx: &Context, name: &str) -> Result<Backend> {
        if self.local.is_some()
            && let Ok(backend) = self.local(ctx).await
        {
            return Ok(backend);
        }
        for tier in [&self.same_site, &self.other_sites] {
            for peer in rotate(&tier.peers, &tier.cursor) {
                if let Ok(backend) = peer.dial(name).await {
                    return Ok(backend);
                }
            }
        }
        bail!("no reachable Host for {name}")
    }
}

enum Target {
    Nearest,
    Local,
    Remote(Arc<Peer>),
}

// Both bridge listeners and authorized laptop streams select the very same
// placement. `workload` is the Service or accessory key, never its Callsign;
// an explicit import has no local workload to match a Service-scoped grant.
struct Call {
    key: Arc<str>,
    scope: Arc<str>,
    workload: Option<Arc<str>>,
    target: Target,
}

struct Directory {
    ctx: Context,
    services: BTreeMap<Arc<str>, Route>,
    calls: BTreeMap<join::Route, Arc<Call>>,
    allowed: BTreeSet<EndpointId>,
    exports: BTreeMap<EndpointId, BTreeSet<String>>,
    slots: Arc<Semaphore>,
}

async fn respond<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    directory: Arc<Directory>,
    foreign: Option<EndpointId>,
) -> Result<()> {
    let mut label = [0u8; MAX_ROUTE];
    let name = timeout(SETUP, read_route(&mut stream, &mut label)).await??;
    let selected = async {
        if let Some(peer) = foreign {
            ensure!(
                directory
                    .exports
                    .get(&peer)
                    .is_some_and(|keys| keys.contains(name)),
                "route not exported to peer"
            );
        }
        let route = directory
            .services
            .get(name)
            .context("unregistered Wire route")?;
        route.local(&directory.ctx).await
    }
    .await;
    drop(directory);
    stream.write_u8(u8::from(selected.is_err())).await?;
    stream.flush().await?;
    selected?.relay(&mut stream).await
}

async fn serve_iroh(endpoint: Endpoint, directory: Arc<Directory>) {
    let gateway = endpoint.id();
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
                    if conn.alpn() == join::ALPN {
                        let _ = laptop::serve(conn, gateway, &directory).await;
                        return;
                    }
                    let id = conn.remote_id();
                    let foreign = if directory.allowed.contains(&id) {
                        None
                    } else if directory.exports.contains_key(&id) {
                        Some(id)
                    } else {
                        conn.close(1u32.into(), b"unauthorized");
                        return;
                    };
                    while let Ok((send, recv)) = conn.accept_bi().await {
                        let Ok(permit) = directory.slots.clone().try_acquire_owned() else { continue; };
                        let directory = directory.clone();
                        tokio::spawn(async move {
                            let _permit = permit;
                            let mut stream = join::Transfer::new(io::join(recv, send));
                            if respond(&mut stream.inner, directory, foreign).await.is_ok() {
                                stream.finish();
                            }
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

// The destination address, not data supplied by the caller, selects the
// placement. An exact Host never falls back, even if another Host is ready.
async fn connect(directory: &Directory, name: &str, target: &Target) -> Result<Backend> {
    let route = &directory.services[name];
    match target {
        Target::Nearest => route.nearest(&directory.ctx, name).await,
        Target::Local => route.local(&directory.ctx).await,
        Target::Remote(peer) => peer.dial(name).await,
    }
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

/// One instance per long-running Switchboard. Reuse unchanged sockets on
/// updates, revoke old accept loops, and leave established TCP streams to
/// drain independently of subsequent Deploys.
#[derive(Default)]
pub struct Switchboard {
    plan: Vec<u8>,
    calls: BTreeMap<Ipv4Addr, Arc<TcpListener>>,
    tunnel: Option<Arc<TcpListener>>,
    endpoint: Option<Endpoint>,
    ingress: BTreeMap<String, BTreeMap<String, Arc<TcpListener>>>,
    workers: JoinSet<()>,
}

impl Switchboard {
    // Only on process termination. Live route changes reuse the endpoint.
    pub(crate) async fn close_iroh(&self) {
        if let Some(endpoint) = &self.endpoint {
            endpoint.close().await;
        }
    }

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

    // Seed the usual endpoint reuse path with a loopback-only identity. No
    // public discovery, relay or port mapping is needed for colocated Hosts.
    #[cfg(test)]
    pub(crate) async fn apply_loopback(
        &mut self,
        ctx: &Context,
        m: &Manifest,
        bridge: Ipv4Addr,
        lookup: &iroh::address_lookup::memory::MemoryLookup,
    ) -> Result<()> {
        use iroh::{
            EndpointAddr,
            endpoint::{NetReportConfig, PortmapperConfig},
        };

        let key = super::wire_key(ctx)?;
        let endpoint = Endpoint::builder(presets::Minimal)
            .secret_key(key.clone())
            .alpns(vec![
                format!("basedef/wire/2/{}", m.base).into_bytes(),
                join::ALPN.to_vec(),
            ])
            .portmapper_config(PortmapperConfig::Disabled)
            .net_report_config(NetReportConfig::minimal())
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")?
            .address_lookup(lookup.clone())
            .bind()
            .await?;
        lookup.add_endpoint_info(
            EndpointAddr::new(endpoint.id()).with_ip_addr(endpoint.bound_sockets()[0]),
        );
        self.endpoint = Some(endpoint);
        let topology = Topology {
            bridge,
            inbound: Ipv4Addr::LOCALHOST,
            destinations: BTreeMap::new(),
        };
        self.apply(ctx, m, topology, key).await
    }

    pub(super) async fn apply(
        &mut self,
        ctx: &Context,
        m: &Manifest,
        mut topology: Topology,
        key: SecretKey,
    ) -> Result<()> {
        let placements = super::entries(m)?;
        let sites: Vec<_> = m
            .hosts
            .iter()
            .map(|(host, config)| (host, &config.site))
            .collect();
        let ingress = m
            .ingress
            .as_ref()
            .filter(|i| i.hosts.contains(&ctx.host))
            .map(|i| &i.routes);
        let plan = serde_json::to_vec(&(
            &m.base,
            &ctx.policy.controllers,
            &m.wire,
            &m.wires,
            &topology,
            &placements,
            sites,
            ingress,
        ))?;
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
        let mut exports = BTreeMap::<EndpointId, BTreeSet<String>>::new();
        let mut foreign = BTreeMap::new();
        let alpn: Arc<[u8]> = format!("basedef/wire/2/{}", m.base).into_bytes().into();
        let id_here = key.public();
        let tls = if m.wire.transport != Transport::Iroh && m.hosts.len() > 1 {
            next.tunnel = Some(bind(self.tunnel.as_ref(), topology.inbound, PEER_PORT).await?);
            Some(tls::Identity::new(&key, &alpn)?)
        } else {
            None
        };
        // One pinned Endpoint, also on single-Host and layer-3 Wires. Adding
        // the join protocol never adds a Host to the iroh peer allowlist.
        let endpoint = match &self.endpoint {
            Some(ep) if ep.id() == id_here && !ep.is_closed() => ep.clone(),
            _ => {
                iroh_config::host(ctx.iroh.as_deref())?
                    .secret_key(key)
                    .alpns(vec![alpn.to_vec(), join::ALPN.to_vec()])
                    .transport_config(join::transport()?)
                    .bind()
                    .await?
            }
        };
        for (scope, network) in &m.wires {
            for (host, peer) in &network.peers {
                let id = peer.key.parse::<EndpointId>()?;
                ensure!(id != id_here, "cannot peer a Base with itself");
                for alias in &peer.exports {
                    let entry = placements
                        .iter()
                        .find(|entry| {
                            entry.scope == scope && entry.alias == alias && entry.workload.is_some()
                        })
                        .context("unknown Wire export")?;
                    if entry.hosts.contains(&ctx.host.as_str()) {
                        exports.entry(id).or_default().insert(entry.key());
                    }
                }
                if !peer.imports.is_empty() {
                    foreign.insert(
                        (scope.as_str(), host.as_str()),
                        Arc::new(Peer::Iroh {
                            endpoint: endpoint.clone(),
                            address: iroh_config::address(ctx.iroh.as_deref(), id),
                            alpn: format!("basedef/wire/2/{}", peer.base).into_bytes().into(),
                            connection: Mutex::new(None),
                        }),
                    );
                }
            }
        }
        for (host, pin) in &m.wire.peers {
            if host == &ctx.host {
                continue;
            }
            let id = pin.parse::<EndpointId>()?;
            allowed.insert(id);
            let peer = match &tls {
                None => Peer::Iroh {
                    endpoint: endpoint.clone(),
                    address: iroh_config::address(ctx.iroh.as_deref(), id),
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
            // A federation endpoint must not bypass the chosen intra-Base transport.
            allowed.clear();
        }
        let records = ctx.wire.directory(&ctx.root, &placements)?;
        ctx.wire.configure(&records).await?;
        let mut services = BTreeMap::new();
        let mut calls = BTreeMap::new();
        let local_site = m.hosts[&ctx.host].site.as_deref();
        let mut proxy_routes = Vec::new();
        for entry in placements {
            let mut route = Route::default();
            let key: Arc<str> = entry.key().into();
            let scope: Arc<str> = entry.scope.into();
            let workload: Option<Arc<str>> = entry.workload.map(Into::into);
            let mut register = |host, target| {
                calls.insert(
                    join::Route {
                        name: entry.address(host),
                        port: entry.port,
                    },
                    Arc::new(Call {
                        key: key.clone(),
                        scope: scope.clone(),
                        workload: workload.clone(),
                        target,
                    }),
                );
            };
            register(None, Target::Nearest);
            for &host in &entry.hosts {
                let target = if let Some(name) = entry.workload {
                    if host == ctx.host {
                        route.local = Some(name.to_owned());
                        Target::Local
                    } else {
                        let peer = peers.get(host).context("unknown Wire Host")?.clone();
                        if local_site.is_some() && m.hosts[host].site.as_deref() == local_site {
                            route.same_site.peers.push(peer.clone());
                        } else {
                            route.other_sites.peers.push(peer.clone());
                        }
                        // Only a configured ingress may need a separate bridge socket.
                        if ingress.is_some_and(|routes| routes.values().any(|s| s == name))
                            && !next.ingress.get(name).is_some_and(|r| r.contains_key(host))
                        {
                            let old = self.ingress.get(name).and_then(|r| r.get(host));
                            let listener = bind(old, topology.bridge, 0).await?;
                            proxy_routes.push((listener.clone(), key.clone(), peer.clone()));
                            next.ingress
                                .entry(name.into())
                                .or_default()
                                .insert(host.into(), listener);
                        }
                        Target::Remote(peer)
                    }
                } else {
                    let peer = foreign[&(entry.scope, host)].clone();
                    route.other_sites.peers.push(peer.clone());
                    Target::Remote(peer)
                };
                register(Some(host), target);
            }
            services.insert(key, route);
        }
        for route in calls.keys() {
            let ip = records[&route.name].0;
            let listener = bind(self.calls.get(&ip), ip, route.port)
                .await
                .with_context(|| format!("listening on Wire {ip}:{}", route.port))?;
            next.calls.insert(ip, listener);
        }
        // Drop the back-reference to our own JoinSet. The shared ready-target
        // registry is retained and queried for every new inbound connection.
        let mut targets = ctx.clone();
        targets.switchboard = Default::default();
        let directory = Arc::new(Directory {
            ctx: targets,
            services,
            calls,
            allowed,
            exports,
            slots: Arc::new(Semaphore::new(4096)),
        });
        self.shutdown().await;
        for (route, call) in &directory.calls {
            let routes = directory.clone();
            let call = call.clone();
            next.workers.spawn(listen(
                next.calls[&records[&route.name].0].clone(),
                directory.slots.clone(),
                move |mut stream| {
                    let routes = routes.clone();
                    let call = call.clone();
                    async move {
                        ensure!(
                            routes
                                .ctx
                                .wire
                                .access
                                .allows(stream.peer_addr()?.ip(), &call.scope)
                                .await,
                            "caller is not a member of this Wire"
                        );
                        let backend = connect(&routes, &call.key, &call.target).await?;
                        drop(routes);
                        backend.relay(&mut stream).await
                    }
                },
            ));
        }
        next.workers
            .spawn(serve_iroh(endpoint.clone(), directory.clone()));
        next.endpoint = Some(endpoint);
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
                        respond(tls, routes, None).await
                    }
                },
            ));
        }
        for (listener, key, peer) in proxy_routes {
            next.workers.spawn(listen(
                listener,
                directory.slots.clone(),
                move |mut stream| {
                    let key = key.clone();
                    let peer = peer.clone();
                    async move { peer.dial(&key).await?.relay(&mut stream).await }
                },
            ));
        }
        *self = next;
        ctx.wire.publish(records).await;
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

    fn smtp_routes(ctx: Context, local: bool, allowed: BTreeSet<EndpointId>) -> Arc<Directory> {
        let route = Route {
            local: local.then(|| "smtp".into()),
            ..Route::default()
        };
        Arc::new(Directory {
            ctx,
            services: [("smtp".into(), route)].into(),
            calls: BTreeMap::new(),
            allowed,
            exports: BTreeMap::new(),
            slots: Arc::new(Semaphore::new(4)),
        })
    }

    #[tokio::test]
    async fn calls_follow_ready_replicas_and_open_streams_drain_after_shutdown() -> Result<()> {
        timeout(SETUP, async {
            let tmp = tempfile::tempdir()?;
            let ctx = crate::agent::test_context(tmp.path())?;
            let routes = smtp_routes(ctx.clone(), true, BTreeSet::new());
            let calls = bind(None, Ipv4Addr::LOCALHOST, 0).await?;
            let addr = calls.local_addr()?;
            let mut board = Switchboard::default();
            board
                .workers
                .spawn(listen(calls, routes.slots.clone(), move |stream| {
                    respond(stream, routes.clone(), None)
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

            let alpn = format!("basedef/wire/2/{}", ctx.base).into_bytes();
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
            let routes = smtp_routes(ctx.clone(), true, [client.id()].into());
            let worker = tokio::spawn(serve_iroh(server.clone(), routes));

            let stranger = endpoint()?.bind().await?;
            let denied = stranger.connect(addr, &alpn).await?;
            let ConnectionError::ApplicationClosed(close) = denied.closed().await else {
                bail!("expected the Wire listener to reject the unpinned peer");
            };
            assert_eq!(close.reason.as_ref(), b"unauthorized");

            let peer = Peer::Iroh {
                endpoint: client,
                address: server.id().into(),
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
            let remote = smtp_routes(ctx, false, BTreeSet::new());
            let (mut inbound, stream) = io::duplex(128);
            let rejected = tokio::spawn(respond(stream, remote.clone(), None));
            inbound.write_all(b"\x04smtp").await?;
            assert_eq!(inbound.read_u8().await?, 1);
            assert!(rejected.await?.is_err());

            let (mut caller, mut stream) = io::duplex(128);
            let target = Target::Remote(Arc::new(peer));
            let backend = connect(&remote, "smtp", &target).await?;
            let relay = tokio::spawn(async move { backend.relay(&mut stream).await });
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
    async fn unchanged_plan_keeps_existing_streams_and_accepts_more_on_the_same_session()
    -> Result<()> {
        timeout(SETUP, async {
            let root = tempfile::tempdir()?;
            let ctx = crate::agent::test_context(root.path())?;
            let replica = TcpListener::bind("127.0.0.1:0").await?;
            let addr = replica.local_addr()?;
            ctx.live.write().await.insert("api".into(), vec![addr.to_string()]);
            let lookup = MemoryLookup::new();
            let client = Endpoint::builder(presets::Minimal)
                .clear_ip_transports()
                .bind_addr("127.0.0.1:0")?
                .address_lookup(lookup.clone())
                .bind()
                .await?;
            let key = super::super::wire_key(&ctx)?;
            let m: Manifest = serde_json::from_value(serde_json::json!({
                "base":ctx.base, "hosts":{"edge":{},"client":{}},
                "wire":{"peers":{"edge":key.public().to_string(),"client":client.id().to_string()}},
                "services":{"api":{"artifact":"api","hosts":["edge"],"callsign":"api","port":addr.port()}}
            }))?;
            let mut board = Switchboard::default();
            board.apply_loopback(&ctx, &m, Ipv4Addr::LOCALHOST, &lookup).await?;
            let alpn = format!("basedef/wire/2/{}", ctx.base);
            let conn = client.connect(key.public(), alpn.as_bytes()).await?;
            let route = format!("api.wire:{}", addr.port());
            let Backend::Iroh(mut first) = iroh_stream(&conn, &route).await? else {
                unreachable!()
            };
            let (mut old, _) = replica.accept().await?;
            let topology = Topology {
                bridge: Ipv4Addr::LOCALHOST,
                inbound: Ipv4Addr::LOCALHOST,
                destinations: BTreeMap::new(),
            };
            board.apply(&ctx, &m, topology, key).await?;
            first.write_all(b"1").await?;
            assert_eq!(old.read_u8().await?, b'1');
            let Backend::Iroh(mut next) = iroh_stream(&conn, &route).await? else {
                unreachable!()
            };
            let (mut new, _) = replica.accept().await?;
            new.write_all(b"2").await?;
            assert_eq!(next.read_u8().await?, b'2');
            client.close().await;
            board.close_iroh().await;
            Ok(())
        })
        .await?
    }

    #[tokio::test]
    async fn a_stalled_session_does_not_block_new_iroh_routes_or_kill_open_streams() -> Result<()> {
        timeout(SETUP, async {
            let tmp = tempfile::tempdir()?;
            let ctx = crate::agent::test_context(tmp.path())?;
            let replica = TcpListener::bind("127.0.0.1:0").await?;
            ctx.live
                .write()
                .await
                .insert("smtp".into(), vec![replica.local_addr()?.to_string()]);
            let alpn = b"basedef/wire/2/recovery";
            let server = Endpoint::builder(presets::Minimal)
                .clear_ip_transports()
                .bind_addr("127.0.0.1:0")?
                .alpns(vec![alpn.to_vec()])
                .bind()
                .await?;
            let addr = EndpointAddr::new(server.id()).with_ip_addr(server.bound_sockets()[0]);
            let client = Endpoint::builder(presets::Minimal)
                .clear_ip_transports()
                .bind_addr("127.0.0.1:0")?
                .address_lookup(MemoryLookup::from_endpoint_info([addr]))
                .bind()
                .await?;
            let (outgoing, incoming) = tokio::join!(client.connect(server.id(), alpn), async {
                server.accept().await.unwrap().await
            });
            // Keep an existing stream active but stop accepting new ones on
            // this connection. Only a fresh handshake can reach the replica.
            let outgoing = outgoing?;
            let incoming = incoming?;
            let (mut writer, _reader) = outgoing.open_bi().await?;
            writer.write_all(b"1").await?;
            let (_reply, mut reader) = incoming.accept_bi().await?;
            assert_eq!(reader.read_u8().await?, b'1');
            let routes = smtp_routes(ctx, true, [client.id()].into());
            let worker = tokio::spawn(serve_iroh(server.clone(), routes));
            let peer = Peer::Iroh {
                endpoint: client.clone(),
                address: server.id().into(),
                alpn: alpn.as_slice().into(),
                connection: Mutex::new(Some(outgoing)),
            };
            let Backend::Iroh(mut new) = peer.dial("smtp").await? else {
                unreachable!()
            };
            let (mut backend, _) = replica.accept().await?;
            new.write_all(b"X").await?;
            assert_eq!(backend.read_u8().await?, b'X');
            writer.write_all(b"2").await?;
            assert_eq!(reader.read_u8().await?, b'2');
            client.close().await;
            server.close().await;
            worker.await?;
            Ok(())
        })
        .await?
    }

    #[tokio::test]
    async fn nearest_prefers_local_then_same_site_and_exact_never_falls_back() -> Result<()> {
        timeout(SETUP, async {
            let tmp = tempfile::tempdir()?;
            let ctx = crate::agent::test_context(tmp.path())?;
            let local = TcpListener::bind("127.0.0.1:0").await?;
            ctx.live
                .write()
                .await
                .insert("smtp".into(), vec![local.local_addr()?.to_string()]);
            let lookup = MemoryLookup::new();
            let client = Endpoint::builder(presets::Minimal)
                .clear_ip_transports()
                .bind_addr("127.0.0.1:0")?
                .address_lookup(lookup.clone())
                .bind()
                .await?;
            let alpn: Arc<[u8]> = b"basedef/wire/2/test".as_slice().into();
            let remote = async |same_site: bool| -> Result<_> {
                let replica = TcpListener::bind("127.0.0.1:0").await?;
                let mut target = ctx.clone();
                target.live = Default::default();
                target
                    .live
                    .write()
                    .await
                    .insert("smtp".into(), vec![replica.local_addr()?.to_string()]);
                let ep = Endpoint::builder(presets::Minimal)
                    .clear_ip_transports()
                    .bind_addr("127.0.0.1:0")?
                    .alpns(vec![alpn.to_vec()])
                    .bind()
                    .await?;
                lookup.add_endpoint_info(
                    EndpointAddr::new(ep.id()).with_ip_addr(ep.bound_sockets()[0]),
                );
                let mut routes = smtp_routes(target.clone(), true, BTreeSet::new());
                let directory = Arc::get_mut(&mut routes).unwrap();
                if same_site {
                    directory.allowed.insert(client.id());
                } else {
                    directory
                        .exports
                        .insert(client.id(), ["smtp".into()].into());
                    directory.services.insert(
                        "forbidden".into(),
                        Route {
                            local: Some("smtp".into()),
                            ..Default::default()
                        },
                    );
                }
                let worker = tokio::spawn(serve_iroh(ep.clone(), routes));
                let peer = Arc::new(Peer::Iroh {
                    endpoint: client.clone(),
                    address: ep.id().into(),
                    alpn: alpn.clone(),
                    connection: Mutex::new(None),
                });
                Ok((replica, target, ep, worker, peer))
            };
            let (near, near_ctx, near_ep, near_worker, peer) = remote(true).await?;
            let (far, _, far_ep, far_worker, foreign) = remote(false).await?;
            let mut origin = smtp_routes(ctx.clone(), true, BTreeSet::new());
            let route = Arc::get_mut(&mut origin)
                .unwrap()
                .services
                .get_mut("smtp")
                .unwrap();
            route.same_site.peers.push(peer.clone());
            route.other_sites.peers.push(foreign.clone());
            let selected = connect(&origin, "smtp", &Target::Nearest).await?;
            local.accept().await?;
            drop(selected);
            ctx.live.write().await.clear();
            assert!(connect(&origin, "smtp", &Target::Local).await.is_err());
            let selected = connect(&origin, "smtp", &Target::Nearest).await?;
            near.accept().await?;
            drop(selected);
            near_ctx.live.write().await.clear();
            assert!(
                connect(&origin, "smtp", &Target::Remote(peer))
                    .await
                    .is_err()
            );
            assert!(foreign.dial("forbidden").await.is_err());
            let selected = connect(&origin, "smtp", &Target::Nearest).await?;
            far.accept().await?;
            drop(selected);
            client.close().await;
            near_ep.close().await;
            far_ep.close().await;
            near_worker.await?;
            far_worker.await?;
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
        let mut label = [0; MAX_ROUTE];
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
        for n in [0, MAX_ROUTE as u8 + 1, 255] {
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
