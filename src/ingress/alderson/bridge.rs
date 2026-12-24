//! Translate proxy metadata to Alderson events without moving application requests.

use super::SOCKET;
use crate::manifest::ingress::AldersonMode;
use anyhow::{Context as _, Result, ensure};
use bytes::Bytes;
use http::{Method, StatusCode, Uri};
use http_body_util::Empty;
use hyper::{Request, Response, body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::Deserialize;
use serde_json::json;
use std::{
    convert::Infallible, fs, net::IpAddr, os::unix::fs::PermissionsExt, path::Path, sync::Arc,
    time::Duration,
};
use tokio::{
    net::UnixListener,
    process::Command,
    signal::unix::{SignalKind, signal},
    sync::{Semaphore, mpsc, oneshot},
    time::timeout,
};

const SCORER_HEALTH: &str = "http://127.0.0.1:8080/healthz";
const SCORER_EVENTS: &str = "http://127.0.0.1:8080/v1/score";
const SCORE_TIMEOUT: Duration = Duration::from_millis(50);
const VERDICT_TIMEOUT: Duration = Duration::from_millis(65);

#[derive(Deserialize)]
struct Metadata {
    method: String,
    path: String,
    route: String,
    client: IpAddr,
}

impl Metadata {
    fn parse(uri: &Uri) -> Option<Self> {
        let fields: Self = serde_urlencoded::from_str(uri.query()?).ok()?;
        (fields.method.len() <= 24
            && Method::from_bytes(fields.method.as_bytes()).is_ok()
            && fields.path.starts_with('/')
            && fields.path.len() <= 2048
            && !fields.path.chars().any(char::is_control)
            && !fields.route.is_empty()
            && fields.route.len() <= 253
            && fields
                .route
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b".-".contains(&b)))
        .then_some(fields)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Tier {
    Allow,
    Allowlisted,
    Watch,
    Verify,
    IncidentPage,
    AutoBlock,
}

#[derive(Deserialize)]
struct Decision {
    tier: Tier,
}

struct Check {
    metadata: Metadata,
    verdict: Option<oneshot::Sender<StatusCode>>,
}

async fn score(client: &reqwest::Client, check: &Check) -> Result<Tier> {
    let metadata = &check.metadata;
    let response = client
        .post(SCORER_EVENTS)
        .json(&json!({
            "raw":format!("{} {} HTTP/1.1", metadata.method, metadata.path),
            "entity_id":metadata.client.to_string(), "tenant_id":metadata.route,
            "surface":"http_waf", "entity_role":"external_ip",
        }))
        .send()
        .await?;
    ensure!(
        response.status() == StatusCode::OK,
        "Alderson did not score the event"
    );
    Ok(response.json::<Decision>().await?.tier)
}

fn verdict(tier: Tier, enforce: bool, route: &str) -> StatusCode {
    let (tier, deny) = match tier {
        Tier::AutoBlock => ("auto_block", enforce),
        Tier::IncidentPage => ("incident_page", false),
        Tier::Verify => ("verify", false),
        Tier::Allow | Tier::Allowlisted | Tier::Watch => return StatusCode::NO_CONTENT,
    };
    eprintln!(
        "{}",
        json!({"level":"warn", "event":"alderson_finding", "tier":tier,
        "route":route, "blocked":deny})
    );
    if deny {
        StatusCode::FORBIDDEN
    } else {
        StatusCode::NO_CONTENT
    }
}

async fn score_checks(client: reqwest::Client, mut checks: mpsc::Receiver<Check>) {
    let mut unavailable = false;
    // One ordered worker avoids flooding ONNX and keeps actor history in proxy arrival order.
    while let Some(mut check) = checks.recv().await {
        if check
            .verdict
            .as_ref()
            .is_some_and(oneshot::Sender::is_closed)
        {
            continue;
        }
        let score = score(&client, &check).await;
        if unavailable != score.is_err() {
            unavailable = score.is_err();
            eprintln!(
                "{}",
                json!({"level":if unavailable { "warn" } else { "info" },
                "event":if unavailable { "alderson_score_unavailable" } else { "alderson_score_recovered" }})
            );
        }
        let reply = check.verdict.take().filter(|reply| !reply.is_closed());
        let status = score.map_or(StatusCode::SERVICE_UNAVAILABLE, |tier| {
            verdict(tier, reply.is_some(), &check.metadata.route)
        });
        if let Some(reply) = reply {
            let _ = reply.send(status);
        }
    }
}

async fn check(
    request: Request<Incoming>,
    jobs: mpsc::Sender<Check>,
    client: reqwest::Client,
) -> Result<Response<Empty<Bytes>>, Infallible> {
    let (parts, _) = request.into_parts();
    let status = async {
        if parts.method != Method::GET {
            return StatusCode::METHOD_NOT_ALLOWED;
        }
        let mode = match parts.uri.path() {
            "/ready" => {
                return if client
                    .get(SCORER_HEALTH)
                    .send()
                    .await
                    .is_ok_and(|response| response.status() == StatusCode::OK)
                {
                    StatusCode::NO_CONTENT
                } else {
                    StatusCode::SERVICE_UNAVAILABLE
                };
            }
            "/shadow" => AldersonMode::Shadow,
            "/enforce" => AldersonMode::Enforce,
            _ => return StatusCode::NOT_FOUND,
        };
        let Some(metadata) = Metadata::parse(&parts.uri) else {
            return StatusCode::BAD_REQUEST;
        };
        let (reply, result) = if mode == AldersonMode::Enforce {
            let (send, recv) = oneshot::channel();
            (Some(send), Some(recv))
        } else {
            (None, None)
        };
        if jobs
            .try_send(Check {
                metadata,
                verdict: reply,
            })
            .is_err()
        {
            return StatusCode::SERVICE_UNAVAILABLE;
        }
        match result {
            None => StatusCode::NO_CONTENT,
            Some(result) => timeout(VERDICT_TIMEOUT, result)
                .await
                .ok()
                .and_then(std::result::Result::ok)
                .unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
        }
    }
    .await;
    let mut response = Response::new(Empty::new());
    *response.status_mut() = status;
    Ok(response)
}

async fn listen(
    socket: UnixListener,
    jobs: mpsc::Sender<Check>,
    client: reqwest::Client,
) -> Result<()> {
    let permits = Arc::new(Semaphore::new(64));
    loop {
        let (stream, _) = socket.accept().await?;
        let Ok(permit) = permits.clone().try_acquire_owned() else {
            continue;
        };
        let jobs = jobs.clone();
        let client = client.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let _ = http1::Builder::new()
                .keep_alive(false)
                .max_buf_size(8192)
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(1))
                .serve_connection(
                    TokioIo::new(stream),
                    service_fn(move |r| check(r, jobs.clone(), client.clone())),
                )
                .await;
        });
    }
}

