mod caddy;
#[cfg(test)]
mod docker_tests;
#[cfg(test)]
mod upstream_tests;

use crate::{Context, manifest::Manifest, secrets, tls, wire};
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fmt::Write, net::SocketAddr, time::Duration};
use tokio::time::{sleep, timeout};

const HAPROXY: &str = "haproxy:3.4-alpine";
const CLOUDFLARED: &str = "cloudflare/cloudflared:2026.12.0";
const HAPROXY_DIR: &str = "/var/lib/haproxy";
const TOKEN: &str = "/tunnel-token";
const METRICS: &str = "127.0.0.1:20241";
const SPEC: &str = "basedef.ingress.spec";

// https://www.cloudflare.com/ips-v4 and https://www.cloudflare.com/ips-v6.
// Only trust visitor headers at the edge, never on a DNS-only origin.
const EDGE_IPS: &str = "173.245.48.0/20 103.21.244.0/22 103.22.200.0/22 103.31.4.0/22 \
    141.101.64.0/18 108.162.192.0/18 190.93.240.0/20 188.114.96.0/20 197.234.240.0/22 \
    198.41.128.0/17 162.158.0.0/15 104.16.0.0/13 104.24.0.0/14 172.64.0.0/13 \
    131.0.72.0/22 2400:cb00::/32 2606:4700::/32 2803:f800::/32 2405:b500::/32 \
    2405:8100::/32 2a06:98c0::/29 2c0f:f248::/32";

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Proxy {
    #[default]
    Caddy,
    Haproxy,
}

impl Proxy {
    pub fn component(self) -> &'static str {
        match self {
            Self::Caddy => "caddy",
            Self::Haproxy => "haproxy",
        }
    }

    fn directory(self) -> &'static str {
        match self {
            Self::Caddy => caddy::DIR,
            Self::Haproxy => HAPROXY_DIR,
        }
    }

    fn uid(self) -> u64 {
        match self {
            Self::Caddy => caddy::UID,
            Self::Haproxy => 99,
        }
    }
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
enum Mode {
    Alpn,
    Direct,
    Proxied,
    Tunnel,
}

