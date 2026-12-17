//! An internal Docker bridge reserves its lower half for Switchboard listeners.
//! One virtual address per route keeps equal TCP ports distinct without NAT or
//! running a forwarder container for each workload.

use super::{access::Access, catalog::Entry, dns};
use crate::{docker::Docker, save};
use anyhow::{Context as _, Result, ensure};
use futures_util::TryStreamExt;
use ipnet::Ipv4Net;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    net::Ipv4Addr,
    path::Path,
    sync::{Arc, atomic::AtomicU64},
};
use tokio::{sync::RwLock, task::JoinSet};

type Records = BTreeMap<String, (Ipv4Addr, String)>;

#[derive(Clone)]
pub(crate) struct Bridge {
    pub name: String,
    pub ip: Ipv4Addr,
    pub access: Access,
    // Only the worker holds a remote generation. It never binds Wire sockets.
    pub(super) remote: Option<Arc<AtomicU64>>,
    records: Arc<RwLock<Records>>,
}

impl Default for Bridge {
    fn default() -> Self {
        if cfg!(test) {
            Self::new("test", Ipv4Addr::LOCALHOST)
        } else {
            Self::new("", Ipv4Addr::UNSPECIFIED)
        }
    }
}

impl Bridge {
    pub(super) fn new(prefix: &str, ip: Ipv4Addr) -> Self {
        Self {
            name: format!("{prefix}-wire"),
            ip,
            access: Default::default(),
            remote: None,
            records: Default::default(),
        }
    }

    pub(crate) async fn start(
        docker: &Docker,
        switchboard: &str,
        prefix: &str,
        workers: &mut JoinSet<()>,
    ) -> Result<Self> {
        let info = docker
            .inspect(switchboard)
            .await?
            .context("missing Switchboard container")?;
        let ip = info["NetworkSettings"]["Networks"][format!("{prefix}-wire")]["IPAddress"]
            .as_str()
            .context("missing Wire bridge; run host bootstrap --replace")?
            .parse()?;
        let mut bridge = Self::new(prefix, ip);
        bridge.access = Access::new(
            docker.clone(),
            prefix.strip_prefix("bd-").unwrap().to_owned(),
            bridge.name.clone(),
        );
        bridge.clear().await;
        dns::start(ip, bridge.records.clone(), bridge.access.clone(), workers).await?;
        Ok(bridge)
    }

    pub(super) async fn clear(&self) {
        self.publish(BTreeMap::new()).await;
    }

    pub(super) async fn publish(&self, mut records: Records) {
        for label in ["switchboard.wire", "dns.wire"] {
            records.insert(label.into(), (self.ip, String::new()));
        }
        *self.records.write().await = records;
    }

    /// Allocate by stable workload and placement, never by list position or
    /// current replica IP. A stale DNS cache must not reach a different route.
    pub(super) fn directory(&self, root: &Path, entries: &[Entry<'_>]) -> Result<Records> {
        let path = root.join("wire-addresses.json");
        let mut slots: BTreeMap<String, u32> = if path.try_exists()? {
            serde_json::from_slice(&fs::read(&path)?)?
        } else {
            BTreeMap::new()
        };
        let previous = slots.len();
        let mut allocate = |key: String| -> Result<Ipv4Addr> {
            let next = slots.len() as u32 + 3;
            let offset = *slots.entry(key).or_insert(next);
            ensure!(
                (3..2048).contains(&offset),
                "Wire bridge address pool exhausted"
            );
            Ok(Ipv4Addr::from(u32::from(self.ip) - 2 + offset))
        };
        let mut records = BTreeMap::new();
        for entry in entries {
            for placement in std::iter::once(None).chain(entry.hosts.iter().copied().map(Some)) {
                let address = entry.address(placement);
                let ip = allocate(format!("{}/{address}", entry.workload.unwrap_or("@peer")))?;
                records.insert(address, (ip, entry.scope.to_owned()));
            }
        }
        if previous != slots.len() {
            save(&path, &serde_json::to_vec(&slots)?)?;
        }
        Ok(records)
    }

    /// Change addresses only on the private interface in our container netns.
    pub(super) async fn configure(&self, records: &Records) -> Result<()> {
        use rtnetlink::packet_route::address::AddressAttribute;
        use std::net::IpAddr;
        // Linux already routes the test Hosts' entire 127/8 via loopback.
        #[cfg(test)]
        if self.ip.is_loopback() {
            return Ok(());
        }
        let (connection, handle, _) = rtnetlink::new_connection()?;
        tokio::spawn(connection);
        let index = handle
            .address()
            .get()
            .set_address_filter(self.ip.into())
            .execute()
            .try_next()
            .await?
            .context("Switchboard Wire interface not found")?
            .header
            .index;
        let pool = Ipv4Net::new(self.ip, 21)?;
        let mut missing: BTreeSet<_> = records.values().map(|(ip, _)| *ip).collect();
        let mut addresses = handle
            .address()
            .get()
            .set_link_index_filter(index)
            .set_prefix_length_filter(32)
            .execute();
        while let Some(addr) = addresses.try_next().await? {
            let Some(ip) = addr.attributes.iter().find_map(|a| match a {
                AddressAttribute::Local(IpAddr::V4(ip)) => Some(*ip),
                _ => None,
            }) else {
                continue;
            };
            if ip != self.ip && pool.contains(&ip) && !missing.remove(&ip) {
                handle.address().del(addr).execute().await?;
            }
        }
        for ip in missing {
            handle
                .address()
                .add(index, ip.into(), 32)
                .replace()
                .execute()
                .await
                .with_context(|| format!("assigning private Wire address {ip}"))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{manifest::Manifest, wire::entries};

    #[test]
    fn aliases_survive_reordering_and_never_retarget_cached_addresses() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let bridge = Bridge::new("test", "10.128.0.2".parse()?);
        let mut m: Manifest = serde_yaml_ng::from_str(
            "base: demo\nhosts: {edge: {}, hostxyz: {}}\naccessories:\n  redis: {hosts: [edge, hostxyz], callsign: cache, port: 6379, artifact: redis}\nservices:\n  worker: {hosts: [hostxyz], artifact: worker}",
        )?;
        let first = bridge.directory(dir.path(), &entries(&m)?)?;
        assert!(!first.contains_key("cache"));
        assert!(!first.contains_key("redis.wire"));
        assert!(!first.contains_key("redis.hostxyz.wire"));
        assert_ne!(first["cache.edge.wire"], first["cache.hostxyz.wire"]);
        assert_ne!(first["cache.wire"], first["cache.hostxyz.wire"]);
        assert!(!first.contains_key("worker.hostxyz.wire"));
        m.accessories.get_mut("redis").unwrap().hosts.remove(0);
        m.services.get_mut("worker").unwrap().port = Some(6379);
        let next = bridge.directory(dir.path(), &entries(&m)?)?;
        assert_eq!(first["cache.hostxyz.wire"], next["cache.hostxyz.wire"]);
        assert!(!next.contains_key("cache.edge.wire"));
        assert!(!next.contains_key("worker.wire"));
        assert!(!next.contains_key("worker.hostxyz.wire"));
        assert!(!next.values().any(|ip| *ip == first["cache.edge.wire"]));
        Ok(())
    }
}