pub(crate) async fn run(ready: bool) -> Result<()> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(SCORE_TIMEOUT);
    if ready {
        let status = client
            .unix_socket(SOCKET)
            .build()?
            .get("http://localhost/ready")
            .timeout(Duration::from_secs(1))
            .send()
            .await?
            .status();
        ensure!(status == StatusCode::NO_CONTENT, "Alderson is not ready");
        return Ok(());
    }
    let client = client.build()?;
    let mut stop = signal(SignalKind::terminate())?;
    let mut child = Command::new("/usr/local/bin/aldersond")
        .args([
            "--bundle",
            "/models/onnx",
            "--threads",
            "1",
            "--workers",
            "1",
        ])
        .kill_on_drop(true)
        .spawn()
        .context("start aldersond")?;
    // Only the proxy and this managed container can mount this volume. The
    // proxy engines use different unprivileged UIDs and only mount it read-only.
    if Path::new(SOCKET).try_exists()? {
        fs::remove_file(SOCKET)?;
    }
    let socket = UnixListener::bind(SOCKET)?;
    fs::set_permissions(SOCKET, fs::Permissions::from_mode(0o666))?;
    let (send, recv) = mpsc::channel(128);
    tokio::select! {
        result = listen(socket, send, client.clone()) => result,
        status = child.wait() => anyhow::bail!("aldersond exited with {}", status?),
        _ = score_checks(client, recv) => anyhow::bail!("Alderson scoring bridge stopped"),
        _ = stop.recv() => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_keeps_escaped_path_and_rejects_ambiguous_identity() -> Result<()> {
        let uri: Uri =
            "/shadow?method=POST&path=%2Fone%26two&route=api.example.org&client=2001%3Adb8%3A%3A1"
                .parse()?;
        let event = Metadata::parse(&uri).context("missing metadata")?;
        assert_eq!(event.path, "/one&two");
        assert_eq!(event.method, "POST");
        assert_eq!(event.client.to_string(), "2001:db8::1");
        let duplicate: Uri = format!("{uri}&client=127.0.0.1").parse()?;
        assert!(Metadata::parse(&duplicate).is_none());
        let invalid: Uri =
            "/shadow?method=GET&path=%2Fa%0Ab&route=api.example.org&client=192.0.2.5".parse()?;
        assert!(Metadata::parse(&invalid).is_none());
        Ok(())
    }

    #[test]
    fn only_an_enforced_auto_block_denies() {
        assert_eq!(
            verdict(Tier::AutoBlock, false, "api.example.org"),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            verdict(Tier::AutoBlock, true, "api.example.org"),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            verdict(Tier::IncidentPage, true, "api.example.org"),
            StatusCode::NO_CONTENT
        );
    }
}
