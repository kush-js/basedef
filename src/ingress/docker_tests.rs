//! Opt-in tests against the official images. Only publish ephemeral loopback ports.

use super::*;
use crate::agent::test_context;
use std::{env, fs, net::TcpListener, process::Command};

async fn cleanup(ctx: &Context, result: Result<()>) -> Result<()> {
    for name in ["caddy", "haproxy", "origin"] {
        let id = ctx.component(name);
        if result.is_err() && ctx.docker.inspect(&id).await?.is_some() {
            let _ = Command::new("docker").args(["logs", &id]).status();
        }
        ctx.docker.remove(&id).await?;
    }
    result
}

async fn origin(ctx: &Context) -> Result<Vec<String>> {
    let docker = &ctx.docker;
    docker.image(HAPROXY).await?;
    let spec = json!({
        "Image": HAPROXY,
        "Cmd": ["haproxy", "-f", "test.cfg"],
        "HostConfig": {"NetworkMode":"bridge"}
    });
    let id = docker.create(&ctx.component("origin"), spec).await?;
    let mut cfg = String::from(
        "defaults\n    mode http\n    timeout client 5s\n    timeout server 5s\n    timeout connect 1s\n",
    );
    for port in [4000, 4001] {
        writeln!(
            cfg,
            "frontend test{port}\n    bind :{port}\n    http-request return status 200 content-type text/plain lf-string '{port}|%[req.fhdr(X-Forwarded-Proto)]|%[req.fhdr(X-Forwarded-For)]|%[req.fhdr(CF-Connecting-IP)]|%[req.fhdr(Forwarded)]'"
        )?;
    }
    docker
        .put_owned(&id, "/var/lib/haproxy/test.cfg", cfg.as_bytes(), 0o600, 99)
        .await?;
    docker.start(&id).await?;
    let inspect = docker.inspect(&id).await?.unwrap();
    let ip = inspect["NetworkSettings"]["Networks"]["bridge"]["IPAddress"]
        .as_str()
        .unwrap();
    Ok(vec![format!("{ip}:4000"), format!("{ip}:4001")])
}

async fn apply(ctx: &Context, m: &Manifest, port: u16) -> Result<()> {
    m.validate()?;
    let i = m.ingress.as_ref().unwrap();
    let mut spec = proxy_spec(ctx, i);
    spec["HostConfig"]["PortBindings"]["8443/tcp"] =
        json!([{"HostIp":"127.0.0.1","HostPort":port.to_string()}]);
    install_proxy(ctx, m, i, spec).await
}

async fn get(port: u16, ca: &str, host: &str) -> Result<(u16, String)> {
    let response = reqwest::Client::builder()
        .http1_only()
        .no_proxy()
        .add_root_certificate(reqwest::Certificate::from_pem(ca.as_bytes())?)
        .resolve("api.example.org", ([127, 0, 0, 1], port).into())
        .timeout(Duration::from_secs(4))
        .build()?
        .get(format!("https://api.example.org:{port}/"))
        .header("Host", host)
        .header("X-Forwarded-Proto", "http")
        .header("X-Forwarded-For", "192.0.2.1")
        .header("CF-Connecting-IP", "192.0.2.1")
        .header("Forwarded", "for=192.0.2.1")
        .send()
        .await?;
    Ok((response.status().as_u16(), response.text().await?))
}

#[tokio::test]
#[ignore = "requires Docker and both proxy images"]
async fn docker_proxy_switch() -> Result<()> {
    let root_dir = tempfile::tempdir()?;
    let ctx = test_context(root_dir.path())?;
    let result = exercise_switch(&ctx).await;
    cleanup(&ctx, result).await
}