impl Ingress {
    fn mode(&self) -> Mode {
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

    fn caddy_acme(&self) -> bool {
        self.proxy == Proxy::Caddy && self.mode() == Mode::Alpn
    }

    fn render(&self, agent: &str, pools: &[Pool<'_>], cert: &str) -> Config {
        match self.proxy {
            Proxy::Caddy => caddy::render(self, pools, cert),
            Proxy::Haproxy => render(self.mode(), agent, pools, cert),
        }
    }

    fn domains(&self) -> Vec<String> {
        self.routes.keys().cloned().collect()
    }

    fn validate_transport(&self) -> Result<()> {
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

struct Pool<'a> {
    domain: &'a str,
    path: Option<&'a str>,
    servers: Vec<SocketAddr>,
}

async fn pools<'a>(ctx: &Context, m: &'a Manifest, i: &'a Ingress) -> Result<Vec<Pool<'a>>> {
    let mut pools = Vec::with_capacity(i.routes.len());
    for (domain, service) in &i.routes {
        let path = m.services[service]
            .health
            .as_ref()
            .and_then(|h| h.path.as_deref());
        let servers = wire::backends(ctx, m, service)
            .await?
            .iter()
            .map(|s| s.parse::<SocketAddr>())
            .collect::<Result<_, _>>()
            .context("invalid Wire backend address")?;
        pools.push(Pool {
            domain,
            path,
            servers,
        });
    }
    Ok(pools)
}

struct Config {
    revision: String,
    text: String,
}

// An empty pool list is the initial, cert-less configuration. In ALPN mode
// the challenge listener stays in front of the TLS listener across renewals.
fn render(mode: Mode, agent: &str, pools: &[Pool<'_>], cert: &str) -> Config {
    let mut cfg = String::from(
        "    stats socket /var/lib/haproxy/worker.sock mode 600 level user
    hard-stop-after 5m
    log stdout format raw local0

defaults
    log global
    mode tcp
    timeout connect 5s
    timeout client 90s
    timeout server 90s
    timeout check 5s
    timeout tunnel 1h
",
    );
    if mode == Mode::Alpn {
        cfg.push_str(
            "
resolvers docker
    nameserver docker 127.0.0.11:53
    hold valid 2s

frontend public_tls
    bind :8443
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend acme if { req.ssl_alpn acme-tls/1 }
",
        );
        if !pools.is_empty() {
            cfg.push_str("    default_backend terminate\n\nbackend terminate\n    server local 127.0.0.1:8444 send-proxy-v2\n");
        }
        writeln!(cfg, "\nbackend acme\n    server agent {agent}:9443 resolvers docker resolve-prefer ipv4 init-addr libc,none").unwrap();
    } else if pools.is_empty() {
        cfg.push_str(
            "\nfrontend pending\n    bind 127.0.0.1:8080\n    tcp-request connection reject\n",
        );
    }
    if !pools.is_empty() {
        cfg.push_str("\nfrontend web\n    mode http\n");
        if mode == Mode::Tunnel {
            cfg.push_str("    bind 127.0.0.1:8080\n");
        } else {
            let bind = if mode == Mode::Alpn {
                "127.0.0.1:8444 accept-proxy"
            } else {
                ":8443"
            };
            writeln!(
                cfg,
                "    bind {bind} ssl crt {cert} ssl-min-ver TLSv1.2 strict-sni alpn h2,http/1.1"
            )
            .unwrap();
        }
        if mode == Mode::Proxied {
            writeln!(
                cfg,
                "    tcp-request connection reject unless {{ src {EDGE_IPS} }}"
            )
            .unwrap();
        }
        cfg.push_str(
            "    option http-restrict-req-hdr-names reject
    timeout http-request 10s
    timeout http-keep-alive 10s
    http-request return status 400 unless { req.fhdr_cnt(host) eq 1 }
",
        );
        if mode != Mode::Tunnel {
            cfg.push_str(
                "    http-request set-var(txn.host) req.fhdr(host),host_only
    http-request return status 421 unless { ssl_fc_sni,lower,strcmp(txn.host) eq 0 }
",
            );
        }
        // The tunnel listener is reachable only from cloudflared's shared
        // network namespace. Never mutate the source of a multiplexed connection.
        if matches!(mode, Mode::Proxied | Mode::Tunnel) {
            cfg.push_str("    http-request return status 403 unless { req.fhdr_cnt(X-Forwarded-Proto) eq 1 } { req.fhdr(X-Forwarded-Proto) -m str -i https }
    http-request return status 400 unless { req.hdr_cnt(CF-Connecting-IP) eq 1 } { req.hdr_ip(CF-Connecting-IP) -m found }
    http-request set-var(txn.client) req.hdr_ip(CF-Connecting-IP)
");
        } else {
            cfg.push_str("    http-request set-var(txn.client) src\n");
        }
        cfg.push_str(
            "    http-request del-header Forwarded
    http-request del-header X-Forwarded- -m beg
    http-request del-header X-Original-Forwarded-For
    http-request del-header X-Client-IP
    http-request del-header True-Client-IP
    http-request del-header CF-Connecting- -m beg
    http-request del-header CF-Pseudo-IPv4
    http-request del-header CF-Visitor
    http-request set-header X-Real-IP %[var(txn.client)]
    http-request set-header X-Forwarded-For %[var(txn.client)]
    http-request set-header X-Forwarded-Proto https
    http-request set-header X-Forwarded-Port 443
    http-request set-header X-Forwarded-Host %[req.fhdr(host)]
",
        );
        for (n, pool) in pools.iter().enumerate() {
            let domain = pool.domain;
            writeln!(
                cfg,
                "    use_backend pool{n} if {{ req.fhdr(host) -m str -i {domain} {domain}:443 }}"
            )
            .unwrap();
        }
        cfg.push_str("    default_backend unknown_host\n\nbackend unknown_host\n    mode http\n    http-request return status 404\n");
        for (n, pool) in pools.iter().enumerate() {
            // A service with only TCP readiness may legitimately serve 401 or
            // 404 at /. Explicit health paths must succeed or redirect.
            let status = if pool.path.is_some() {
                "200-399"
            } else {
                "200-499"
            };
            writeln!(
                cfg,
                "\nbackend pool{n}
    mode http
    balance roundrobin
    option httpchk
    http-check send meth GET uri '{}' ver HTTP/1.1 hdr Host {} hdr X-Forwarded-Proto https
    http-check expect status {status}",
                pool.path.unwrap_or("/"),
                pool.domain
            )
            .unwrap();
            for (index, server) in pool.servers.iter().enumerate() {
                writeln!(
                    cfg,
                    "    server s{index} {server} check inter 2s fall 2 rise 1"
                )
                .unwrap();
            }
        }
    }
    let revision = hex::encode(Sha256::digest(cfg.as_bytes()));
    let text = format!("global\n    description {revision}\n{cfg}");
    Config { revision, text }
}

// SIGUSR2 being accepted by the master does not mean a new worker started.
// Ask the worker on a private UNIX socket for the exact configuration revision.
const WORKER: &str = r#"
        for n in $(seq 1 50); do
            rev=$(echo 'show info' | socat -T1 - UNIX-CONNECT:worker.sock 2>/dev/null | sed -n 's/^description: //p')
            if [ -n "$rev" ] && { [ -z "$1" ] || [ "$rev" = "$1" ]; }; then
                # Recover a disk swap interrupted before delivery of SIGUSR2.
                if [ -z "$1" ] && [ -f previous.cfg ] && grep -Fxq "    description $rev" previous.cfg; then
                    mv -f previous.cfg live.cfg
                fi
                printf %s "$rev"
                exit 0
            fi
            sleep 0.1
        done
        exit 1
    "#;

async fn worker(ctx: &Context, id: &str, proxy: Proxy, expected: &str) -> Result<String> {
    let probe = match proxy {
        Proxy::Caddy => caddy::WORKER,
        Proxy::Haproxy => WORKER,
    };
    let bytes = ctx
        .docker
        .exec(id, &["sh", "-ec", probe, "worker", expected])
        .await
        .with_context(|| {
            format!(
                "{} did not activate the expected configuration; check ingress logs",
                proxy.component()
            )
        })?;
    Ok(String::from_utf8(bytes)?)
}

async fn reload(ctx: &Context, id: &str, proxy: Proxy, revision: &str) -> Result<()> {
    match proxy {
        Proxy::Caddy => caddy::reload(ctx, id).await?,
        Proxy::Haproxy => ctx.docker.signal(id, "SIGUSR2").await?,
    }
    worker(ctx, id, proxy, revision).await?;
    Ok(())
}

async fn configure(ctx: &Context, m: &Manifest, i: &Ingress, id: &str) -> Result<()> {
    let proxy = i.proxy;
    let active = worker(ctx, id, proxy, "").await?;
    let pem = if i.tunnel.is_none() && !i.caddy_acme() {
        tls::certificate(ctx, m, &i.tls, &i.domains()).await?
    } else {
        Vec::new()
    };
    let cert = if pem.is_empty() {
        String::new()
    } else {
        format!("{}.pem", hex::encode(Sha256::digest(&pem)))
    };
    let pools = pools(ctx, m, i).await?;
    let cfg = i.render(&ctx.agent, &pools, &cert);
    let changed = cfg.revision != active;
    if changed {
        // A config names immutable PEM contents. The old file and key remain
        // usable on disk through validation, activation and the origin check.
        let dir = proxy.directory();
        if !cert.is_empty() {
            ctx.docker
                .put_owned(id, &format!("{dir}/next.pem"), &pem, 0o600, proxy.uid())
                .await?;
        }
        ctx.docker
            .put_owned(
                id,
                &format!("{dir}/next.cfg"),
                cfg.text.as_bytes(),
                0o600,
                proxy.uid(),
            )
            .await?;
        ctx.docker
            .exec(
                id,
                &[
                    "sh",
                    "-ec",
                    r#"
            if [ -n "$1" ]; then mv -f next.pem "$1"; fi
            case "$2" in
                caddy) caddy validate --config next.cfg ;;
                haproxy) haproxy -c -f next.cfg ;;
            esac
            cp live.cfg previous.cfg
            mv -f next.cfg live.cfg
        "#,
                    "stage",
                    &cert,
                    proxy.component(),
                ],
            )
            .await
            .with_context(|| {
                format!(
                    "{} candidate validation or installation failed",
                    proxy.component()
                )
            })?;
    }
    let result = async {
        if changed {
            reload(ctx, id, proxy, &cfg.revision).await?;
        }
        if i.caddy_acme() {
            caddy::wait_for_tls(ctx, id, i).await?;
        }
        if let Some(reference) = &i.tunnel {
            connector(ctx, m, id, reference).await
        } else {
            // A local route may not have its first ready Release yet. A remote
            // pool is represented by its per-Host Switchboard listeners.
            let routes = pools
                .iter()
                .filter(|p| !p.servers.is_empty())
                .map(|p| p.domain);
            tls::check_origin(ctx, m, &i.tls, routes).await?;
            remove_component(ctx, "cloudflared").await
        }
    }
    .await;
    if let Err(error) = result {
        if changed {
            ctx.docker
                .exec(id, &["mv", "-f", "previous.cfg", "live.cfg"])
                .await
                .with_context(|| {
                    format!("{error:#}; could not restore the previous proxy config")
                })?;
            reload(ctx, id, proxy, &active)
                .await
                .with_context(|| format!("{error:#}; proxy rollback failed"))?;
        }
        return Err(error);
    }
    if changed {
        ctx.docker
            .exec(
                id,
                &[
                    "sh",
                    "-ec",
                    r#"
            rm -f previous.cfg
            for file in *.pem; do [ "$file" = "$1" ] || rm -f -- "$file"; done
        "#,
                    "cleanup",
                    &cert,
                ],
            )
            .await?;
    }
    Ok(())
}

async fn owned(ctx: &Context, kind: &str, name: &str) -> Result<Option<Value>> {
    let container = ctx.docker.inspect(name).await?;
    if let Some(c) = &container {
        for (k, v) in ctx.labels(kind).as_object().unwrap() {
            ensure!(
                c["Config"]["Labels"][k] == *v,
                "refusing to modify unmanaged container {name}"
            );
        }
    }
    Ok(container)
}

async fn rename(ctx: &Context, name: &str, to: &str) -> Result<()> {
    ctx.docker
        .request(reqwest::Method::POST, &format!("/containers/{name}/rename"))
        .query(&[("name", to)])
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}

async fn remove_component(ctx: &Context, kind: &str) -> Result<()> {
    let name = ctx.component(kind);
    for target in [&name, &format!("{name}-previous")] {
        if owned(ctx, kind, target).await?.is_some() {
            ctx.docker.stop(target, 10).await?;
            ctx.docker.remove(target).await?;
        }
    }
    Ok(())
}

pub async fn remove(ctx: &Context) -> Result<()> {
    remove_component(ctx, "cloudflared").await?;
    remove_component(ctx, "caddy").await?;
    remove_component(ctx, "haproxy").await
}

// Replace only immutable Docker settings or a rotated connector token. Keep
// the previous container until the new one has passed its readiness checks.
async fn provision(
    ctx: &Context,
    kind: &str,
    mut spec: Value,
    seed: (&str, &[u8], u64),
    ready: impl AsyncFnOnce(&str) -> Result<()>,
) -> Result<()> {
    let docker = &ctx.docker;
    let name = ctx.component(kind);
    let backup = format!("{name}-previous");
    let (path, contents, uid) = seed;
    let digest = Sha256::new()
        .chain_update(serde_json::to_vec(&spec)?)
        .chain_update(contents)
        .finalize();
    spec["Labels"][SPEC] = json!(hex::encode(digest));
    let mut current = owned(ctx, kind, &name).await?;
    // A previous container means the agent was interrupted mid-replacement.
    if let Some(old) = owned(ctx, kind, &backup).await? {
        if current.is_some() {
            docker.remove(&name).await?;
        }
        rename(ctx, &backup, &name).await?;
        current = Some(old);
    }
    if let Some(old) = &current
        && old["Config"]["Labels"][SPEC] == spec["Labels"][SPEC]
    {
        let id = old["Id"].as_str().context("missing container ID")?;
        if old["State"]["Status"] == "created" {
            docker.put_owned(id, path, contents, 0o600, uid).await?;
        }
        docker.start(id).await?;
        return ready(id).await;
    }
    docker.image(spec["Image"].as_str().unwrap()).await?;
    if current.is_some() {
        rename(ctx, &name, &backup).await?;
    }
    let mut created = false;
    let result = async {
        // A connector uses a fixed metrics port. Public proxy instances
        // cannot both bind host TCP/443. Other transitions may overlap.
        if let Some(old) = &current
            && (kind == "cloudflared"
                || (old["HostConfig"]["PortBindings"]["8443/tcp"].is_array()
                    && spec["HostConfig"]["PortBindings"]["8443/tcp"].is_array()))
        {
            docker.stop(&backup, 10).await?;
        }
        let id = docker.create(&name, spec).await?;
        created = true;
        docker.put_owned(&id, path, contents, 0o600, uid).await?;
        docker.start(&id).await?;
        ready(&id).await
    }
    .await;
    if let Err(error) = result {
        if created {
            docker.remove(&name).await?;
        }
        if current.is_some() {
            rename(ctx, &backup, &name).await?;
            docker.start(&name).await?;
        }
        return Err(error);
    }
    if current.is_some() {
        docker.remove(&backup).await?;
    }
    Ok(())
}

async fn connector(ctx: &Context, m: &Manifest, proxy: &str, reference: &str) -> Result<()> {
    let token = secrets::resolve(ctx, m, reference).await?;
    let token = token.trim();
    ensure!(!token.is_empty(), "Cloudflare Tunnel token is empty");
    let state = ctx
        .docker
        .inspect(proxy)
        .await?
        .context("ingress proxy disappeared")?;
    let mut labels = ctx.labels("cloudflared");
    // Docker creates a fresh network namespace if the proxy restarts.
    labels["basedef.ingress.sandbox"] = state["State"]["StartedAt"].clone();
    let spec = json!({
        "Image": CLOUDFLARED, "Labels": labels,
        "Cmd": ["tunnel", "--no-autoupdate", "--metrics", METRICS, "run", "--token-file", TOKEN],
        "HostConfig": {
            "NetworkMode": format!("container:{proxy}"), "RestartPolicy": {"Name":"unless-stopped"},
            "CapDrop":["ALL"], "SecurityOpt":["no-new-privileges=true"]
        }
    });
    provision(
        ctx,
        "cloudflared",
        spec,
        (TOKEN, token.as_bytes(), 65532),
        async |id| {
            timeout(Duration::from_secs(30), async {
                loop {
                    if ctx
                        .docker
                        .exec(
                            id,
                            &["cloudflared", "tunnel", "--metrics", METRICS, "ready"],
                        )
                        .await
                        .is_ok()
                    {
                        break;
                    }
                    sleep(Duration::from_secs(1)).await;
                }
            })
            .await
            .context(
                "cloudflared did not connect; check tunnel credentials and outbound connectivity",
            )?;
            Ok(())
        },
    )
    .await
}

fn proxy_spec(ctx: &Context, i: &Ingress) -> Value {
    let kind = i.proxy.component();
    let config = format!("{}/live.cfg", i.proxy.directory());
    let mut spec = json!({
        "Labels": ctx.labels(kind), "WorkingDir": i.proxy.directory(),
        "Entrypoint":[kind],
        "HostConfig": {
            "NetworkMode": ctx.network, "RestartPolicy": {"Name":"unless-stopped"},
            "CapDrop":["ALL"], "SecurityOpt":["no-new-privileges=true"]
        }
    });
    match i.proxy {
        Proxy::Caddy => {
            spec["Image"] = json!(caddy::IMAGE);
            spec["User"] = json!("65534:65534");
            spec["Cmd"] = json!(["run", "--config", config]);
            if i.caddy_acme() {
                // Keep ACME keys across upgrades, never share staging with production.
                let ca = if i.tls.staging {
                    "staging"
                } else {
                    "production"
                };
                spec["HostConfig"]["Binds"] = json!([format!("{}-caddy-{ca}:/data", ctx.prefix)]);
            }
        }
        Proxy::Haproxy => {
            spec["Image"] = json!(HAPROXY);
            spec["Cmd"] = json!(["-W", "-db", "-f", config]);
        }
    }
    if i.tunnel.is_some() {
        // The joining connector inherits this sandbox's /etc/hosts. No other
        // container on the Base bridge can reach the loopback listener.
        spec["HostConfig"]["ExtraHosts"] = json!([format!("{}:127.0.0.1", ctx.component(kind))]);
    } else {
        spec["ExposedPorts"] = json!({"8443/tcp":{}});
        spec["HostConfig"]["PortBindings"] = json!({"8443/tcp":[{"HostPort":"443"}]});
    }
    spec
}

async fn install_proxy(ctx: &Context, m: &Manifest, i: &Ingress, spec: Value) -> Result<()> {
    let previous = match i.proxy {
        Proxy::Caddy => Proxy::Haproxy,
        Proxy::Haproxy => Proxy::Caddy,
    };
    let other = ctx.component(previous.component());
    let old = owned(ctx, previous.component(), &other).await?;
    let handoff = old.as_ref().is_some_and(|c| {
        c["State"]["Running"] == true
            && c["HostConfig"]["PortBindings"]["8443/tcp"].is_array()
            && i.tunnel.is_none()
    });
    let initial = i.render(&ctx.agent, &[], "");
    let config = format!("{}/live.cfg", i.proxy.directory());
    if handoff {
        // Pull first. Only one engine can own TCP 443; retain the previous
        // container and its working configuration until the new one is ready.
        ctx.docker.image(spec["Image"].as_str().unwrap()).await?;
        ctx.docker.stop(&other, 10).await?;
    }
    let result = provision(
        ctx,
        i.proxy.component(),
        spec,
        (&config, initial.text.as_bytes(), i.proxy.uid()),
        async |id| configure(ctx, m, i, id).await,
    )
    .await;
    if let Err(err) = result {
        if handoff {
            ctx.docker
                .start(&other)
                .await
                .with_context(|| format!("{err:#}; failed to restart {other}"))?;
            // Docker start returns before the old worker has reclaimed the listener.
            worker(ctx, &other, previous, "")
                .await
                .with_context(|| format!("{err:#}; {other} did not become ready again"))?;
        }
        return Err(err);
    }
    if old.is_some() {
        remove_component(ctx, previous.component()).await?;
    }
    Ok(())
}

pub async fn reconcile(ctx: &Context, m: &Manifest) -> Result<()> {
    let Some(i) = m.ingress.as_ref().filter(|i| i.hosts.contains(&ctx.host)) else {
        return Ok(());
    };
    install_proxy(ctx, m, i, proxy_spec(ctx, i)).await
}

#[cfg(test)]
mod tests {
    use super::*;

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

    // Opt in with `cargo test ingress::tests::docker_haproxy -- --ignored`.
    // One disposable container; its only published port is ephemeral on loopback.
    #[tokio::test]
    #[ignore = "requires local haproxy:3.4-alpine image, Docker CLI and OpenSSL"]
    async fn docker_haproxy() -> Result<()> {
        use std::{
            env, fs,
            os::unix::fs::{DirBuilderExt, PermissionsExt},
            process::Command,
        };

        fn run(command: &mut Command) -> Result<String> {
            let out = command.output()?;
            ensure!(
                out.status.success(),
                "{command:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            Ok(String::from_utf8(out.stdout)?.trim().to_owned())
        }

        let dir = env::temp_dir().join(format!("basedef-ingress-{:x}", rand::random::<u64>()));
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let mut id = String::new();
        let result = async {
            let files = dir.join("fixtures");
            fs::create_dir(&files)?;
            run(Command::new("openssl").current_dir(&dir).args([
                "req",
                "-newkey",
                "ec",
                "-pkeyopt",
                "ec_paramgen_curve:P-256",
                "-x509",
                "-nodes",
                "-subj",
                "/CN=api.example.com",
                "-addext",
                "subjectAltName=DNS:api.example.com",
                "-keyout",
                "key.pem",
                "-out",
                "cert.pem",
            ]))?;
            let mut pem = fs::read(dir.join("cert.pem"))?;
            pem.extend(fs::read(dir.join("key.pem"))?);
            fs::write(files.join("test.pem"), pem)?;
            // Separate listeners prove both destinations. A successful TLS
            // handshake on the HTTP listener cannot satisfy the ALPN check.
            fs::write(files.join("peers.cfg"), "defaults
    mode http
    timeout connect 1s
    timeout client 3s
    timeout server 3s
frontend challenge
    bind 127.0.0.1:9443 ssl crt /fixtures/test.pem alpn acme-tls/1 proto h1
    http-request return status 200 content-type text/plain lf-string 'challenge:%[ssl_fc_alpn]'
frontend service
    bind 127.0.0.1:4000
    http-request return status 200 content-type text/plain lf-string 'service:%[req.fhdr(host)]:%[req.fhdr(x-forwarded-proto)]:%[req.fhdr(x-forwarded-for)]:%[req.fhdr(cf-connecting-ip)]:%[req.fhdr(forwarded)]'
")?;
            let pools = [
                Pool {
                    domain: "api.example.com",
                    path: Some("/ready?check=%2F&fast=1"),
                    servers: vec!["127.0.0.1:4000".parse()?],
                },
                Pool {
                    domain: "empty.example.com",
                    path: None,
                    servers: vec![],
                },
            ];
            let initial = render(Mode::Alpn, "127.0.0.1", &[], "");
            let active = render(Mode::Alpn, "127.0.0.1", &pools, "/fixtures/test.pem");
            fs::write(files.join("bootstrap.cfg"), &initial.text)?;
            fs::write(files.join("direct.cfg"), &active.text)?;
            for (index, mode) in [Mode::Direct, Mode::Proxied, Mode::Tunnel]
                .into_iter()
                .enumerate()
            {
                fs::write(
                    files.join(format!("{index}.cfg")),
                    render(mode, "127.0.0.1", &pools, "/fixtures/test.pem").text,
                )?;
            }
            fs::write(
                files.join("pending.cfg"),
                render(Mode::Tunnel, "127.0.0.1", &[], "").text,
            )?;
            fs::set_permissions(&files, fs::Permissions::from_mode(0o755))?;
            for file in fs::read_dir(&files)? {
                fs::set_permissions(file?.path(), fs::Permissions::from_mode(0o644))?;
            }
            id = run(Command::new("docker").args([
                "create",
                "--pull=never",
                "-p",
                "127.0.0.1::8443",
                "--entrypoint",
                "sh",
                HAPROXY,
                "-ec",
                r#"
                    for cfg in /fixtures/*.cfg; do haproxy -c -f "$cfg"; done
                    haproxy -db -f /fixtures/peers.cfg &
                    cp /fixtures/bootstrap.cfg live.cfg
                    exec haproxy -W -db -f /var/lib/haproxy/live.cfg
                "#,
            ]))?;
            run(Command::new("docker")
                .arg("cp")
                .arg(&files)
                .arg(format!("{id}:/fixtures")))?;
            run(Command::new("docker").args(["start", &id]))?;
            let ready = |revision: &str| {
                run(Command::new("docker")
                    .args(["exec", &id, "sh", "-ec", WORKER, "worker", revision]))
            };
            ready(&initial.revision)?;
            let addr = run(Command::new("docker").args(["port", &id, "8443/tcp"]))?;
            let request = |alpn: &str, host: &str| -> Result<String> {
                let input = dir.join("request");
                fs::write(
                    &input,
                    format!(
                        "GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nX-Forwarded-Proto: http\r\nX-Forwarded-For: 192.0.2.7\r\nCF-Connecting-IP: 192.0.2.7\r\nForwarded: for=192.0.2.7\r\n\r\n"
                    ),
                )?;
                run(Command::new("timeout")
                    .current_dir(&dir)
                    .args([
                        "5",
                        "openssl",
                        "s_client",
                        "-quiet",
                        "-connect",
                        &addr,
                        "-servername",
                        "api.example.com",
                        "-verify_hostname",
                        "api.example.com",
                        "-verify_return_error",
                        "-CAfile",
                        "cert.pem",
                        "-alpn",
                        alpn,
                    ])
                    .stdin(fs::File::open(input)?))
            };
            let challenge = || -> Result<()> {
                let reply = request("acme-tls/1", "api.example.com")?;
                ensure!(reply.contains("challenge:acme-tls/1"), "{reply}");
                Ok(())
            };
            challenge()?;
            run(Command::new("docker").args([
                "exec",
                &id,
                "cp",
                "/fixtures/direct.cfg",
                "live.cfg",
            ]))?;
            run(Command::new("docker").args(["kill", "--signal=USR2", &id]))?;
            ready(&active.revision)?;
            challenge()?;
            let reply = request("http/1.1", "api.example.com:443")?;
            ensure!(
                reply.contains("service:api.example.com:443:https:")
                    && !reply.contains("192.0.2.7"),
                "{reply}"
            );
            let mismatch = request("http/1.1", "empty.example.com")?;
            ensure!(mismatch.starts_with("HTTP/1.1 421"), "{mismatch}");

            // Exercise the agent's actual secret lookup and checked reload on
            // the same private test listener. No ACME account should be created.
            let m: Manifest = serde_json::from_value(json!({
                "base":"test", "hosts":{"edge":{}},
                "services":{"api":{"artifact":"nginx","hosts":["edge"],"port":4000}},
                "ingress":{"proxy":"haproxy","hosts":["edge"],"routes":{"api.example.com":"api"},"tls":{
                    "certificate_pem":format!("file://{}/cert.pem",dir.display()),
                    "private_key_pem":format!("file://{}/key.pem",dir.display())
                }}
            }))?;
            m.validate()?;
            let ctx = Context {
                docker: crate::docker::Docker::new()?,
                base: m.base.clone(), prefix: format!("bd-test-{}", &id[..12]),
                host: "edge".into(), network: "bridge".into(), agent: "localhost".into(),
                wire: Default::default(),
                root: dir.clone(), policy: Default::default(), http: reqwest::Client::new(),
                live: Default::default(), switchboard: Default::default(), gate: Default::default(),
                logs: Default::default(),
            };
            ctx.live.write().await.insert("api".into(), vec!["127.0.0.1:4000".into()]);
            let ingress = m.ingress.as_ref().unwrap();
            configure(&ctx, &m, ingress, &id).await?;
            let new = rcgen::generate_simple_self_signed(vec!["api.example.com".to_owned()])?;
            fs::write(dir.join("key.pem"), new.signing_key.serialize_pem())?;
            ensure!(configure(&ctx, &m, ingress, &id).await.is_err(), "accepted a mismatched key");
            ensure!(request("http/1.1", "api.example.com")?.contains("service:api.example.com:"), "old certificate unavailable");
            fs::write(dir.join("cert.pem"), new.cert.pem())?;
            configure(&ctx, &m, ingress, &id).await?;
            ensure!(request("http/1.1", "api.example.com")?.contains("service:api.example.com:"), "new certificate unavailable");
            ensure!(!dir.join("acme").exists(), "unexpected ACME state");
            Ok::<_, anyhow::Error>(())
        }.await;
        if !id.is_empty() {
            if result.is_err() {
                let _ = Command::new("docker").args(["logs", &id]).status();
            }
            run(Command::new("docker").args(["rm", "-f", &id]))?;
        }
        fs::remove_dir_all(dir)?;
        result
    }
}
