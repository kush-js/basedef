//! One loopback-published HAProxy and three independent, local Wire Hosts.

use super::*;
use crate::agent::test_context;
use iroh::address_lookup::memory::MemoryLookup;
use std::{cell::Cell, fs, net::Ipv4Addr};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

const DOMAIN: &str = "api.example.org";

async fn api(front: &Context, slot: u8, port: u16) -> Result<(Context, TcpListener)> {
    let host = format!("api-{slot}");
    let root = front.root.join(&host);
    fs::create_dir(&root)?;
    let mut ctx = test_context(&root)?;
    ctx.base.clone_from(&front.base);
    ctx.host = host;
    // Disjoint loopback ranges let each Switchboard bind the same Service port.
    ctx.wire.ip = Ipv4Addr::new(127, 0, slot, 1);
    let listener = TcpListener::bind((ctx.wire.ip, port)).await?;
    ctx.live
        .write()
        .await
        .insert("api".into(), vec![listener.local_addr()?.to_string()]);
    Ok((ctx, listener))
}

async fn serve(listener: TcpListener, host: &str, ready: &Cell<bool>) -> Result<()> {
    let ok = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{host}",
        host.len()
    );
    loop {
        let (mut socket, _) = listener.accept().await?;
        let mut reader = BufReader::new(&mut socket);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            ensure!(
                reader.read_line(&mut headers).await? != 0,
                "incomplete request to {host}"
            );
        }
        // Leave normal traffic working. Only a check of the declared health
        // path, through this Host's own Wire stream, can take it out of rotation.
        let response = if headers.starts_with("GET /health ") && !ready.get() {
            "HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        } else {
            &ok
        };
        socket.write_all(response.as_bytes()).await?;
    }
}

async fn expect_rotation(client: &reqwest::Client, url: &str, expected: [&str; 4]) -> Result<()> {
    let mut matched = 0;
    let mut last = String::new();
    // Allow the active checks to converge, but require consecutive successes
    // and fail immediately on a failed TLS handshake or HTTP error.
    timeout(Duration::from_secs(12), async {
        while matched < expected.len() {
            last = client
                .get(url)
                .header("Host", DOMAIN)
                .send()
                .await?
                .error_for_status()?
                .text()
                .await?;
            if last == expected[matched] {
                matched += 1;
            } else {
                matched = 0;
                sleep(Duration::from_millis(100)).await;
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .with_context(|| format!("expected {expected:?}, last response: {last:?}"))?
}

#[tokio::test]
#[ignore = "requires local Linux Docker and haproxy:3.4-alpine"]
async fn docker_haproxy_iroh_upstream_only() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut front = test_context(root.path())?;
    front.host = "front".into();
    let (one, a) = api(&front, 1, 0).await?;
    let port = a.local_addr()?.port();
    let (two, b) = api(&front, 2, port).await?;
    let hosts = [&front, &one, &two];

    let cert = rcgen::generate_simple_self_signed(vec![DOMAIN.into()])?;
    let pem = cert.cert.pem();
    let chain = front.root.join("fullchain.pem");
    let key = front.root.join("key.pem");
    fs::write(&chain, &pem)?;
    fs::write(&key, cert.signing_key.serialize_pem())?;
    let mut m: Manifest = serde_json::from_value(json!({
        "base":front.base, "hosts":{"front":{}, "api-1":{}, "api-2":{}},
        "wire":{"transport":"iroh"},
        "services":{"api":{"hosts":["api-1","api-2"], "callsign":"api", "artifact":"nginx",
                           "port":port, "health":{"path":"/health"}}},
        "ingress":{"proxy":"haproxy", "upstream_only":true, "hosts":["front"], "routes":{(DOMAIN):"api"},
                   "tls":{"certificate_pem":format!("file://{}", chain.display()),
                          "private_key_pem":format!("file://{}", key.display())}}
    }))?;
    for ctx in hosts {
        m.wire
            .peers
            .insert(ctx.host.clone(), wire::identity(ctx).await?);
    }
    m.validate()?;

    // Only the proxy-facing sockets need to be reachable from Docker.
    let network: Value = front
        .docker
        .request(reqwest::Method::GET, "/networks/bridge")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let bridge: Ipv4Addr = network["IPAM"]["Config"][0]["Gateway"]
        .as_str()
        .context("missing Docker bridge gateway")?
        .parse()?;
    ensure!(
        bridge.is_private(),
        "expected a private Docker bridge, got {bridge}"
    );
    let lookup = MemoryLookup::new();
    for ctx in hosts {
        ctx.switchboard
            .lock()
            .await
            .apply_loopback(ctx, &m, bridge, &lookup)
            .await?;
    }

    let ready_one = Cell::new(true);
    let ready_two = Cell::new(true);
    let name = front.component("haproxy");
    let exercise = async {
        let ingress = m.ingress.as_ref().unwrap();
        let mut spec = proxy_spec(&front, ingress);
        spec["HostConfig"]["PortBindings"]["8443/tcp"] =
            json!([{"HostIp":"127.0.0.1","HostPort":""}]);
        install_proxy(&front, &m, ingress, spec).await?;
        let info = front
            .docker
            .inspect(&name)
            .await?
            .context("missing HAProxy")?;
        let tls_port: u16 = info["NetworkSettings"]["Ports"]["8443/tcp"][0]["HostPort"]
            .as_str()
            .context("missing loopback port")?
            .parse()?;
        let url = format!("https://{DOMAIN}:{tls_port}/");
        let client = reqwest::Client::builder()
            .http1_only()
            .no_proxy()
            .add_root_certificate(reqwest::Certificate::from_pem(pem.as_bytes())?)
            .resolve(DOMAIN, ([127, 0, 0, 1], tls_port).into())
            .timeout(Duration::from_secs(4))
            .build()?;
        let balanced = ["api-1", "api-2", "api-1", "api-2"];
        expect_rotation(&client, &url, balanced).await?;
        ready_one.set(false);
        expect_rotation(&client, &url, ["api-2"; 4]).await?;
        ready_one.set(true);
        expect_rotation(&client, &url, balanced).await
    };
    let result = tokio::select! {
        r = serve(a, &one.host, &ready_one) => r,
        r = serve(b, &two.host, &ready_two) => r,
        r = exercise => r,
    };
    front.docker.remove(&name).await?;
    for ctx in hosts {
        ctx.switchboard.lock().await.close_iroh().await;
    }
    result
}