async fn exercise_switch(ctx: &Context) -> Result<()> {
    let servers = origin(ctx).await?;
    ctx.live.write().await.insert("api".into(), servers.clone());
    let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let domain = "api.example.org";
    let cert = ctx.root.join("fullchain.pem");
    let key = ctx.root.join("key.pem");
    let mut m: Manifest = serde_json::from_value(json!({
        "base":ctx.base,"hosts":{"edge":{}},
        "services":{"api":{"hosts":["edge"],"artifact":"nginx","port":4000,"health":{"path":"/ready"}}},
        "ingress":{"hosts":["edge"],"routes":{(domain):"api"},"tls":{
            "certificate_pem":format!("file://{}",cert.display()),"private_key_pem":format!("file://{}",key.display())
        }}
    }))?;
    let first = rcgen::generate_simple_self_signed(vec![domain.to_owned()])?;
    fs::write(&cert, first.cert.pem())?;
    fs::write(&key, first.signing_key.serialize_pem())?;
    apply(ctx, &m, port).await?;
    let caddy = ctx.component("caddy");
    let id = ctx
        .docker
        .inspect(&caddy)
        .await?
        .context("default proxy is not running")?["Id"]
        .clone();
    let (code, a) = get(port, &first.cert.pem(), domain).await?;
    let (_, b) = get(port, &first.cert.pem(), domain).await?;
    ensure!(
        code == 200 && a != b && a.contains("|https|") && !a.contains("192.0.2.1"),
        "bad forwarding or balancing: {code} {a} {b}"
    );
    ensure!(
        get(port, &first.cert.pem(), "other.example.org").await?.0 == 421,
        "accepted SNI/Host mismatch"
    );

    let second = rcgen::generate_simple_self_signed(vec![domain.to_owned()])?;
    fs::write(&key, second.signing_key.serialize_pem())?;
    ensure!(
        apply(ctx, &m, port).await.is_err(),
        "mismatched key accepted"
    );
    ensure!(
        get(port, &first.cert.pem(), domain).await?.0 == 200,
        "lost old certificate"
    );
    fs::write(&cert, second.cert.pem())?;
    ctx.live
        .write()
        .await
        .insert("api".into(), servers[1..].to_vec());
    apply(ctx, &m, port).await?;
    ensure!(
        ctx.docker.inspect(&caddy).await?.unwrap()["Id"] == id,
        "hot reload replaced the proxy"
    );
    let new_ca = second.cert.pem();
    ensure!(
        get(port, &new_ca, domain).await?.1.starts_with("4001|"),
        "failed to switch certificate and pool"
    );

    // An orange-cloud candidate must not commit when its strict-mode
    // audit fails. This uses a deliberately absent file, not a live zone.
    let mut orange = m.clone();
    orange.ingress.as_mut().unwrap().tls.cloudflare = Some(serde_json::from_value(json!({
        "zone_id":"0123456789abcdef0123456789abcdef", "token":format!("file://{}/absent",ctx.root.display())
    }))?);
    let err = apply(ctx, &orange, port).await.unwrap_err();
    ensure!(
        format!("{err:#}").contains("opening agent secret file"),
        "{err:#}"
    );
    ensure!(
        get(port, &new_ca, domain).await?.0 == 200,
        "failed to restore pre-audit config"
    );

    // DNS-only publication with a supplied certificate still requires the
    // provider credential. Restore the serving proxy if it isn't available.
    let mut managed = orange.clone();
    let cf = managed
        .ingress
        .as_mut()
        .unwrap()
        .tls
        .cloudflare
        .as_mut()
        .unwrap();
    cf.proxied = false;
    cf.manage_dns = true;
    managed.ingress.as_mut().unwrap().proxy = Proxy::Haproxy;
    let err = apply(ctx, &managed, port).await.unwrap_err();
    ensure!(
        format!("{err:#}").contains("opening agent secret file"),
        "{err:#}"
    );
    ensure!(
        get(port, &new_ca, domain).await?.0 == 200,
        "lost serving proxy after failed DNS publication"
    );

    // A still-valid cached DNS-01 certificate needs neither a Cloudflare
    // request nor a Caddy DNS plugin. Keep the test chain in staging only.
    let mut dns = orange.clone();
    let t = &mut dns.ingress.as_mut().unwrap().tls;
    t.cloudflare.as_mut().unwrap().proxied = false;
    t.staging = true;
    t.certificate_pem = None;
    t.private_key_pem = None;
    crate::save(
        &ctx.root.join("acme/staging/haproxy.pem"),
        (first.signing_key.serialize_pem() + &first.cert.pem()).as_bytes(),
    )?;
    apply(ctx, &dns, port).await?;
    ensure!(
        get(port, &first.cert.pem(), domain).await?.0 == 200,
        "Caddy did not serve DNS-01 cache"
    );

    m.ingress.as_mut().unwrap().proxy = Proxy::Haproxy;
    apply(ctx, &m, port).await?;
    ensure!(
        ctx.docker.inspect(&caddy).await?.is_none() && get(port, &new_ca, domain).await?.0 == 200,
        "HAProxy handoff failed"
    );
    m.ingress.as_mut().unwrap().proxy = Proxy::Caddy;
    fs::write(&key, first.signing_key.serialize_pem())?;
    ensure!(apply(ctx, &m, port).await.is_err(), "bad switch succeeded");
    ensure!(
        get(port, &new_ca, domain).await?.0 == 200,
        "HAProxy was not restored"
    );
    fs::write(&key, second.signing_key.serialize_pem())?;
    apply(ctx, &m, port).await?;
    ensure!(
        ctx.docker
            .inspect(&ctx.component("haproxy"))
            .await?
            .is_none()
            && get(port, &new_ca, domain).await?.0 == 200,
        "Caddy handoff failed"
    );

    // Test the private listener from the connector namespace, without a
    // public tunnel or credentials. A missing visitor address must fail.
    let i = m.ingress.as_mut().unwrap();
    i.tls = Default::default();
    i.tunnel = Some("env://TUNNEL".into());
    let i = m.ingress.as_ref().unwrap();
    let cfg = i.render(&ctx.agent, &pools(ctx, &m, i).await?, "");
    ctx.docker
        .put_owned(
            &caddy,
            "/config/caddy/live.cfg",
            cfg.text.as_bytes(),
            0o600,
            caddy::UID,
        )
        .await?;
    caddy::reload(ctx, &caddy).await?;
    let curl = [
        "curl",
        "-sS",
        "http://127.0.0.1:8080/",
        "-H",
        "Host: api.example.org",
        "-H",
        "X-Forwarded-Proto: https",
    ];
    let mut args = curl.to_vec();
    args.extend(["-w", "%{http_code}"]);
    ensure!(
        ctx.docker.exec(&caddy, &args).await? == b"400",
        "accepted missing Cloudflare client IP"
    );
    let mut args = curl.to_vec();
    args.extend([
        "-H",
        "CF-Connecting-IP: 192.0.2.3",
        "-H",
        "X-Forwarded-For: 192.0.2.42",
    ]);
    let reply = String::from_utf8(ctx.docker.exec(&caddy, &args).await?)?;
    ensure!(
        reply == "4001|https|192.0.2.3||",
        "unexpected tunnel headers: {reply}"
    );
    remove(ctx).await?;
    ensure!(
        ctx.docker.inspect(&caddy).await?.is_none(),
        "proxy still running after removal"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires tests/acme.sh's private Pebble CA and Docker"]
async fn docker_caddy_acme() -> Result<()> {
    let pebble = env::var("PEBBLE_CONTAINER")?;
    let root = fs::read(env::var("PEBBLE_ROOT")?)?;
    let root_dir = tempfile::tempdir()?;
    let ctx = test_context(root_dir.path())?;
    let result = async {
        let i: Ingress = serde_json::from_value(json!({
            "hosts":["edge"],"routes":{"api.basedef.test":"api","www.basedef.test":"api"},
            "tls":{"staging":true,"email":"ops@basedef.test"}
        }))?;
        i.validate_transport()?;
        let mut spec = proxy_spec(&ctx, &i);
        let mut cfg: Value = serde_json::from_str(
            &i.render(
                &ctx.agent,
                &i.routes
                    .keys()
                    .map(|s| Pool {
                        domain: s,
                        path: None,
                        servers: vec![],
                    })
                    .collect::<Vec<_>>(),
                "",
            )
            .text,
        )?;
        let issuer = &mut cfg["apps"]["tls"]["automation"]["policies"][0]["issuers"][0];
        ensure!(
            issuer["ca"] == instant_acme::LetsEncrypt::Staging.url()
                && issuer["email"] == "ops@basedef.test",
            "staging issuer not applied"
        );
        issuer["ca"] = json!("https://localhost:14000/dir");
        issuer["trusted_roots_pem_files"] = json!(["/config/caddy/pebble.pem"]);
        // Share only the private test CA's namespace. It can dial both DNS
        // names on 8443; neither 443 nor the admin API is exposed on the Host.
        spec["HostConfig"]["NetworkMode"] = json!(format!("container:{pebble}"));
        spec["HostConfig"]
            .as_object_mut()
            .unwrap()
            .remove("PortBindings");
        spec.as_object_mut().unwrap().remove("ExposedPorts");
        ctx.docker.image(caddy::IMAGE).await?;
        let mut initial = None;
        for pass in 0..3 {
            if pass == 2 {
                // Only in this isolated CA: make the previously issued
                // certificates due immediately, rather than waiting months.
                let automation = &mut cfg["apps"]["tls"]["automation"];
                automation["renew_interval"] = json!("2s");
                automation["policies"][0]["renewal_window_ratio"] = json!(1.0);
            }
            let id = ctx
                .docker
                .create(&ctx.component("caddy"), spec.clone())
                .await?;
            ctx.docker
                .put_owned(&id, "/config/caddy/pebble.pem", &root, 0o600, caddy::UID)
                .await?;
            ctx.docker
                .put_owned(
                    &id,
                    "/config/caddy/live.cfg",
                    &serde_json::to_vec(&cfg)?,
                    0o600,
                    caddy::UID,
                )
                .await?;
            ctx.docker.start(&id).await?;
            worker(&ctx, &id, Proxy::Caddy, "").await?;
            timeout(Duration::from_secs(35), caddy::wait_for_tls(&ctx, &id, &i)).await??;
            // Compare certificates actually served to a client, not just
            // files in storage. Renewal should replace the leaf in memory.
            let probe = [
                "curl",
                "-ksSI",
                "--max-time",
                "4",
                "-o",
                "/dev/null",
                "-w",
                "%{certs}",
                "--resolve",
                "api.basedef.test:8443:127.0.0.1",
                "https://api.basedef.test:8443/",
            ];
            let served = ctx.docker.exec(&id, &probe).await?;
            ensure!(!served.is_empty(), "no peer certificate");
            match &initial {
                None => initial = Some(served),
                Some(old) if pass == 1 => {
                    ensure!(*old == served, "reissued valid certificate on replacement")
                }
                Some(old) => timeout(Duration::from_secs(25), async {
                    let mut current = served;
                    while *old == current {
                        sleep(Duration::from_millis(500)).await;
                        current = ctx.docker.exec(&id, &probe).await?;
                    }
                    ensure!(!current.is_empty(), "lost certificate during renewal");
                    Ok::<_, anyhow::Error>(())
                })
                .await
                .context("Caddy did not renew its serving certificate")??,
            }
            ctx.docker.remove(&id).await?;
        }
        Ok(())
    }
    .await;
    let result = cleanup(&ctx, result).await;
    ctx.docker
        .remove_volume(&ctx.component("caddy-staging"))
        .await?;
    result
}
