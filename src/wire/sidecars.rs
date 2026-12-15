//! Plain Docker companions. No helper receives the agent volume, Docker
//! socket, a TUN device, NET_ADMIN, or a catch-all proxy on the bridge.
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    fs,
    io::ErrorKind,
    net::Ipv4Addr,
    time::Duration,
};

use anyhow::{Context as _, Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::time::{sleep, timeout};

use super::{
    CALL_PORT, PEER_PORT, SOCKS_PORT, Tailscale, TailscaleMode, Transport, WireGuard, key_valid,
    udp_port,
};
use crate::{Context, manifest::Manifest, secrets};

const WG_IMAGE: &str = "ghcr.io/windtf/wireproxy:e00074911d2e8b23bac6b74703fa1a2b522cff2b";
const TS_IMAGE: &str = "tailscale/tailscale:v1.106.5";
const OWNER: &str = "basedef.wire";
const SPEC: &str = "basedef.wire.spec";

#[derive(Serialize)]
pub(super) enum Destination {
    Tcp(String),
    Socks { host: String, port: u16 },
}

#[derive(Serialize)]
pub(super) struct Topology {
    pub bridge: Ipv4Addr,
    pub inbound: Ipv4Addr,
    pub destinations: BTreeMap<String, Destination>,
}

fn managed(ctx: &Context, current: &Value) -> bool {
    current["Config"]["Labels"][OWNER].as_str() == Some(ctx.prefix.as_str())
}

fn inventory(ctx: &Context) -> Result<BTreeSet<String>> {
    match fs::read(ctx.root.join("wire-helpers.json")) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(e) => Err(e.into()),
    }
}

fn save_names(ctx: &Context, names: &BTreeSet<String>) -> Result<()> {
    crate::save(
        &ctx.root.join("wire-helpers.json"),
        &serde_json::to_vec(names)?,
    )
}

async fn cleanup(ctx: &Context, old: &BTreeSet<String>, desired: &BTreeSet<String>) -> Result<()> {
    for stale in old.difference(desired) {
        if let Some(container) = ctx.docker.inspect(stale).await?
            && managed(ctx, &container)
        {
            ctx.docker
                .remove(container["Id"].as_str().context("missing Wire helper ID")?)
                .await?;
        }
    }
    if old != desired {
        save_names(ctx, desired)?;
    }
    Ok(())
}

pub(super) async fn retire(ctx: &Context) -> Result<()> {
    cleanup(ctx, &inventory(ctx)?, &BTreeSet::new()).await
}

// Config and uploaded credentials change together. Record only a digest,
// never the key itself, in docker inspect. Re-stage interrupted creations.
async fn ensure_helper(
    ctx: &Context,
    name: &str,
    mut spec: Value,
    files: &[(&str, &[u8])],
) -> Result<bool> {
    spec["HostConfig"]["RestartPolicy"] = json!({"Name":"unless-stopped"});
    spec["HostConfig"]["CapDrop"] = json!(["ALL"]);
    spec["HostConfig"]["SecurityOpt"] = json!(["no-new-privileges"]);
    let mut hash = Sha256::new();
    hash.update(serde_json::to_vec(&spec)?);
    for (path, data) in files {
        hash.update(path);
        hash.update(Sha256::digest(data));
    }
    let digest = hex::encode(hash.finalize());
    let mut labels = ctx.labels("wire");
    labels[OWNER] = json!(ctx.prefix);
    labels[SPEC] = json!(digest);
    spec["Labels"] = labels;

    if let Some(old) = ctx.docker.inspect(name).await? {
        ensure!(
            managed(ctx, &old),
            "refusing to replace unrelated container {name}"
        );
        let id = old["Id"].as_str().context("missing Wire helper ID")?;
        if old["Config"]["Labels"][SPEC] == digest && old["State"]["Status"] != "created" {
            if old["State"]["Running"] == true && old["State"]["Restarting"] != true {
                return Ok(false);
            }
            ctx.docker.start(id).await?;
            return Ok(true);
        }
        ctx.docker.remove(id).await?;
    }
    let id = ctx.docker.create(name, spec).await?;
    for (path, data) in files {
        ctx.docker.put(&id, path, data, 0o600).await?;
    }
    ctx.docker.start(&id).await?;
    Ok(true)
}

fn forwarder(image: &str, network: &str, listen: String, target: String) -> Value {
    json!({
        "Image": image,
        "Cmd": ["/basedef", "wire-forward", listen, target],
        "User": "65534:65534",
        "Env": ["TOKIO_WORKER_THREADS=1"],
        "HostConfig": {"NetworkMode": network, "ReadonlyRootfs": true, "PidsLimit": 32}
    })
}

