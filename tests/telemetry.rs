//! Real application logs, with no Deploy output sink, registry, or published port.

use anyhow::{Context, Result, bail, ensure};
use opentelemetry_proto::tonic::{
    collector::logs::v1::ExportLogsServiceRequest,
    common::v1::{AnyValue, KeyValue, any_value::Value},
};
use prost::Message;
use std::{
    collections::HashSet,
    env, fs,
    net::{Ipv4Addr, SocketAddr},
    process::Command,
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::{interval, sleep, timeout},
};

const BD: &str = env!("CARGO_BIN_EXE_basedef");
const ROTATING: &str =
    "logging: {driver: local, options: {max-size: '1m', max-file: '2'}, otel: *sink}";

struct Project {
    home: TempDir,
    base: String,
    nonce: String,
}

impl Project {
    fn command(&self, program: &str) -> Command {
        let mut cmd = Command::new(program);
        cmd.current_dir(self.home.path())
            .env_clear()
            .env("HOME", self.home.path())
            .env("PATH", env::var_os("PATH").unwrap_or_default())
            .env("DOCKER_HOST", "unix:///var/run/docker.sock");
        cmd
    }

    async fn run(&self, program: &str, args: &[&str]) -> Result<String> {
        let mut cmd = tokio::process::Command::from(self.command(program));
        cmd.args(args).kill_on_drop(true);
        let output = timeout(Duration::from_secs(30), cmd.output())
            .await
            .with_context(|| format!("timeout running {program} {args:?}"))??;
        let mut stdout = String::from_utf8(output.stdout)?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        ensure!(
            !stdout.contains(&self.nonce) && !stderr.contains(&self.nonce),
            "credential disclosed by {program}"
        );
        ensure!(
            output.status.success(),
            "{program} {args:?}: {}: {stderr}",
            output.status
        );
        stdout.truncate(stdout.trim_end().len());
        Ok(stdout)
    }

    fn manifest(&self, endpoint: &str, logging: &str) -> Result<()> {
        // The shell is PID 1. Feed it through a FIFO: docker exec's own stdout
        // would go to the caller instead of the container's Docker log.
        let base = &self.base;
        fs::write(
            self.home.path().join("basedef/basedef.yml"),
            format!(
                r#"base: {base}
hosts: {{dev: {{address: local}}}}
boot: {{drain: 0, retain: 2, stop_timeout: 1}}
logging:
  otel: &sink
    endpoint: {endpoint}
    headers: {{Authorization: 'dotenv://OTEL_AUTH'}}
services:
  speaker:
    artifact: bd-{base}:v1
    hosts: [dev]
    {logging}
    cmd:
      - sh
      - -ec
      - |
        trap 'exit 0' TERM QUIT
        test -p /tmp/input || mkfifo /tmp/input
        while read -r message; do
          echo "$message stdout"
          echo "$message stderr" >&2
        done <> /tmp/input
"#
            ),
        )?;
        Ok(())
    }

    async fn speaker(&self) -> Result<String> {
        let id = self
            .run(
                "docker",
                &[
                    "ps",
                    "-q",
                    "--no-trunc",
                    "--filter",
                    &format!("label=basedef.base={}", self.base),
                    "--filter",
                    "label=basedef.service=speaker",
                ],
            )
            .await?;
        ensure!(id.lines().count() == 1, "expected one running speaker");
        Ok(id)
    }

    async fn say(&self, id: &str, marker: &str) -> Result<()> {
        self.run(
            "docker",
            &[
                "exec",
                id,
                "sh",
                "-ec",
                r#"while ! test -p /tmp/input; do sleep 0.1; done; echo "$1" > /tmp/input"#,
                "sh",
                marker,
            ],
        )
        .await?;
        Ok(())
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        // Stop reconciliation first. Also remove retained or rejected candidates
        // if an assertion or a subprocess failed during rollout.
        let prefix = format!("bd-{}", self.base);
        let docker = |args: &[&str]| {
            self.command("timeout")
                .args(["-k", "2", "10", "docker"])
                .args(args)
                .output()
        };
        let _ = docker(&["rm", "-fv", &format!("{prefix}-agent")]);
        if let Ok(list) = docker(&[
            "ps",
            "-aq",
            "--no-trunc",
            "--filter",
            &format!("label=basedef.base={}", self.base),
        ]) {
            for id in String::from_utf8_lossy(&list.stdout).lines() {
                let _ = docker(&["rm", "-fv", id]);
            }
        }
        let _ = docker(&["network", "rm", &prefix, &format!("{prefix}-wire")]);
        let _ = docker(&["volume", "rm", &format!("{prefix}-state")]);
        let _ = docker(&[
            "image",
            "rm",
            &format!("basedef-agent:{}", self.base),
            &format!("{prefix}:v1"),
            &format!("{prefix}:v2"),
        ]);
    }
}

fn text(value: Option<&AnyValue>) -> Result<&str> {
    match value.and_then(|v| v.value.as_ref()) {
        Some(Value::StringValue(s)) => Ok(s),
        _ => bail!("expected OTLP string"),
    }
}

