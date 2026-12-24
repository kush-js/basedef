//! Stock Caddy handles direct TLS-ALPN-01. Other certificates come from the
//! agent; Cloudflare credentials and private key contents never enter JSON.

use super::{Config, EDGE_IPS, Ingress, Mode, Pool};
use crate::{Context, manifest::ingress::AldersonMode};
use anyhow::{Context as _, Result};
use instant_acme::LetsEncrypt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(super) const IMAGE: &str = "caddy:2.11.9-alpine";
pub(super) const DIR: &str = "/config/caddy";
pub(super) const UID: u64 = 65534;

// Only a process inside the proxy can access the admin socket. In particular,
// sharing its network namespace with cloudflared does not share admin access.
pub(super) const WORKER: &str = r#"
    for n in $(seq 1 50); do
        rev=$(curl -fs --max-time 2 --unix-socket admin.sock http://localhost/config/@id | tr -d '\"[:space:]')
        if [ "${#rev}" = 64 ] && { [ -z "$1" ] || [ "$rev" = "$1" ]; }; then
            if [ -z "$1" ] && [ -f previous.cfg ] && grep -Fq "\"@id\":\"$rev\"" previous.cfg; then
                mv -f previous.cfg live.cfg
            fi
            printf %s "$rev"
            exit 0
        fi
        sleep 0.1
    done
    exit 1
"#;

pub(super) async fn reload(ctx: &Context, id: &str) -> Result<()> {
    ctx.docker
        .exec(
            id,
            &[
                "curl",
                "-fsS",
                "--max-time",
                "30",
                "--unix-socket",
                "admin.sock",
                "-H",
                "Content-Type: application/json",
                "--data-binary",
                "@live.cfg",
                "http://localhost/load",
            ],
        )
        .await
        .context("Caddy rejected the configuration; check ingress logs")?;
    Ok(())
}

// Caddy obtains certificates asynchronously. A successful /load alone is not
// enough to release the previous deployment. Port 8443 in the Host header is
// deliberately outside the public routes, so these probes never hit an app.
pub(super) async fn wait_for_tls(ctx: &Context, id: &str, i: &Ingress) -> Result<()> {
    let mut argv = vec![
        "sh",
        "-ec",
        r#"
        insecure=
        if [ "$1" = staging ]; then insecure=--insecure; fi
        shift
        deadline=$(($(date +%s) + 180))
        for domain in "$@"; do
            until curl -sI $insecure -o /dev/null --max-time 4 --noproxy '*' \
                --resolve "$domain:8443:127.0.0.1" "https://$domain:8443/"; do
                [ "$(date +%s)" -lt "$deadline" ] || exit 1
                sleep 1
            done
        done
    "#,
        "tls",
        if i.tls.staging {
            "staging"
        } else {
            "production"
        },
    ];
    argv.extend(i.routes.keys().map(String::as_str));
    ctx.docker.exec(id, &argv).await.context(
        "Caddy could not serve all TLS certificates; check ingress logs, public A/AAAA records and TCP 443",
    )?;
    Ok(())
}

fn certificates(i: &Ingress, cert: &str) -> Value {
    if i.mode() != Mode::Alpn {
        // Both Go's certificate and key readers accept the same combined PEM.
        return json!({"certificates":{"load_files":[{"certificate":cert, "key":cert}]}});
    }
    let ca = if i.tls.staging {
        LetsEncrypt::Staging
    } else {
        LetsEncrypt::Production
    };
    let mut issuer = json!({
        "module": "acme", "ca": ca.url(),
        "challenges": {"http":{"disabled":true}, "tls-alpn":{"alternate_port":8443}}
    });
    if let Some(email) = &i.tls.email {
        issuer["email"] = json!(email);
    }
    let names = i.domains();
    json!({
        "certificates": {"automate": names},
        "automation": {"policies":[{"subjects":names, "issuers":[issuer]}]}
    })
}

fn backend(pool: &Pool<'_>) -> Value {
    if pool.servers.is_empty() {
        return json!({"handler":"static_response", "status_code":503});
    }
    let upstreams: Vec<_> = pool
        .servers
        .iter()
        .map(|addr| json!({"dial":addr}))
        .collect();
    // Without an explicit URL, / can legitimately require authentication or
    // return 404. Rely on the Host's TCP readiness and passive failures then.
    let checks = if let Some(path) = pool.path {
        json!({"active":{
            "uri":path, "interval":"2s", "timeout":"5s", "passes":1, "fails":2,
            "headers":{"Host":[pool.domain], "X-Forwarded-Proto":["https"]}
        }})
    } else {
        json!({"passive":{"fail_duration":"5s", "max_fails":2}})
    };
    json!({
        "handler":"reverse_proxy", "upstreams":upstreams,
        "load_balancing":{"selection_policy":{"policy":"round_robin"}, "try_duration":"2s"},
        "health_checks":checks, "stream_close_delay":"5m",
        "headers":{"request":{"set":{
            "X-Real-IP":["{http.vars.client_ip}"], "X-Forwarded-For":["{http.vars.client_ip}"],
            "X-Forwarded-Host":["{http.request.hostport}"], "X-Forwarded-Port":["443"],
            "X-Forwarded-Proto":["https"]
        }}}
    })
}

// Only method, path, route domain and trusted client IP reach the scorer GET.
// reverse_proxy rewrites its cloned request to a bodyless GET and drops cloned
// headers, while handle_response passes the original request to the next
// handler. The marker distinguishes that downstream run from a failed scorer
// round-trip: backend errors after a check are rethrown rather than replayed,
// and scorer errors fail open to the backend.
fn alderson_precheck(mode: AldersonMode, domain: &str) -> Value {
    let (endpoint, timeout) = match mode {
        AldersonMode::Shadow => ("shadow", "15ms"),
        AldersonMode::Enforce => ("enforce", "85ms"),
    };
    let marker = json!({"handler":"vars", "basedef_alderson":"done"});
    let mut handle_response = vec![json!({
        "match":{"status_code":[204]},
        "routes":[{"handle":[marker.clone()]}]
    })];
    if mode == AldersonMode::Enforce {
        handle_response.push(json!({
            "match":{"status_code":[403]},
            "routes":[{"handle":[
                {"handler":"log_append", "key":"alderson", "value":"blocked", "early":true},
                {"handler":"static_response", "status_code":403}
            ]}]
        }));
    }
    handle_response.push(json!({
        "routes":[{"handle":[
            marker,
            {"handler":"log_append", "key":"alderson", "value":"degraded", "early":true},
            {"handler":"log_append", "key":"alderson_status", "value":"{http.reverse_proxy.status_code}", "early":true}
        ]}]
    }));
    let proxy = json!({
        "handler":"reverse_proxy",
        "upstreams":[{"dial":format!("unix/{}", super::alderson::SOCKET)}],
        "transport":{
            "protocol":"http",
            "dial_timeout":timeout,
            "response_header_timeout":timeout,
            "compression":false
        },
        "rewrite":{
            "method":"GET",
            "uri":format!(
                "/{endpoint}?method={{http.request.method}}&path={{http.request.uri.path}}&route={domain}&client={{http.vars.client_ip}}"
            )
        },
        "headers":{"request":{"delete":["*"], "set":{"User-Agent":[""]}}},
        "handle_response":handle_response
    });
    json!({
        "handler":"subroute",
        "routes":[{"handle":[proxy]}],
        "errors":{"routes":[
            {
                "match":[{"vars":{"basedef_alderson":["done"]}}],
                "handle":[{
                    "handler":"error",
                    "status_code":"{http.error.status_code}",
                    "error":"{http.error.message}"
                }],
                "terminal":true
            },
            {
                "handle":[{
                    "handler":"log_append", "key":"alderson", "value":"unavailable", "early":true
                }]
            }
        ]}
    })
}

fn server(i: &Ingress, pools: &[Pool<'_>]) -> Value {
    let mode = i.mode();
    let mut server = json!({
        "listen":[if mode == Mode::Tunnel {"127.0.0.1:8080"} else {":8443"}],
        "automatic_https":{"disable":true}, "protocols":["h1","h2"],
        "read_header_timeout":"10s", "idle_timeout":"90s", "logs":{}
    });
    let mut routes = Vec::new();
    let mut handshake = json!({"sni":i.domains()});
    if matches!(mode, Mode::Proxied | Mode::Tunnel) {
        let sources = if mode == Mode::Proxied {
            let edge: Vec<_> = EDGE_IPS.split_whitespace().collect();
            handshake["remote_ip"] = json!({"ranges":edge});
            edge
        } else {
            vec!["127.0.0.1/32"]
        };
        server["trusted_proxies"] = json!({"source":"static", "ranges":sources});
        server["client_ip_headers"] = json!(["CF-Connecting-IP"]);
        // Compare the complete header to Caddy's parsed address. Invalid and
        // duplicate visitor headers cannot be relayed as trusted client IPs.
        for (field, expected, status) in [
            ("{http.request.header.X-Forwarded-Proto}", "https", 403),
            (
                "{http.request.header.CF-Connecting-IP}",
                "{http.vars.client_ip}",
                400,
            ),
        ] {
            routes.push(json!({
                "match":[{"not":[{"vars":{(field):[expected]}}]}],
                "handle":[{"handler":"static_response", "status_code":status}]
            }));
        }
    }
    if mode != Mode::Tunnel {
        server["strict_sni_host"] = json!(true);
        server["tls_connection_policies"] = json!([{"match":handshake, "protocol_min":"tls1.2"}]);
    }
    // Remove client assertions before reverse_proxy generates trusted headers.
    routes.push(json!({"handle":[{"handler":"headers", "request":{"delete":[
        "Forwarded", "X-Forwarded-*", "X-Real-IP", "X-Original-Forwarded-For", "X-Client-IP",
        "True-Client-IP", "CF-Connecting-*", "CF-Pseudo-IPv4", "CF-Visitor"
    ]}}]}));
    for pool in pools {
        let handle = match &i.alderson {
            Some(settings) => vec![alderson_precheck(settings.mode, pool.domain), backend(pool)],
            None => vec![backend(pool)],
        };
        routes.push(json!({
            "match":[{"host":[pool.domain], "vars":{"{http.request.port}":["", "443"]}}],
            "handle":handle, "terminal":true
        }));
    }
    routes.push(json!({"handle":[{"handler":"static_response", "status_code":404}]}));
    server["routes"] = Value::Array(routes);
    server
}

pub(super) fn render(i: &Ingress, pools: &[Pool<'_>], cert: &str) -> Config {
    let mut config = json!({
        "admin":{"listen":"unix//config/caddy/admin.sock", "config":{"persist":false}}
    });
    // Seed only the local admin endpoint. No default site or port 80 listener.
    if !pools.is_empty() {
        config["apps"] = json!({"http":{"https_port":8443, "servers":{"web":server(i,pools)}}});
        if i.mode() != Mode::Tunnel {
            config["apps"]["tls"] = certificates(i, cert);
        }
    }
    let revision = hex::encode(Sha256::digest(config.to_string()));
    config["@id"] = json!(revision);
    Config {
        revision,
        text: config.to_string(),
    }
}
