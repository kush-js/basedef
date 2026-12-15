//! Docker identifies the caller on the Wire bridge. Only the applied manifest
//! grants that workload access to a Wire, for both DNS and new TCP streams.
use crate::docker::Docker;
use anyhow::{Result, ensure};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{Mutex, RwLock},
    time::{Instant, sleep_until},
};

const MISS_INTERVAL: Duration = Duration::from_millis(250);
type Owners = BTreeMap<Ipv4Addr, String>;

#[derive(Clone, Default)]
pub(crate) struct Access(Arc<Inner>);

#[derive(Default)]
struct Inner {
    docker: Option<Docker>,
    base: String,
    network: String,
    filters: String,
    last_scan: Mutex<Option<Instant>>,
    state: RwLock<State>,
}

#[derive(Default)]
struct State {
    owners: Owners,
    members: BTreeMap<String, Vec<String>>,
}

impl State {
    // A known caller outside this Wire must not trigger another Docker lookup.
    fn allows(&self, source: Ipv4Addr, scope: &str) -> Option<bool> {
        let key = self.owners.get(&source)?;
        Some(
            self.members
                .get(key)
                .is_some_and(|wires| wires.iter().any(|w| w == scope)),
        )
    }
}

impl Access {
    pub(crate) fn new(docker: Docker, base: String, network: String) -> Self {
        let filters = json!({
            "label": [format!("basedef.base={base}"), "basedef.component=workload", "basedef.service"],
            "status": ["running"],
        });
        Self(Arc::new(Inner {
            docker: Some(docker),
            base,
            network,
            filters: filters.to_string(),
            ..Default::default()
        }))
    }

    pub(crate) async fn set_members(&self, members: BTreeMap<String, Vec<String>>) {
        self.0.state.write().await.members = members;
    }

    pub(crate) async fn allows(&self, source: IpAddr, scope: &str) -> bool {
        let IpAddr::V4(ip) = source else { return false };
        if let Some(allowed) = self.0.state.read().await.allows(ip, scope) {
            return allowed;
        }
        // A newly started workload can ask for DNS before deploy returns.
        if self.scan(Some(ip)).await.is_err() {
            return false;
        }
        self.0.state.read().await.allows(ip, scope).unwrap_or(false)
    }

    pub(crate) async fn refresh(&self) -> Result<()> {
        self.scan(None).await
    }

    async fn scan(&self, miss: Option<Ipv4Addr>) -> Result<()> {
        let Some(docker) = &self.0.docker else {
            return Ok(());
        };
        let requested = Instant::now();
        let mut last = self.0.last_scan.lock().await;
        if let (Some(ip), Some(start)) = (miss, *last) {
            // Share a scan started after our miss. Delay, rather than reject,
            // a second container starting just after the previous scan began.
            if start >= requested || self.0.state.read().await.owners.contains_key(&ip) {
                return Ok(());
            }
            if start.elapsed() < MISS_INTERVAL {
                sleep_until(start + MISS_INTERVAL).await;
            }
        }
        let started = Instant::now();
        let result = self.list(docker).await;
        let mut state = self.0.state.write().await;
        *last = Some(started);
        // Never retain a previous owner's grants on a failed refresh.
        state.owners.clear();
        state.owners = result?;
        Ok(())
    }

    async fn list(&self, docker: &Docker) -> Result<Owners> {
        let rows = docker
            .request(Method::GET, "/containers/json")
            .query(&[("filters", &self.0.filters)])
            .timeout(Duration::from_secs(2))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        owners(rows, &self.0.base, &self.0.network)
    }

    #[cfg(test)]
    pub(super) async fn set_source(&self, ip: Ipv4Addr, workload: &str) {
        self.0
            .state
            .write()
            .await
            .owners
            .insert(ip, workload.into());
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Container {
    state: String,
    labels: Labels,
    network_settings: Value,
}

#[derive(Deserialize)]
struct Labels {
    #[serde(rename = "basedef.base")]
    base: Option<String>,
    #[serde(rename = "basedef.component")]
    component: Option<String>,
    #[serde(rename = "basedef.service")]
    service: Option<String>,
}

fn owners(rows: Vec<Container>, base: &str, network: &str) -> Result<Owners> {
    let mut owners = Owners::new();
    for row in rows {
        if row.state != "running"
            || row.labels.base.as_deref() != Some(base)
            || row.labels.component.as_deref() != Some("workload")
        {
            continue;
        }
        let Some(key) = row.labels.service.filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(ip) = row.network_settings["Networks"][network]["IPAddress"]
            .as_str()
            .and_then(|s| s.parse().ok())
        else {
            continue;
        };
        ensure!(
            owners.insert(ip, key).is_none(),
            "ambiguous Wire source {ip}"
        );
    }
    Ok(owners)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_running_workloads_on_this_bases_wire_bridge_identify_callers() -> Result<()> {
        let row = json!({
            "State": "running",
            "Labels": {"basedef.base":"app", "basedef.component":"workload", "basedef.service":"job"},
            "NetworkSettings": {"Networks": {
                "bd-app": {"IPAddress":"10.0.0.9"}, "bd-app-wire": {"IPAddress":"10.1.4.9"}
            }}
        });
        let read = |rows| owners(serde_json::from_value(rows)?, "app", "bd-app-wire");
        let mut rows = vec![row.clone()];
        for (field, value) in [
            ("/State", "paused"),
            ("/Labels/basedef.base", "app2"),
            ("/Labels/basedef.component", "agent"),
            ("/Labels/basedef.service", ""),
            ("/NetworkSettings/Networks/bd-app-wire/IPAddress", ""),
        ] {
            let mut invalid = row.clone();
            *invalid.pointer_mut(field).unwrap() = json!(value);
            rows.push(invalid);
        }
        let expected = Owners::from([(Ipv4Addr::new(10, 1, 4, 9), "job".into())]);
        assert_eq!(read(Value::Array(rows))?, expected);
        assert!(read(json!([row, row])).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn grants_follow_the_current_owner_and_exact_membership() {
        let access = Access::default();
        let peer = access.clone();
        let ip = Ipv4Addr::LOCALHOST;
        access.set_source(ip, "worker").await;
        access
            .set_members(BTreeMap::from([
                ("worker".into(), vec!["asia".into(), "africa".into()]),
                ("job".into(), vec!["default".into()]),
                ("isolated".into(), vec![]),
            ]))
            .await;
        assert!(peer.allows(ip.into(), "asia").await);
        assert!(peer.allows(ip.into(), "africa").await);
        assert!(!peer.allows(ip.into(), "default").await);
        access.set_source(ip, "job").await;
        assert!(peer.allows(ip.into(), "default").await);
        assert!(!peer.allows(ip.into(), "asia").await);
        for caller in ["isolated", "unlisted"] {
            access.set_source(ip, caller).await;
            assert!(!peer.allows(ip.into(), "default").await);
        }
    }
}
