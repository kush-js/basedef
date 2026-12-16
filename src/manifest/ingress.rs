//! Validate public Service routing before any build or Host mutation.

use super::{Manifest, tls};
use crate::{secrets, wire};
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Proxy {
    #[default]
    Caddy,
    Haproxy,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ingress {
    #[serde(default)]
    pub proxy: Proxy,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub upstream_only: bool,
    pub hosts: Vec<String>,
    pub routes: BTreeMap<String, String>,
    #[serde(default)]
    pub tls: tls::Tls,
    pub tunnel: Option<String>,
}

pub fn secret_refs<'a>(m: &'a Manifest, host: &str) -> Vec<&'a str> {
    let Some(ingress) = m
        .ingress
        .as_ref()
        .filter(|i| i.hosts.iter().any(|h| h == host))
    else {
        return Vec::new();
    };
    ingress
        .tunnel
        .as_deref()
        .into_iter()
        .chain(ingress.tls.cloudflare.as_ref().map(|cf| cf.token.as_str()))
        .chain(ingress.tls.certificate_pem.as_deref())
        .chain(ingress.tls.private_key_pem.as_deref())
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Alpn,
    Direct,
    Proxied,
    Tunnel,
}

impl Ingress {
    pub(crate) fn mode(&self) -> Mode {
        if self.tunnel.is_some() {
            Mode::Tunnel
        } else {
            match &self.tls.cloudflare {
                Some(cf) if cf.proxied => Mode::Proxied,
                None if self.tls.certificate_pem.is_none() => Mode::Alpn,
                _ => Mode::Direct,
            }
        }
    }

    pub(crate) fn domains(&self) -> Vec<String> {
        self.routes.keys().cloned().collect()
    }

    pub(crate) fn validate_transport(&self) -> Result<()> {
        if let Some(reference) = &self.tunnel {
            ensure!(
                !reference.trim().is_empty(),
                "ingress.tunnel requires a token secret reference"
            );
            ensure!(
                self.tls.cloudflare.is_none()
                    && !self.tls.staging
                    && self.tls.email.is_none()
                    && self.tls.certificate_pem.is_none()
                    && self.tls.private_key_pem.is_none(),
                "omit ingress.tls when using a tunnel; Cloudflare terminates TLS"
            );
            for domain in self.routes.keys() {
                tls::validate_domain(domain)?;
            }
        } else {
            tls::validate(&self.tls, &self.domains())?;
            ensure!(
                self.mode() != Mode::Alpn || self.hosts.len() == 1,
                "TLS-ALPN-01 requires a single ingress Host; use a custom certificate, Cloudflare DNS-01 or a tunnel for multiple Hosts"
            );
        }
        Ok(())
    }
}

fn health_path(path: &str) -> Result<()> {
    // Rendered as a strongly quoted, literal `uri` (not `uri-lf`).
    ensure!(
        path.starts_with('/')
            && path
                .bytes()
                .all(|b| b.is_ascii_graphic() && !matches!(b, b'\'' | b'"' | b'\\' | b'#')),
        "ingress health path must start with / and use URL-encoding for quotes, whitespace, backslashes and #"
    );
    Ok(())
}