fn callsign(image: &str, network: &str, agent: &str, name: &str, alias: &str, port: u16) -> Value {
    let mut spec = forwarder(
        image,
        network,
        format!("0.0.0.0:{port}"),
        format!("{agent}:{CALL_PORT}/{name}"),
    );
    // This sysctl is private to this unprivileged, single-Service netns.
    if port < 1024 {
        spec["HostConfig"]["Sysctls"] = json!({"net.ipv4.ip_unprivileged_port_start":"0"});
    }
    spec["NetworkingConfig"] = json!({"EndpointsConfig": {
        (network): {"Aliases": [alias, format!("{alias}.wire")]}
    }});
    spec
}

pub(super) async fn apply(ctx: &Context, m: &Manifest) -> Result<Topology> {
    let agent = ctx
        .docker
        .inspect(&ctx.agent)
        .await?
        .context("Wire requires a running agent")?;
    let image = agent["Image"].as_str().context("missing agent image ID")?;
    let bridge = agent["NetworkSettings"]["Networks"][&ctx.network]["IPAddress"]
        .as_str()
        .context("agent not on the Base bridge")?
        .parse::<Ipv4Addr>()?;
    ensure!(
        !bridge.is_unspecified(),
        "agent missing Base bridge address"
    );
    let mut topology = Topology {
        bridge,
        inbound: bridge,
        destinations: BTreeMap::new(),
    };
    let service_container = |name: &str| ctx.component(&format!("call-{name}"));
    let mut desired: BTreeSet<_> = m
        .workloads()
        .filter(|(_, svc)| svc.port.is_some())
        .map(|(name, _)| service_container(name))
        .collect();
    let transport = ctx.component("wire-transport");
    if m.hosts.len() > 1 && m.wire.transport != Transport::Iroh {
        desired.insert(transport.clone());
    }
    // Track new names before creating anything, even if setup is interrupted.
    let old = inventory(ctx)?;
    if !desired.is_subset(&old) {
        save_names(ctx, &old.union(&desired).cloned().collect())?;
    }
    if desired.contains(&transport) {
        match m.wire.transport {
            Transport::WireGuard => wireguard(ctx, m, &transport, &mut topology).await?,
            Transport::Tailscale => tailscale(ctx, m, &agent, &transport, &mut topology).await?,
            Transport::Iroh => unreachable!(),
        }
    }
    for (name, svc) in m.workloads() {
        if let Some(port) = svc.port {
            let spec = callsign(
                image,
                &ctx.network,
                &ctx.agent,
                name,
                svc.callsign(name),
                port,
            );
            ensure_helper(ctx, &service_container(name), spec, &[]).await?;
        }
    }
    cleanup(ctx, &old, &desired).await?;
    Ok(topology)
}

// Only direct mesh explicitly publishes UDP. With a hub, the /32 routes
// travel over outbound-only, persistent WireGuard associations.
fn wg_config(
    wg: &WireGuard,
    local: &str,
    private_key: &str,
    name: &str,
    topo: &mut Topology,
) -> Result<String> {
    ensure!(key_valid(private_key), "invalid WireGuard private key");
    let node = &wg.hosts[local];
    let mut conf = format!(
        "[Interface]\nAddress = {}/32\nPrivateKey = {private_key}\n",
        node.address
    );
    let peers = wg.hosts.iter().filter(|(host, _)| host.as_str() != local);
    if let Some(hub) = &wg.hub {
        let routes = peers
            .clone()
            .map(|(_, peer)| format!("{}/32", peer.address))
            .collect::<Vec<_>>()
            .join(", ");
        writeln!(
            conf,
            "\n[Peer]\nPublicKey = {}\nEndpoint = {}\nAllowedIPs = {routes}\nPersistentKeepalive = 25",
            hub.public_key, hub.endpoint
        )?;
    } else {
        writeln!(conf, "ListenPort = 51820")?;
        for (_, peer) in peers.clone() {
            writeln!(
                conf,
                "\n[Peer]\nPublicKey = {}\nEndpoint = {}\nAllowedIPs = {}/32\nPersistentKeepalive = 25",
                peer.public_key.as_deref().context("missing peer key")?,
                peer.endpoint.as_deref().context("missing UDP endpoint")?,
                peer.address
            )?;
        }
    }
    writeln!(
        conf,
        "\n[TCPServerTunnel]\nListenPort = {PEER_PORT}\nTarget = {}:{PEER_PORT}",
        topo.bridge
    )?;
    for (i, (host, peer)) in peers.enumerate() {
        let port = u16::try_from(20000 + i).context("too many WireGuard peers")?;
        writeln!(
            conf,
            "\n[TCPClientTunnel]\nBindAddress = 0.0.0.0:{port}\nTarget = {}:{PEER_PORT}",
            peer.address
        )?;
        topo.destinations
            .insert(host.clone(), Destination::Tcp(format!("{name}:{port}")));
    }
    Ok(conf)
}