fn attr<'a>(attrs: &'a [KeyValue], key: &str) -> Result<&'a str> {
    text(
        attrs
            .iter()
            .find(|a| a.key == key)
            .and_then(|a| a.value.as_ref()),
    )
    .with_context(|| format!("missing or invalid {key}"))
}

async fn request(socket: TcpStream, project: &Project) -> Result<(bool, ExportLogsServiceRequest)> {
    let mut reader = BufReader::new(socket).take(1024 * 1024);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        ensure!(
            reader.read_line(&mut headers).await? != 0,
            "incomplete request"
        );
    }
    ensure!(
        headers.starts_with("POST /tenant/v1/logs HTTP/1.1\r\n"),
        "wrong OTLP method or path"
    );
    let header = |name: &str| {
        headers
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim())
            .with_context(|| format!("missing {name} header"))
    };
    ensure!(
        header("content-type")? == "application/x-protobuf",
        "expected OTLP protobuf"
    );
    let auth = header("authorization")?;
    let rotated = auth == format!("Bearer {}-second", project.nonce);
    ensure!(
        rotated || auth == format!("Bearer {}-first", project.nonce),
        "wrong authorization value"
    );
    let size = header("content-length")?.parse::<usize>()?;
    ensure!(size as u64 <= reader.limit(), "oversized export");
    let mut body = vec![0; size];
    reader.read_exact(&mut body).await?;
    ensure!(
        !body
            .windows(project.nonce.len())
            .any(|w| w == project.nonce.as_bytes()),
        "credential in OTLP payload"
    );
    let logs = ExportLogsServiceRequest::decode(&body[..])?;
    // The successful ExportLogsServiceResponse has an empty protobuf encoding.
    reader.into_inner().into_inner().write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/x-protobuf\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
    Ok((rotated, logs))
}

struct Event {
    phase: String,
    stream: String,
    container: String,
    version: String,
    rotated: bool,
}

async fn collect(project: &Project, listener: TcpListener, tx: mpsc::Sender<Event>) -> Result<()> {
    let mut seen = HashSet::new();
    loop {
        let (socket, _) = listener.accept().await?;
        let (rotated, logs) = timeout(Duration::from_secs(3), request(socket, project)).await??;
        for group in logs.resource_logs {
            let attrs = &group.resource.context("missing resource")?.attributes;
            ensure!(
                attr(attrs, "basedef.base")? == project.base
                    && attr(attrs, "host.name")? == "dev"
                    && attr(attrs, "service.name")? == "speaker",
                "incorrect workload identity"
            );
            for log in group
                .scope_logs
                .into_iter()
                .flat_map(|scope| scope.log_records)
            {
                let body = text(log.body.as_ref())?;
                let (marker, stream) = body.rsplit_once(' ').context("missing speaker stream")?;
                let (phase, _) = marker.split_once(':').context("missing speaker marker")?;
                ensure!(
                    matches!(stream, "stdout" | "stderr")
                        && attr(&log.attributes, "log.iostream")? == stream,
                    "wrong Docker stream"
                );
                ensure!(log.time_unix_nano > 0, "missing application timestamp");
                ensure!(
                    !matches!(phase, "retired" | "disabled"),
                    "forwarded logs from {phase} speaker"
                );
                ensure!(
                    seen.insert(body.to_owned()),
                    "replayed {phase} history on {stream}"
                );
                tx.send(Event {
                    phase: phase.into(),
                    stream: stream.into(),
                    rotated,
                    container: attr(attrs, "container.id")?.into(),
                    version: attr(attrs, "service.version")?.into(),
                })
                .await?;
            }
        }
    }
}

// Emit fresh, uniquely numbered lines until the live reader attaches. Do not
// require startup backfill, a particular batch size, or stream ordering.
async fn streams(
    p: &Project,
    rx: &mut mpsc::Receiver<Event>,
    phase: &str,
    container: &str,
    version: &str,
    rotated: bool,
) -> Result<()> {
    let mut tick = interval(Duration::from_secs(1));
    let mut attempt = 0;
    let mut received = HashSet::new();
    timeout(Duration::from_secs(15), async {
        while received.len() != 2 {
            tokio::select! {
                _ = tick.tick() => {
                    attempt += 1;
                    p.say(container, &format!("{phase}:{attempt}")).await?;
                }
                event = rx.recv() => {
                    let event = event.context("collector closed")?;
                    if event.phase == phase {
                        ensure!(event.container == container && event.version == version, "wrong Release or container after {phase}");
                        ensure!(event.rotated == rotated, "stale authorization after {phase}");
                        received.insert(event.stream);
                    }
                }
            }
        }
        Ok(())
    }).await.with_context(|| format!("timed out waiting for both streams after {phase}"))?
}