pub fn validate(m: &Manifest) -> Result<()> {
    let Some(i) = &m.ingress else { return Ok(()) };
    ensure!(
        !i.hosts.is_empty(),
        "ingress.hosts must name at least one Host"
    );
    for (n, host) in i.hosts.iter().enumerate() {
        ensure!(m.hosts.contains_key(host), "unknown ingress Host {host}");
        ensure!(
            !i.hosts[..n].contains(host),
            "duplicate ingress Host {host}"
        );
    }
    ensure!(!i.routes.is_empty(), "ingress.routes cannot be empty");
    i.validate_transport()?;
    if i.upstream_only {
        ensure!(
            i.tunnel.is_none() && m.wire.transport == wire::Transport::Iroh,
            "ingress.upstream_only requires an iroh Wire and no Tunnel connector"
        );
        for host in &i.hosts {
            if let Some((name, _)) = m.workloads().find(|(_, s)| s.hosts.contains(host)) {
                anyhow::bail!(
                    "ingress.upstream_only reserves {host} for the proxy and agent; move {name} to an application Host"
                );
            }
            ensure!(
                !secrets::uses_deadbolt(m, host),
                "ingress.upstream_only cannot run a Deadbolt companion on {host}; use a different ingress credential source"
            );
        }
    }
    for (domain, service) in &i.routes {
        let s = m
            .services
            .get(service)
            .with_context(|| format!("{domain} routes to unknown Service {service}"))?;
        ensure!(
            s.port.is_some_and(|p| p != 0),
            "ingress Service {service} requires a port"
        );
        ensure!(
            s.callsign.is_some() || i.hosts.iter().all(|host| s.hosts.contains(host)),
            "ingress Service {service} requires an explicit Callsign for a remote backend"
        );
        if let Some(path) = s.health.as_ref().and_then(|h| h.path.as_deref()) {
            health_path(path).with_context(|| format!("Service {service}"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn rejects_health_uri_config_breakouts() {
        for path in [
            "status",
            "/a b",
            "/'\nfrontend injected",
            "/a\\",
            "/a\r\n",
            "/a#fragment",
            "/\0",
        ] {
            assert!(health_path(path).is_err(), "{path:?}");
        }
        health_path("/api/ready?name=Joe%27s&detail=true").unwrap();
    }

    #[test]
    fn upstream_only_reserves_ingress_for_agent_and_proxy() -> Result<()> {
        let mut config = json!({
            "base":"production", "hosts":{"front":{}, "api-1":{}, "api-2":{}},
            "services":{"api":{"hosts":["api-1", "api-2"],"artifact":"api","callsign":"backend","port":3000}},
            "ingress":{"hosts":["front"],"upstream_only":true,"proxy":"haproxy",
                "routes":{"api.example.org":"api"}}
        });
        let check =
            |v: &Value| -> Result<()> { serde_json::from_value::<Manifest>(v.clone())?.validate() };
        check(&config)?;
        config["services"]["api"]["hosts"] = json!(["front", "api-2"]);
        assert!(check(&config).unwrap_err().to_string().contains("move api"));
        config["ingress"]["upstream_only"] = json!(false);
        check(&config)?;
        config["ingress"]["upstream_only"] = json!(true);
        config["services"]["api"]["hosts"] = json!(["api-1", "api-2"]);
        config["accessories"] = json!({"db":{"hosts":["front"],"artifact":"postgres"}});
        assert!(check(&config).unwrap_err().to_string().contains("move db"));
        config["accessories"] = json!({});
        config["services"]["api"]["callsign"] = Value::Null;
        assert!(check(&config).unwrap_err().to_string().contains("Callsign"));
        config["services"]["api"]["callsign"] = json!("backend");
        config["ingress"]["tunnel"] = json!("env://TUNNEL");
        assert!(check(&config).unwrap_err().to_string().contains("Tunnel"));
        config["ingress"]["tunnel"] = Value::Null;
        config["ingress"]["tls"] = json!({"cloudflare":{
            "zone_id":"0123456789abcdef0123456789abcdef","token":"deadbolt://prod/CF/key","manage_dns":true
        }});
        assert!(check(&config).unwrap_err().to_string().contains("Deadbolt"));
        config["ingress"]["tls"]["cloudflare"]["token"] = json!("dotenv://TOKEN");
        check(&config)
    }

    #[test]
    fn multi_host_tunnel_rejects_tls_options_and_non_dns_routes() {
        let mut ingress = Ingress {
            proxy: Proxy::Caddy,
            upstream_only: false,
            hosts: vec!["one".into(), "two".into()],
            routes: BTreeMap::from([("api.example.com".into(), "api".into())]),
            tls: tls::Tls::default(),
            tunnel: None,
        };
        assert!(ingress.validate_transport().is_err());
        ingress.tunnel = Some("env://TUNNEL".into());
        ingress.validate_transport().unwrap();
        ingress.tls.staging = true;
        assert!(ingress.validate_transport().is_err());
        ingress.tls.staging = false;
        ingress
            .routes
            .insert("a.example.com\nbackend other".into(), "api".into());
        assert!(ingress.validate_transport().is_err());
    }

    #[test]
    fn custom_tls_is_scoped_to_ingress_hosts_and_preserves_cloudflare_protections() {
        let mut m: Manifest = serde_yaml_ng::from_str(
            r#"
base: test
hosts: {one: {}, two: {}, app: {}}
services:
  api: {hosts: [app], artifact: nginx, callsign: api, port: 80}
ingress:
  hosts: [one, two]
  routes: {api.example.org: api}
  tls:
    certificate_pem: deadbolt://origin/certificate
    private_key_pem: env://PRIVATE_KEY
"#,
        )
        .unwrap();
        m.validate().unwrap();
        assert!(secret_refs(&m, "app").is_empty());
        assert_eq!(
            secret_refs(&m, "two"),
            ["deadbolt://origin/certificate", "env://PRIVATE_KEY"]
        );
        let i = m.ingress.as_mut().unwrap();
        assert!(i.mode() == Mode::Direct);
        i.tls.cloudflare = Some(
            serde_json::from_value(json!({
                "zone_id":"0123456789abcdef0123456789abcdef", "token":"env://CF_TOKEN"
            }))
            .unwrap(),
        );
        i.validate_transport().unwrap();
        assert!(i.mode() == Mode::Proxied);
        i.tls.cloudflare = None;
        i.tunnel = Some("env://TUNNEL".into());
        assert!(i.validate_transport().is_err());
        i.tunnel = None;
        i.tls.staging = true;
        assert!(i.validate_transport().is_err());
        i.tls.staging = false;
        i.tls.private_key_pem = None;
        assert!(i.validate_transport().is_err());
        i.tls.private_key_pem = Some("literal-secret".into());
        let error = i.validate_transport().unwrap_err();
        assert!(!format!("{error:#}").contains("literal-secret"));
    }
}