async fn wireguard(ctx: &Context, m: &Manifest, name: &str, topo: &mut Topology) -> Result<()> {
    let wg = m
        .wire
        .wireguard
        .as_ref()
        .context("missing wire.wireguard")?;
    let node = &wg.hosts[&ctx.host];
    let secret = secrets::resolve(ctx, m, &node.private_key).await?;
    let conf = wg_config(wg, &ctx.host, secret.trim(), name, topo)?;
    // Override the image's anonymous config volume. The key lives only in
    // this helper's 0600 file, removed together with its writable layer.
    let mut spec = json!({
        "Image": WG_IMAGE, "User": "0:0", "Cmd": ["--config", "/wireproxy.conf", "--silent"],
        "HostConfig": {"NetworkMode":ctx.network,"Tmpfs":{"/etc/wireproxy":"noexec,nosuid,nodev"}}
    });
    if let Some(ep) = &node.endpoint {
        let port = udp_port(ep)?;
        spec["ExposedPorts"] = json!({"51820/udp":{}});
        spec["HostConfig"]["PortBindings"] = json!({"51820/udp":[{"HostPort":port.to_string()}]});
    }
    ctx.docker.image(WG_IMAGE).await?;
    if ensure_helper(ctx, name, spec, &[("/wireproxy.conf", conf.as_bytes())]).await? {
        check_started(ctx, name)
            .await
            .context("WireGuard tunnel did not start; verify keys and UDP endpoints")?;
    }
    Ok(())
}

fn ts_hostname(base: &str, host: &str) -> String {
    let mut name = format!("bd-{base}-{host}");
    if name.len() > 63 {
        let suffix = hex::encode(&Sha256::digest(name.as_bytes())[..8]);
        name.truncate(46);
        name.push('-');
        name.push_str(&suffix);
    }
    name
}

async fn check_started(ctx: &Context, name: &str) -> Result<()> {
    // Docker returns from start before exec/bind failures are observable.
    sleep(Duration::from_millis(250)).await;
    let info = ctx
        .docker
        .inspect(name)
        .await?
        .context("missing Wire transport")?;
    ensure!(
        info["State"]["Running"] == true && info["State"]["Restarting"] != true,
        "Wire transport {name} exited during startup"
    );
    Ok(())
}

async fn tailscale(
    ctx: &Context,
    m: &Manifest,
    agent: &Value,
    name: &str,
    topo: &mut Topology,
) -> Result<()> {
    let ts = m
        .wire
        .tailscale
        .as_ref()
        .context("missing wire.tailscale")?;
    let port = ts.port.unwrap_or(PEER_PORT);
    match ts.mode {
        TailscaleMode::Host => {
            // Only this tiny bind-only forwarder joins the Host network. It
            // has neither Docker access nor a mount of the tailscaled socket.
            let ip = ts.addresses[&ctx.host];
            let image = agent["Image"].as_str().context("missing agent image")?;
            let spec = forwarder(
                image,
                "host",
                format!("{ip}:{port}"),
                format!("{}:{PEER_PORT}", topo.bridge),
            );
            if ensure_helper(ctx, name, spec, &[]).await? {
                check_started(ctx, name).await.context("host Tailscale requires a live tailscale0 with the configured address and an unused port")?;
            }
        }
        TailscaleMode::Userspace => {
            topo.inbound = Ipv4Addr::LOCALHOST;
            userspace(ctx, m, ts, agent, name, port).await?;
        }
    }
    for host in m.hosts.keys().filter(|host| **host != ctx.host) {
        let dest = match ts.mode {
            TailscaleMode::Host => Destination::Tcp(format!("{}:{port}", ts.addresses[host])),
            TailscaleMode::Userspace => Destination::Socks {
                host: ts
                    .addresses
                    .get(host)
                    .map(ToString::to_string)
                    .unwrap_or_else(|| ts_hostname(&m.base, host)),
                port,
            },
        };
        topo.destinations.insert(host.clone(), dest);
    }
    Ok(())
}

