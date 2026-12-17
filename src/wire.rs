//! A Host's Switchboard owns DNS and pinned streams independently of its agent.
#[cfg(target_os = "linux")]
mod access;
#[cfg(target_os = "linux")]
mod bridge;
mod catalog;
#[cfg(target_os = "linux")]
mod dns;
#[cfg(target_os = "linux")]
mod router;
#[cfg(target_os = "linux")]
mod runtime;
#[cfg(target_os = "linux")]
mod sidecars;
#[cfg(target_os = "linux")]
mod tls;

use std::{
    collections::{BTreeMap, BTreeSet},
    net::{Ipv4Addr, SocketAddr},
};

use anyhow::{Context as _, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use iroh::EndpointId;
#[cfg(target_os = "linux")]
use iroh::SecretKey;
use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
use crate::Context;
use crate::manifest::Manifest;

#[cfg(target_os = "linux")]
pub(crate) use bridge::Bridge;
pub(crate) use catalog::{Network, entries, suffix};
#[cfg(target_os = "linux")]
pub use router::Switchboard;
#[cfg(target_os = "linux")]
pub(crate) use runtime::{attach, members, publish, refresh, serve};

// These are private to the Switchboard's network namespace. Only the
// optional WireGuard listener or Tailscale node has any Host-facing sockets.
pub(crate) const PEER_PORT: u16 = 16421;
#[cfg(target_os = "linux")]
const SOCKS_PORT: u16 = 16422;

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Wire {
    pub transport: Transport,
    // Public keys only. Enrollment fills this map independently of control.
    pub peers: BTreeMap<String, String>,
    pub wireguard: Option<WireGuard>,
    pub tailscale: Option<Tailscale>,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    #[default]
    Iroh,
    #[serde(rename = "wireguard")]
    WireGuard,
    Tailscale,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WireGuard {
    hosts: BTreeMap<String, WgHost>,
    // External WireGuard router with forwarding enabled for the Host /32s.
    hub: Option<Hub>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WgHost {
    address: Ipv4Addr,
    private_key: String,
    public_key: Option<String>,
    endpoint: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Hub {
    public_key: String,
    endpoint: String,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tailscale {
    mode: TailscaleMode,
    auth_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    login_server: Option<String>,
    addresses: BTreeMap<String, Ipv4Addr>,
    port: Option<u16>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum TailscaleMode {
    #[default]
    Userspace,
    Host,
}

fn validate_login_server(server: &str) -> Result<()> {
    let url = reqwest::Url::parse(server).context("invalid Tailscale login_server")?;
    let private = url
        .host_str()
        .and_then(|s| s.parse::<Ipv4Addr>().ok())
        .is_some_and(|ip| ip.is_private() || ip.is_loopback());
    let origin = server.strip_suffix('/').unwrap_or(server);
    ensure!(
        (url.scheme() == "https" || (url.scheme() == "http" && private))
            && url.port() != Some(0)
            && origin == url.origin().ascii_serialization()
            && !origin.contains(['\'', '"']),
        "wire.tailscale.login_server must be an HTTPS origin or a private IPv4 HTTP origin"
    );
    Ok(())
}

fn is_tailnet(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (64..=127).contains(&b)
}

fn key_valid(s: &str) -> bool {
    let mut data = [0; 32];
    matches!(STANDARD.decode_slice(s, &mut data), Ok(32)) && data != [0; 32]
}

fn udp_port(endpoint: &str) -> Result<u16> {
    if let Ok(addr) = endpoint.parse::<SocketAddr>() {
        let ip = addr.ip();
        ensure!(
            !ip.is_unspecified() && !ip.is_loopback() && !ip.is_multicast() && addr.port() != 0,
            "WireGuard needs a reachable UDP endpoint"
        );
        return Ok(addr.port());
    }
    let (host, port) = endpoint
        .rsplit_once(':')
        .context("WireGuard endpoint must be host:port")?;
    ensure!(
        !host.eq_ignore_ascii_case("localhost")
            && host.len() <= 253
            && host.split('.').all(|s| {
                (1..=63).contains(&s.len())
                    && !s.starts_with('-')
                    && !s.ends_with('-')
                    && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            }),
        "invalid WireGuard endpoint hostname"
    );
    let port = port.parse::<u16>().context("invalid WireGuard UDP port")?;
    ensure!(port != 0, "WireGuard UDP port cannot be zero");
    Ok(port)
}

impl WireGuard {
    fn validate(&self) -> Result<()> {
        let mut addresses = BTreeSet::new();
        let mut keys = BTreeSet::new();
        if let Some(hub) = &self.hub {
            udp_port(&hub.endpoint)?;
            ensure!(
                key_valid(&hub.public_key),
                "invalid WireGuard hub public_key"
            );
            keys.insert(&hub.public_key);
        }
        for (host, peer) in &self.hosts {
            ensure!(
                peer.address.is_private() && addresses.insert(peer.address),
                "WireGuard Host {host} needs a unique private IPv4 address"
            );
            if let Some(key) = &peer.public_key {
                ensure!(
                    key_valid(key) && keys.insert(key),
                    "invalid or duplicate WireGuard public_key for {host}"
                );
            }
            match (&self.hub, &peer.endpoint) {
                (None, None) => bail!(
                    "WireGuard requires a reachable UDP endpoint for {host} or an external hub"
                ),
                (None, Some(ep)) => {
                    udp_port(ep)?;
                    ensure!(
                        peer.public_key.is_some(),
                        "missing WireGuard public_key for {host}"
                    );
                }
                (Some(_), Some(_)) => {
                    bail!("WireGuard hub mode does not publish Host UDP endpoints")
                }
                (Some(_), None) => {}
            }
        }
        Ok(())
    }
}

pub(crate) fn tailnet_binding(m: &Manifest, host: &str) -> Option<SocketAddr> {
    let ts = m.wire.tailscale.as_ref()?;
    (m.wire.transport == Transport::Tailscale && ts.mode == TailscaleMode::Host)
        .then(|| SocketAddr::from((ts.addresses[host], ts.port.unwrap_or(PEER_PORT))))
}

fn active(m: &Manifest) -> bool {
    m.workloads()
        .any(|(_, s)| s.callsign.is_some() && s.port.is_some())
        || m.wires.values().any(|scope| !scope.peers.is_empty())
}

pub fn validate(m: &Manifest) -> Result<()> {
    entries(m)?;
    let control: BTreeSet<_> = m
        .hosts
        .values()
        .filter_map(|host| host.endpoint.as_deref())
        .filter_map(|key| key.parse::<EndpointId>().ok())
        .collect();
    let mut pins = BTreeSet::new();
    for (host, key) in &m.wire.peers {
        ensure!(
            m.hosts.contains_key(host),
            "unknown Host {host} in wire.peers"
        );
        let id = key
            .parse::<EndpointId>()
            .with_context(|| format!("invalid Wire identity for {host}"))?;
        ensure!(
            !control.contains(&id),
            "Wire and control keys must be separate for {host}"
        );
        ensure!(
            pins.insert(id),
            "Wire identity for {host} is already pinned to another Host"
        );
    }
    // Even dormant transport settings are persisted with the Manifest.
    if let Some(wg) = &m.wire.wireguard {
        for (host, node) in &wg.hosts {
            crate::secrets::validate_ref(&node.private_key)
                .with_context(|| format!("invalid WireGuard private_key reference for {host}"))?;
        }
    }
    if let Some(key) = m
        .wire
        .tailscale
        .as_ref()
        .and_then(|ts| ts.auth_key.as_deref())
    {
        crate::secrets::validate_ref(key).context("invalid Tailscale auth_key reference")?;
    }
    // Missing pins are allowed at bootstrap; reconcile requires the full set
    // before exposing a single cross-Host route.
    match m.wire.transport {
        Transport::Iroh => (),
        Transport::WireGuard => {
            let wg = m
                .wire
                .wireguard
                .as_ref()
                .context("wireguard needs UDP endpoints or a hub in wire.wireguard")?;
            ensure!(
                wg.hosts.keys().eq(m.hosts.keys()),
                "wire.wireguard.hosts must cover every Host exactly"
            );
            wg.validate()?;
        }
        Transport::Tailscale => {
            let ts = m
                .wire
                .tailscale
                .as_ref()
                .context("missing wire.tailscale")?;
            ensure!(
                ts.port.unwrap_or(PEER_PORT) >= 1024,
                "use an unprivileged Tailscale TCP port"
            );
            let mut ips = BTreeSet::new();
            for (host, &ip) in &ts.addresses {
                ensure!(
                    m.hosts.contains_key(host) && is_tailnet(ip) && ips.insert(ip),
                    "wire.tailscale.addresses needs unique tailnet IPv4 addresses (100.64.0.0/10) for known Hosts"
                );
            }
            match ts.mode {
                TailscaleMode::Host => {
                    ensure!(
                        ts.auth_key.is_none(),
                        "host Tailscale does not use an auth_key"
                    );
                    ensure!(
                        ts.login_server.is_none(),
                        "host Tailscale does not use login_server"
                    );
                    ensure!(
                        ts.addresses.keys().eq(m.hosts.keys()),
                        "host Tailscale needs wire.tailscale.addresses for every Host"
                    );
                }
                TailscaleMode::Userspace => {
                    ensure!(
                        ts.auth_key.is_some(),
                        "userspace Tailscale requires an auth_key secret reference"
                    );
                    if let Some(server) = &ts.login_server {
                        validate_login_server(server)?;
                    }
                }
            }
        }
    }
    Ok(())
}

pub fn secret_refs<'a>(m: &'a Manifest, host: &str) -> Vec<&'a str> {
    if m.hosts.len() < 2 || !active(m) || !m.hosts.contains_key(host) {
        return Vec::new();
    }
    let reference = match m.wire.transport {
        Transport::Iroh => None,
        Transport::WireGuard => m
            .wire
            .wireguard
            .as_ref()
            .and_then(|wg| wg.hosts.get(host))
            .map(|node| node.private_key.as_str()),
        Transport::Tailscale => m
            .wire
            .tailscale
            .as_ref()
            .and_then(|ts| ts.auth_key.as_deref()),
    };
    reference.into_iter().collect()
}

#[cfg(target_os = "linux")]
fn wire_key(ctx: &Context) -> Result<SecretKey> {
    crate::state::private_key(&ctx.root, "wire.key")
}

#[cfg(target_os = "linux")]
pub async fn identity(ctx: &Context) -> Result<String> {
    if ctx.wire.remote.is_some() {
        return runtime::identity(ctx).await;
    }
    Ok(wire_key(ctx)?.public().to_string())
}

#[cfg(target_os = "linux")]
pub async fn reconcile(ctx: &Context, m: &Manifest) -> Result<()> {
    if ctx.wire.remote.is_some() {
        let targets = ctx.live.read().await;
        return runtime::configure(ctx, m, &targets).await;
    }
    validate(m)?;
    ctx.wire.access.refresh().await?;
    apply(ctx, m).await
}

#[cfg(target_os = "linux")]
async fn apply(ctx: &Context, m: &Manifest) -> Result<()> {
    let mut board = ctx.switchboard.lock().await;
    if !active(m) {
        board.shutdown().await;
        ctx.wire.clear().await;
        ctx.wire.access.set_members(BTreeMap::new()).await;
        return sidecars::retire(ctx).await;
    }
    ensure!(m.hosts.contains_key(&ctx.host), "Host not in Base");
    let key = if m.hosts.len() > 1 || m.wires.values().any(|scope| !scope.peers.is_empty()) {
        let key = wire_key(ctx)?;
        if m.hosts.len() > 1 {
            ensure!(
                m.wire.peers.keys().eq(m.hosts.keys()),
                "enroll every Host in wire.peers before activating multi-Host routes"
            );
            ensure!(
                m.wire.peers[&ctx.host].parse::<EndpointId>()? == key.public(),
                "wire.peers does not match this Host's enrolled Wire key"
            );
        }
        Some(key)
    } else {
        None
    };
    let topology = sidecars::apply(ctx, m).await?;
    board.apply(ctx, m, topology, key).await?;
    ctx.wire
        .access
        .set_members(
            m.workloads()
                .filter(|(_, s)| s.hosts.contains(&ctx.host))
                .map(|(name, s)| (name.clone(), s.wires.clone()))
                .collect(),
        )
        .await;
    Ok(())
}

/// The proxy dials local healthy replicas directly; each remote Host gets its
/// own private TCP socket so independent HTTP checks traverse the actual Wire.
#[cfg(target_os = "linux")]
pub async fn backends(ctx: &Context, m: &Manifest, service: &str) -> Result<Vec<String>> {
    let svc = m.workload(service)?;
    if svc.port.is_none() {
        return Ok(Vec::new());
    }
    let mut targets = if svc.hosts.contains(&ctx.host) {
        ctx.targets(service).await
    } else {
        Vec::new()
    };
    if svc.callsign.is_some() && svc.hosts.iter().any(|host| host != &ctx.host) {
        if ctx.wire.remote.is_some() {
            targets.extend(runtime::backends(ctx, service, &svc.hosts).await?);
        } else {
            let board = ctx.switchboard.lock().await;
            for host in svc.hosts.iter().filter(|host| **host != ctx.host) {
                targets.push(board.backend(service, host)?.to_string());
            }
        }
    }
    Ok(targets)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wireguard_requires_public_udp_or_a_hub_and_no_ini_injection() {
        let mut wg: WireGuard =
            serde_yaml_ng::from_str("hosts: {edge: {address: 10.0.0.1, private_key: 'env://WG'}}")
                .unwrap();
        assert!(wg.validate().is_err());
        wg.hub = Some(Hub {
            endpoint: "gw.example.org:51820".into(),
            public_key: STANDARD.encode([1; 32]),
        });
        wg.validate().unwrap();
        let peer = wg.hosts.get_mut("edge").unwrap();
        peer.public_key = Some(STANDARD.encode([2; 32]));
        peer.endpoint = Some("[2001:db8::1]:51820".into());
        assert!(wg.validate().is_err());
        wg.hub = None;
        wg.validate().unwrap();
        for bad in [
            "invalid",
            "0.0.0.0:0",
            "localhost:1000",
            "[::1]:2222",
            "host:65536",
            "a:2\n[Socks5]\nBindAddress=0.0.0.0:80",
        ] {
            assert!(udp_port(bad).is_err());
        }
    }

    #[test]
    fn tailscale_login_server_cannot_inject_flags_or_send_keys_over_public_http() {
        for endpoint in ["https://headscale.example.org", "http://192.168.47.1:8080"] {
            validate_login_server(endpoint).unwrap();
        }
        for endpoint in [
            "http://headscale.example.org",
            "http://8.8.8.8",
            "http:192.168.47.1:8080",
            "https:headscale.example.test",
            "http://192.168.47.1:0",
            "https://headscale.example.test/subdir/..",
            "https://example.org --advertise-exit-node",
            "https://user:password@example.org",
            "https://example.org?auth-key=x",
            "https://example.org/path",
            "file:///etc/hosts",
        ] {
            assert!(validate_login_server(endpoint).is_err(), "{endpoint}");
        }
    }

    #[test]
    fn host_mode_cannot_bind_public_or_other_private_ips() {
        for address in ["100.64.0.1", "100.127.255.255"] {
            assert!(is_tailnet(address.parse().unwrap()));
        }
        for address in [
            "100.63.255.255",
            "100.128.0.0",
            "192.168.0.1",
            "0.0.0.0",
            "8.8.8.8",
        ] {
            assert!(!is_tailnet(address.parse().unwrap()));
        }
    }
}