async fn exercise(p: &Project, addr: SocketAddr, mut rx: mpsc::Receiver<Event>) -> Result<()> {
    let prefix = format!("bd-{}", p.base);
    let agent = format!("{prefix}-agent");
    for tag in ["v1", "v2"] {
        p.run(
            "docker",
            &["tag", "nginx:alpine", &format!("{prefix}:{tag}")],
        )
        .await?;
    }
    fs::create_dir(p.home.path().join("basedef"))?;
    let secrets = p.home.path().join("basedef/secrets");
    fs::write(&secrets, format!("OTEL_AUTH='Bearer {}-first'\n", p.nonce))?;
    let endpoint = format!("http://{addr}/tenant");
    p.manifest(&endpoint, "")?;
    p.run(BD, &["setup", "--offline", "--local-image"]).await?;
    let first = p.speaker().await?;
    let default_driver = p
        .run("docker", &["info", "-f", "{{.LoggingDriver}}"])
        .await?;
    let installed = p
        .run(
            "docker",
            &["inspect", "-f", "{{.HostConfig.LogConfig.Type}}", &first],
        )
        .await?;
    ensure!(
        installed == default_driver,
        "OTLP overrode Docker's default driver"
    );
    streams(p, &mut rx, "setup", &first, "v1", false).await?;
    let logs = p.run(BD, &["logs", "speaker", "--grep", "setup:"]).await?;
    ensure!(
        logs.contains(" stdout") && logs.contains(" stderr"),
        "CLI lost application logs"
    );
    p.run(
        "docker",
        &[
            "cp",
            &format!("{agent}:/state/manifest.json"),
            "applied.json",
        ],
    )
    .await?;
    ensure!(
        !fs::read_to_string(p.home.path().join("applied.json"))?.contains(&p.nonce),
        "credential in Host Manifest"
    );

    fs::remove_file(&secrets)?;
    p.run("docker", &["restart", "-t", "4", &agent]).await?;
    streams(p, &mut rx, "restart", &first, "v1", false).await?;

    // Only the secret changes. The running container must not be replaced and
    // the existing follower must not keep sending with its original header.
    fs::write(&secrets, format!("OTEL_AUTH='Bearer {}-second'\n", p.nonce))?;
    p.run(BD, &["manifest", "apply"]).await?;
    streams(p, &mut rx, "reapply", &first, "v1", true).await?;

    // An explicit signal path must not get a second /v1/logs suffix.
    let endpoint = format!("{endpoint}/v1/logs");
    p.manifest(&endpoint, ROTATING)?;
    p.run(BD, &["manifest", "apply"]).await?;
    p.run(BD, &["deploy", "--local-image", "--version", "v2"])
        .await?;
    let second = p.speaker().await?;
    ensure!(first != second, "Deploy did not replace the speaker");
    let driver = p.run("docker", &["inspect", "-f", r#"{{.HostConfig.LogConfig.Type}} {{index .HostConfig.LogConfig.Config "max-size"}} {{index .HostConfig.LogConfig.Config "max-file"}}"#, &second]).await?;
    ensure!(driver == "local 1m 2", "missing Docker rotation settings");

    // Bring the retained container back outside basedef to expose stale readers.
    p.run("docker", &["start", &first]).await?;
    p.say(&first, "retired:1").await?;
    streams(p, &mut rx, "replacement", &second, "v2", true).await?;

    p.manifest(&endpoint, "logging: {}")?;
    p.run(BD, &["manifest", "apply"]).await?;
    p.say(&second, "disabled:1").await?;
    sleep(Duration::from_secs(2)).await;
    ensure!(
        p.run("docker", &["logs", &first])
            .await?
            .contains("retired:1 stdout"),
        "retired speaker did not emit"
    );
    let logs = p.run(BD, &["logs", "speaker"]).await?;
    ensure!(
        logs.contains("replacement:") && logs.contains("disabled:1 stderr"),
        "CLI lost logs after disabling forwarding"
    );
    p.manifest(&endpoint, ROTATING)?;
    p.run(BD, &["manifest", "apply"]).await?;
    p.say(&first, "retired:2").await?;
    streams(p, &mut rx, "reenabled", &second, "v2", true).await
}

#[tokio::test]
#[ignore = "requires a local Linux Docker Engine and cached nginx:alpine"]
async fn application_logs_follow_the_active_release() -> Result<()> {
    let project = Project {
        home: tempfile::tempdir()?,
        base: format!("telemetry-{:032x}", rand::random::<u128>()),
        nonce: format!("{:032x}", rand::random::<u128>()),
    };
    let network = format!("bd-{}", project.base);
    project
        .run(
            "docker",
            &[
                "network",
                "create",
                "--internal",
                "--label",
                &format!("basedef.base={}", project.base),
                &network,
            ],
        )
        .await?;
    let gateway = project
        .run(
            "docker",
            &[
                "network",
                "inspect",
                "-f",
                "{{(index .IPAM.Config 0).Gateway}}",
                &network,
            ],
        )
        .await?;
    let listener = TcpListener::bind((gateway.parse::<Ipv4Addr>()?, 0)).await?;
    let addr = listener.local_addr()?;
    let (tx, rx) = mpsc::channel(32);
    tokio::select! {
        result = collect(&project, listener, tx) => result,
        result = exercise(&project, addr, rx) => result,
    }
}