async fn userspace(
    ctx: &Context,
    m: &Manifest,
    ts: &Tailscale,
    agent: &Value,
    name: &str,
    port: u16,
) -> Result<()> {
    let secret = secrets::resolve(
        ctx,
        m,
        ts.auth_key
            .as_deref()
            .context("missing Tailscale auth_key")?,
    )
    .await?;
    ensure!(!secret.trim().is_empty(), "empty Tailscale auth_key");
    let id = agent["Id"].as_str().context("missing agent ID")?;
    let serve = serde_json::to_vec(&json!({"TCP":{
        (port.to_string()): {"TCPForward": format!("127.0.0.1:{PEER_PORT}")}
    }}))?;
    let state = ctx.component("tailscale-state");
    // An agent restart can change its namespace even when the ID is intact.
    let generation = agent["State"]["StartedAt"]
        .as_str()
        .context("missing agent start time")?;
    let spec = json!({
        "Image": TS_IMAGE,
        "Env": ["TS_USERSPACE=true", "TS_AUTH_ONCE=true", "TS_AUTHKEY=file:/ts-auth", "TS_STATE_DIR=/var/lib/tailscale",
            "TS_SERVE_CONFIG=/ts-serve.json", "TS_ENABLE_HEALTH_CHECK=true", "TS_LOCAL_ADDR_PORT=127.0.0.1:16423",
            format!("TS_SOCKS5_SERVER=127.0.0.1:{SOCKS_PORT}"), format!("TS_HOSTNAME={}", ts_hostname(&m.base, &ctx.host)),
            format!("BASEDEF_NETNS={generation}")],
        "HostConfig": {"NetworkMode":format!("container:{id}"), "Binds":[format!("{state}:/var/lib/tailscale")]}
    });
    ctx.docker.image(TS_IMAGE).await?;
    ensure_helper(
        ctx,
        name,
        spec,
        &[
            ("/ts-auth", secret.trim().as_bytes()),
            ("/ts-serve.json", &serve),
        ],
    )
    .await?;
    let client = reqwest::Client::builder().no_proxy().build()?;
    timeout(Duration::from_secs(35), async {
        loop {
            if client.get("http://127.0.0.1:16423/readyz").send().await.is_ok_and(|r| r.status().is_success()) {
                break;
            }
            sleep(Duration::from_millis(250)).await;
        }
    }).await.context("Tailscale did not become ready; check authorization, Serve permissions and tailnet connectivity")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    #[test]
    fn callsign_aliases_keep_colliding_ports_private() {
        let a = callsign("sha256:abc", "base-net", "agent", "payments", "api", 80);
        let b = callsign("sha256:abc", "base-net", "agent", "assets", "cdn", 80);
        assert_eq!(
            a["NetworkingConfig"]["EndpointsConfig"]["base-net"]["Aliases"],
            json!(["api", "api.wire"])
        );
        assert_ne!(a["Cmd"][3], b["Cmd"][3]);
        assert_eq!(a["Cmd"][2], "0.0.0.0:80");
        assert!(a["HostConfig"].get("PortBindings").is_none());
        assert!(a["HostConfig"].get("Binds").is_none());
    }

    #[test]
    fn hub_only_routes_other_hosts_and_cannot_proxy_arbitrary_ips() {
        let wg: WireGuard = serde_json::from_value(json!({
            "hub":{"endpoint":"hub.example.org:51820", "public_key":STANDARD.encode([8;32])},
            "hosts":{
                "a":{"address":"10.0.0.1", "private_key":"env://WG"},
                "b":{"address":"10.0.0.2", "private_key":"env://WG"},
                "c":{"address":"10.0.0.3", "private_key":"env://WG"}
            }
        }))
        .unwrap();
        let mut topo = Topology {
            bridge: Ipv4Addr::LOCALHOST,
            inbound: Ipv4Addr::LOCALHOST,
            destinations: BTreeMap::new(),
        };
        let conf = wg_config(&wg, "a", &STANDARD.encode([1; 32]), "wg", &mut topo).unwrap();
        assert!(conf.contains("AllowedIPs = 10.0.0.2/32, 10.0.0.3/32\n"));
        assert!(!conf.contains("ListenPort = 51820"));
        assert!(!conf.contains("[Socks5]"));
        assert!(conf.contains("Target = 10.0.0.3:16421"));
        assert!(!topo.destinations.contains_key("a"));
    }
}
