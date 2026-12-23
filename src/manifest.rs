//! Desired state, destination overlays, and validation before any Host changes.

pub(crate) mod address;
pub(crate) mod ingress;
pub(crate) mod tls;

use crate::{control, secrets, wire};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_yaml_ng::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub base: String,
    #[serde(default)]
    pub sites: BTreeMap<String, Site>,
    pub hosts: BTreeMap<String, Host>,
    #[serde(default)]
    pub services: BTreeMap<String, Service>,
    #[serde(default)]
    pub accessories: BTreeMap<String, Service>,
    #[serde(default)]
    pub control: Control,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) iroh: Option<std::sync::Arc<crate::iroh_config::PrivateIroh>>,
    #[serde(default)]
    pub wire: wire::Wire,
    #[serde(default)]
    pub wires: BTreeMap<String, wire::Network>,
    pub ingress: Option<ingress::Ingress>,
    #[serde(default)]
    pub secrets: secrets::Secrets,
    pub registry: Option<Registry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<crate::output::Output>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logging: Option<Logging>,
    #[serde(default)]
    pub env: Env,
    #[serde(default)]
    pub boot: Boot,
    #[serde(default)]
    pub aliases: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Site {
    pub provider: Option<String>,
    pub region: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Host {
    pub site: Option<String>,
    pub address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_ips: Option<Vec<address::PublicIp>>,
    pub endpoint: Option<String>,
    pub tags: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Control {
    pub transport: Option<Transport>,
    pub policy: control::Policy,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Iroh,
    Ssh,
    Local,
    Tailscale,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registry {
    pub server: String,
    pub username: String,
    pub password: String,
}

impl Registry {
    pub fn applies(&self, artifact: &str) -> bool {
        artifact
            .split_once('/')
            .is_some_and(|(domain, _)| domain == self.server)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub hosts: Vec<String>,
    pub callsign: Option<String>,
    #[serde(default = "default_wires")]
    pub wires: Vec<String>,
    pub artifact: String,
    pub port: Option<u16>,
    #[serde(default = "one")]
    pub replicas: u16,
    pub health: Option<Health>,
    #[serde(default)]
    pub env: Env,
    #[serde(default)]
    pub cmd: Vec<String>,
    #[serde(default)]
    pub volumes: Vec<String>,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub builder: Builder,
    pub cpus: Option<f64>,
    pub memory: Option<i64>,
    pub logging: Option<Logging>,
    pub user: Option<String>,
}
fn default_wires() -> Vec<String> {
    vec!["default".into()]
}

fn one() -> u16 {
    1
}

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Env {
    pub clear: BTreeMap<String, String>,
    #[serde(deserialize_with = "secrets::dotenv::bindings")]
    pub secret: BTreeMap<String, String>,
    pub files: BTreeMap<String, String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Logging {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    #[serde(default)]
    pub options: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub otel: Option<crate::otel::Otel>,
}

impl Logging {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.driver.is_some() || self.options.is_empty(),
            "logging.options requires a Docker logging.driver"
        );
        if let Some(driver) = &self.driver {
            ensure!(!driver.trim().is_empty(), "logging.driver cannot be empty");
            ensure!(
                driver != "none" || self.otel.is_none(),
                "logging.otel requires readable Docker logs; driver none disables them"
            );
        }
        if let Some(otel) = &self.otel {
            otel.validate(false)?;
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Builder {
    pub context: Option<String>,
    pub dockerfile: Option<String>,
    pub platforms: Vec<String>,
    pub args: BTreeMap<String, String>,
    pub target: Option<String>,
    pub remote: Option<String>,
    pub cache_from: Option<String>,
    pub cache_to: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnFailure {
    Restart,
    Rollback,
    None,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Health {
    pub path: Option<String>,
    pub timeout: u64,
    pub interval: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_failure: Option<OnFailure>,
}
impl Default for Health {
    fn default() -> Self {
        Self {
            path: None,
            timeout: 60,
            interval: 1,
            on_failure: None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Boot {
    pub limit: usize,
    pub wait: u64,
    pub drain: u64,
    pub stop_timeout: u64,
    pub retain: usize,
}
impl Default for Boot {
    fn default() -> Self {
        Self {
            limit: 1,
            wait: 0,
            drain: 5,
            stop_timeout: 10,
            retain: 3,
        }
    }
}

pub fn label(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 63
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn overlay(base: &mut Value, updates: Value) {
    match (base, updates) {
        (Value::Mapping(dst), Value::Mapping(src)) => {
            for (key, val) in src {
                overlay(dst.entry(key).or_insert(Value::Null), val);
            }
        }
        (base, updates) => *base = updates,
    }
}

fn yaml(path: &Path) -> Result<Value> {
    let mut v: Value = serde_yaml_ng::from_slice(
        &fs::read(path).with_context(|| format!("read {}", path.display()))?,
    )
    .with_context(|| format!("parse {}", path.display()))?;
    v.apply_merge()?;
    if let Some(obj) = v.as_mapping_mut() {
        obj.retain(|key, _| !key.as_str().is_some_and(|k| k.starts_with("x-")));
    }
    Ok(v)
}

impl Manifest {
    pub fn load(path: &Path, destination: Option<&str>) -> Result<Self> {
        let mut source = yaml(path)?;
        if let Some(dest) = destination {
            ensure!(label(dest), "invalid destination {dest}");
            let extension = path.extension().and_then(|s| s.to_str()).unwrap_or("yml");
            overlay(
                &mut source,
                yaml(&path.with_extension(format!("{dest}.{extension}")))?,
            );
        }
        Ok(serde_yaml_ng::from_value(source)?)
    }
    pub fn workloads(&self) -> impl Iterator<Item = (&String, &Service)> {
        self.services.iter().chain(&self.accessories)
    }

    // A workload block replaces the default, including an explicit opt-out ({}).
    pub(crate) fn logging_for<'a>(&'a self, name: &str, svc: &'a Service) -> Option<&'a Logging> {
        svc.logging.as_ref().or_else(|| {
            self.logging
                .as_ref()
                .filter(|_| self.services.contains_key(name))
        })
    }

    pub fn workload(&self, name: &str) -> Result<&Service> {
        self.services
            .get(name)
            .or_else(|| self.accessories.get(name))
            .with_context(|| format!("unknown Service or accessory {name}"))
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            label(&self.base) && self.base.len() <= 50,
            "base must be a lowercase DNS label up to 50 characters"
        );
        ensure!(!self.hosts.is_empty(), "Base needs at least one Host");
        ensure!(
            self.boot.limit > 0 && self.boot.retain > 0,
            "boot.limit and boot.retain must be positive"
        );
        for (name, host) in &self.hosts {
            ensure!(label(name), "invalid Host name {name}");
            if let Some(site) = &host.site {
                ensure!(self.sites.contains_key(site), "{name}: unknown Site {site}");
            }
            if let Some(address) = &host.address {
                ensure!(
                    !address.starts_with('-')
                        && !address.is_empty()
                        && !address.contains(char::is_whitespace),
                    "invalid address for {name}"
                );
            }
            address::validate(host.public_ips.as_deref())
                .with_context(|| format!("{name}: invalid public_ips"))?;
            if let Some(endpoint) = &host.endpoint {
                ensure!(
                    endpoint.parse::<iroh::EndpointId>().is_ok(),
                    "invalid iroh endpoint for {name}"
                );
            }
        }
        let mut names = BTreeSet::new();
        self.env.validate()?;
        if let Some(output) = &self.output {
            output.validate()?;
        }
        if let Some(logging) = &self.logging {
            logging.validate()?;
        }
        for (name, svc) in self.workloads() {
            if let Some(logging) = &svc.logging {
                logging
                    .validate()
                    .with_context(|| format!("{name}: invalid logging"))?;
            }
            ensure!(
                label(name) && names.insert(name),
                "invalid or duplicate Service name {name}"
            );
            ensure!(
                !svc.hosts.is_empty()
                    && svc.hosts.iter().collect::<BTreeSet<_>>().len() == svc.hosts.len(),
                "{name}: expected unique, nonempty hosts"
            );
            for host in &svc.hosts {
                ensure!(self.hosts.contains_key(host), "{name}: unknown Host {host}");
            }
            ensure!(
                svc.replicas > 0 && svc.port != Some(0),
                "{name}: replicas and port must be positive"
            );
            ensure!(
                !self.accessories.contains_key(name) || svc.replicas == 1,
                "{name}: accessories must have one replica per Host"
            );
            ensure!(
                !svc.artifact.is_empty()
                    && !svc.artifact.starts_with('-')
                    && svc
                        .artifact
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-_/:@".contains(&b)),
                "{name}: invalid Artifact"
            );
            ensure!(
                svc.cpus.is_none_or(|n| n > 0.0 && n.is_finite())
                    && svc.memory.is_none_or(|n| n > 0),
                "{name}: invalid resource limit"
            );
            ensure!(
                svc.labels.keys().all(|k| !k.starts_with("basedef.")),
                "{name}: basedef.* labels are reserved"
            );
            if let Some(health) = &svc.health {
                ensure!(
                    health.timeout > 0 && health.interval > 0,
                    "{name}: health timers must be positive"
                );
                ensure!(
                    !self.accessories.contains_key(name)
                        || matches!(health.on_failure, None | Some(OnFailure::None)),
                    "{name}: accessories support only health.on_failure: none"
                );
                if let Some(path) = &health.path {
                    ensure!(
                        svc.port.is_some()
                            && path.starts_with('/')
                            && path.bytes().all(|c| c.is_ascii_graphic()),
                        "{name}: HTTP health requires port and an absolute path"
                    );
                }
            }
            svc.env.validate()?;
            ensure!(
                !svc.env
                    .clear
                    .keys()
                    .any(|key| self.env.secret.contains_key(key))
                    && !svc
                        .env
                        .secret
                        .keys()
                        .any(|key| self.env.clear.contains_key(key)),
                "{name}: conflicting clear and secret environment"
            );
        }
        if let Some(r) = &self.registry {
            ensure!(
                !r.server.is_empty()
                    && !r.server.contains('/')
                    && !r.server.starts_with('-')
                    && !r.server.contains(char::is_whitespace),
                "registry.server must be a hostname with optional port"
            );
        }
        self.control.policy.validate()?;
        if let Some(private) = &self.iroh {
            private.validate()?;
        }
        for grant in &self.control.policy.controllers {
            if let Some(name) = &grant.wire {
                ensure!(
                    name == "default" || self.wires.contains_key(name),
                    "controller grant names unknown Wire {name}"
                );
            }
        }
        secrets::validate(self)?;
        wire::validate(self)?;
        ingress::validate(self)
    }
}

impl Env {
    fn validate(&self) -> Result<()> {
        for key in self
            .clear
            .keys()
            .chain(self.secret.keys())
            .chain(self.files.keys())
        {
            ensure!(
                !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
                "invalid environment or file key {key}"
            );
        }
        ensure!(
            self.clear.keys().all(|key| !self.secret.contains_key(key)),
            "same key listed in clear and secret environment"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlay_replaces_host_list_but_keeps_unrelated_settings() {
        let mut value = serde_yaml_ng::from_str("api: {hosts: [a, b], port: 1234}").unwrap();
        overlay(
            &mut value,
            serde_yaml_ng::from_str("api: {hosts: [c]}").unwrap(),
        );
        assert_eq!(
            value,
            serde_yaml_ng::from_str::<Value>("api: {hosts: [c], port: 1234}").unwrap()
        );
    }
    #[test]
    fn accessories_can_be_probed_but_not_automatically_replaced() {
        for policy in ["none", "restart", "rollback"] {
            let m: Manifest = serde_yaml_ng::from_str(&format!(
                "base: app\nhosts: {{edge: {{}}}}\naccessories:\n  db:\n    hosts: [edge]\n    artifact: postgres:16\n    port: 5432\n    health: {{on_failure: {policy}}}"
            )).unwrap();
            if policy == "none" {
                m.validate().unwrap();
            } else {
                assert!(
                    m.validate()
                        .unwrap_err()
                        .to_string()
                        .contains("accessories support only")
                );
            }
        }
    }

    #[test]
    fn rejects_ambiguous_or_unknown_routes() {
        for service in [
            "{artifact: api, hosts: [missing]}",
            "{artifact: api, hosts: [here], callsign: switchboard}",
            "{artifact: api, hosts: [here], port: 0}",
        ] {
            let m:Manifest=serde_yaml_ng::from_str(&format!("base: app\nhosts: {{here: {{}}}}\nservices: {{api: {service}}}\naccessories: {{db: {{artifact: redis, hosts: [here]}}}}" )).unwrap();
            assert!(m.validate().is_err());
        }
    }
}
