//! Compile only explicitly registered Callsigns and approved imports. The same
//! namespace is checked before a build and again by the receiving agent.

use crate::manifest::{Manifest, label};
use anyhow::{Context as _, Result, bail, ensure};
use iroh::EndpointId;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Network {
    pub peers: BTreeMap<String, ForeignHost>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ForeignHost {
    pub base: String,
    pub key: String,
    #[serde(default)]
    pub imports: BTreeMap<String, u16>,
    #[serde(default)]
    pub exports: Vec<String>,
}

pub fn suffix(scope: &str) -> String {
    if scope == "default" {
        "wire".into()
    } else {
        format!("{scope}.wire")
    }
}

#[derive(Serialize)]
pub(crate) struct Entry<'a> {
    pub scope: &'a str,
    pub alias: &'a str,
    pub port: u16,
    pub hosts: Vec<&'a str>,
    pub workload: Option<&'a str>,
}

impl Entry<'_> {
    pub fn address(&self, host: Option<&str>) -> String {
        let zone = suffix(self.scope);
        match host {
            None => format!("{}.{zone}", self.alias),
            Some(host) => format!("{}.{host}.{zone}", self.alias),
        }
    }

    #[cfg(any(target_os = "linux", test))]
    pub fn key(&self) -> String {
        format!("{}:{}", self.address(None), self.port)
    }
}

pub(crate) fn entries(m: &Manifest) -> Result<Vec<Entry<'_>>> {
    let mut names = BTreeMap::new();
    let mut result = Vec::new();
    let reserved = format!("bd-{}-", m.base);
    let mut claim = |address: String, alias: &str, owner: &str| -> Result<()> {
        ensure!(label(alias), "{owner}: invalid Callsign {alias}");
        ensure!(
            !matches!(alias, "localhost" | "switchboard" | "dns") && !alias.starts_with(&reserved),
            "{owner}: reserved Callsign {alias}"
        );
        if let Some(previous) = names.insert(address.clone(), owner.to_owned()) {
            bail!("Callsign conflict: {address} is claimed by {previous} and {owner}");
        }
        Ok(())
    };
    for (name, svc) in m.workloads() {
        let mut seen = BTreeSet::new();
        ensure!(
            svc.callsign.is_none() || !svc.wires.is_empty(),
            "{name}: Callsign requires a Wire membership"
        );
        for scope in &svc.wires {
            ensure!(
                scope == "default" || m.wires.contains_key(scope),
                "{name}: unknown Wire {scope}"
            );
            ensure!(seen.insert(scope), "{name}: duplicate Wire {scope}");
            let Some(alias) = svc.callsign.as_deref() else {
                continue;
            };
            claim(format!("{alias}.{}", suffix(scope)), alias, name)?;
            let Some(port) = svc.port else { continue };
            let entry = Entry {
                scope,
                alias,
                port,
                workload: Some(name),
                hosts: svc.hosts.iter().map(String::as_str).collect(),
            };
            for host in &entry.hosts {
                claim(entry.address(Some(host)), alias, name)?;
            }
            result.push(entry);
        }
    }

    let internal_keys = m
        .wire
        .peers
        .values()
        .chain(m.hosts.values().filter_map(|h| h.endpoint.as_ref()))
        .filter_map(|key| key.parse::<EndpointId>().ok())
        .collect::<BTreeSet<_>>();
    let mut identities = BTreeMap::new();
    for (scope, network) in &m.wires {
        ensure!(
            label(scope) && scope != "default",
            "invalid or reserved Wire {scope}"
        );
        let mut keys = BTreeSet::new();
        for (host, peer) in &network.peers {
            ensure!(
                label(host) && label(&peer.base) && peer.base != m.base && peer.base.len() <= 50,
                "{scope}: invalid foreign Base or Host {host}"
            );
            ensure!(
                !peer.imports.is_empty() || !peer.exports.is_empty(),
                "{scope}/{host}: specify imports or exports"
            );
            let id: EndpointId = peer
                .key
                .parse()
                .with_context(|| format!("{scope}/{host}: invalid Wire key"))?;
            ensure!(
                !internal_keys.contains(&id) && keys.insert(id),
                "{scope}/{host}: reused Wire or control key"
            );
            if let Some(old) = identities.insert(id, (&peer.base, host)) {
                ensure!(
                    old == (&peer.base, host),
                    "conflicting identity for Wire peer {host}"
                );
            }
            let mut exported = BTreeSet::new();
            for alias in &peer.exports {
                ensure!(
                    exported.insert(alias)
                        && result.iter().any(|entry| entry.workload.is_some()
                            && entry.scope == scope
                            && entry.alias == alias),
                    "{scope}/{host}: export {alias} must name a unique local Callsign with a port on this Wire"
                );
            }
            for (alias, &port) in &peer.imports {
                ensure!(
                    port != 0,
                    "{scope}/{host}: invalid imported port for {alias}"
                );
                let entry = Entry {
                    scope,
                    alias,
                    port,
                    workload: None,
                    hosts: vec![host],
                };
                let owner = format!("{}/{host}", peer.base);
                claim(entry.address(None), alias, &owner)?;
                claim(entry.address(Some(host)), alias, &owner)?;
                result.push(entry);
            }
        }
    }
    ensure!(names.len() <= 2045, "Wire bridge address pool exhausted");
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn federation_rejects_trust_conflicts_and_transitive_exports() {
        let key = iroh::SecretKey::generate().public().to_string();
        let mut config = json!({
            "base":"alpha", "hosts":{"edge":{}},
            "wires":{"asia":{"peers":{"data":{"base":"beta","key":key,"imports":{"db":5432}}}}},
            "services":{"web":{"hosts":["edge"],"artifact":"app","wires":["asia"],"callsign":"api","port":80}}
        });
        let manifest =
            |cfg: &serde_json::Value| serde_json::from_value::<Manifest>(cfg.clone()).unwrap();
        let m = manifest(&config);
        let routes = entries(&m).unwrap();
        assert_eq!(routes[1].address(Some("data")), "db.data.asia.wire");
        assert_eq!(routes[1].key(), "db.asia.wire:5432");
        for (pointer, value, error) in [
            (
                "/services/web/callsign",
                json!("db"),
                "Callsign conflict: db.asia.wire",
            ),
            ("/services/web/wires", json!(["unknown"]), "unknown Wire"),
            (
                "/services/web/wires",
                json!(["asia", "asia"]),
                "duplicate Wire",
            ),
            (
                "/wires/asia/peers/data/key",
                json!("not-a-pin"),
                "invalid Wire key",
            ),
            (
                "/wires/asia/peers/data/imports/db",
                json!(0),
                "invalid imported port",
            ),
        ] {
            let mut invalid = config.clone();
            *invalid.pointer_mut(pointer).unwrap() = value;
            let err = manifest(&invalid).validate().unwrap_err();
            assert!(err.to_string().contains(error), "{err}");
        }
        config["wires"]["asia"]["peers"]["data"]["exports"] = json!(["db"]);
        assert!(
            manifest(&config)
                .validate()
                .unwrap_err()
                .to_string()
                .contains("export db")
        );
        config["wires"]["asia"]["peers"]["data"]["exports"] = json!(["api"]);
        config["wire"] = json!({"peers":{"edge":key}});
        assert!(
            manifest(&config)
                .validate()
                .unwrap_err()
                .to_string()
                .contains("reused Wire")
        );
    }
}
