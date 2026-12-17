//! Operator integration: real CLI, isolated shell hooks, no Docker daemon or external collector.
#![cfg(unix)]

use opentelemetry_proto::tonic::{
    collector::logs::v1::ExportLogsServiceRequest,
    common::v1::{AnyValue, KeyValue, any_value::Value},
    logs::v1::LogRecord,
};
use prost::Message;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::Duration,
};
use tempfile::{TempDir, tempdir};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

const PROJECT: &str = "base: lab
hosts: {edge: {address: local}}
services:
  api:
    hosts: [edge]
    artifact: registry.test/team/api:v1
    builder: {args: {LABEL: private-build-argument}}
accessories:
  db: {hosts: [edge], artifact: db:v3}
registry: {server: registry.test, username: builder, password: 'env://BUILDER_AUTH'}
aliases:
  ship: [redeploy, api]
  shell: [service, exec, api, cat]
";

fn executable(path: &Path, script: &str) {
    fs::write(path, format!("#!/bin/sh\nset -eu\n{script}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn project(output: &str) -> TempDir {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("basedef/hooks")).unwrap();
    fs::write(
        root.join("basedef/basedef.yml"),
        format!("{PROJECT}output:\n{output}\n"),
    )
    .unwrap();
    executable(
        &root.join("docker"),
        r#"
case "$1" in
  exec) IFS= read -r body || :; printf '%s\n' "$body" >>request; echo 'Host progress' ;;
  buildx) echo 'build progress' >&2 ;;
  login) IFS= read -r password || :; echo 'registry session' ;;
  *) exit 10 ;;
esac"#,
    );
    dir
}

fn cli(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_basedef"));
    command
        .env_clear()
        .env("HOME", root)
        .env("PATH", root)
        .current_dir(root)
        .args(args);
    command
}

fn logs(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect()
}

#[test]
fn a_failed_alias_keeps_console_streams_and_private_unique_logs() {
    let dir = project("  file: {path: reports/deploys}");
    let root = dir.path();
    executable(
        &root.join("basedef/hooks/pre-deploy"),
        r#"
echo 'hook stdout'
echo "$GITHUB_TOKEN"
echo "$BUILDER_AUTH"
printf 'hook stderr' >&2
exit 12"#,
    );
    for _ in 0..2 {
        let result = cli(root, &["ship"])
            .env("GITHUB_TOKEN", "ci-private")
            .env("BUILDER_AUTH", "registry-private")
            .output()
            .unwrap();
        assert!(!result.status.success());
        let stdout = String::from_utf8(result.stdout).unwrap();
        let stderr = String::from_utf8(result.stderr).unwrap();
        assert!(
            stdout.contains("api: registry.test/team/api:v1") && stdout.contains("hook stdout")
        );
        assert!(stderr.contains("hook stderr") && stderr.contains("hook pre-deploy"));
    }
    // A rejected hook still needs to unwind its reservation. No rollout or
    // configuration request may reach the Host.
    for line in fs::read_to_string(root.join("request")).unwrap().lines() {
        let request: serde_json::Value = serde_json::from_str(line).unwrap();
        assert!(request.get("DeployLock").is_some());
    }
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&root.join("reports")), 0o700);
    assert_eq!(mode(&root.join("reports/deploys")), 0o700);
    let files = logs(&root.join("reports/deploys"));
    assert_eq!(files.len(), 2);
    for path in files {
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(name.contains("-redeploy-") && name.ends_with(".log"));
        assert_eq!(mode(&path), 0o600);
        let log = fs::read_to_string(path).unwrap();
        for progress in [
            "registry.test/team/api:v1",
            "hook pre-deploy",
            "hook stdout",
            "hook stderr",
            "redeploy failed",
        ] {
            assert!(log.contains(progress), "missing {progress}");
        }
        assert!(!log.contains("ci-private") && !log.contains("registry-private"));
    }
}

#[test]
fn apply_keeps_output_operator_only_and_non_deploy_commands_do_not_open_sinks() {
    let dir = project(
        "  file: {path: logs}\n  otel:\n    endpoint: http://127.0.0.1:0\n    headers: {Authorization: 'env://OPERATOR_HEADER'}",
    );
    let root = dir.path();
    let manifest = cli(root, &["manifest"])
        .env("OPERATOR_HEADER", "not-public")
        .output()
        .unwrap();
    let text = String::from_utf8(manifest.stdout).unwrap();
    assert!(text.contains("env://OPERATOR_HEADER") && !text.contains("not-public"));
    for args in [
        &["manifest", "check"][..],
        &["status"],
        &["service", "logs", "api"],
        &["shell"],
        &["registry", "login"],
        &["secrets", "check"],
    ] {
        let result = cli(root, args)
            .env("BUILDER_AUTH", "registry-private")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(!String::from_utf8_lossy(&result.stderr).contains("output.otel"));
    }
    let auth = cli(root, &["auth", "token", "--service", "missing"])
        .output()
        .unwrap();
    assert!(!auth.status.success());
    assert!(!root.join("logs").exists());
    let result = cli(root, &["manifest", "apply"]).output().unwrap();
    assert!(result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("output.otel"));
    let requests = fs::read_to_string(root.join("request")).unwrap();
    let request = requests.lines().next_back().unwrap();
    let json: serde_json::Value = serde_json::from_str(request).unwrap();
    let apply = &json["Apply"];
    assert_eq!(apply["manifest"]["base"], "lab");
    assert!(apply["manifest"].get("output").is_none());
    assert!(!request.contains("OPERATOR_HEADER"));
    let log = fs::read_to_string(&logs(&root.join("logs"))[0]).unwrap();
    assert!(log.contains("[edge] Host progress") && log.contains("manifest apply succeeded"));
    assert!(!log.contains("private-build-argument"));
}

#[test]
fn operation_selection_covers_rollouts_and_builds_without_logging_registry_sessions() {
    let dir = project("  file: {path: logs}");
    let root = dir.path();
    for args in [
        &["deploy", "api", "-P"][..],
        &["app", "boot", "api"],
        &["service", "reboot", "api"],
        &["accessory", "boot", "db"],
        &["accessory", "reboot", "db"],
        &["build", "pull", "api"],
        &["build", "push", "api", "--version", "v4"],
        &["build", "deliver", "api", "--version", "v4"],
        &["rollback", "v1"],
    ] {
        let output = cli(root, args)
            .env("BUILDER_AUTH", "registry-private")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let setup = cli(root, &["setup", "missing"]).output().unwrap();
    assert!(!setup.status.success());
    let files = logs(&root.join("logs"));
    let all: String = files
        .iter()
        .map(|path| fs::read_to_string(path).unwrap())
        .collect();
    for command in [
        "deploy",
        "service boot",
        "service reboot",
        "accessory boot",
        "accessory reboot",
        "build pull",
        "build push",
        "build deliver",
        "rollback",
    ] {
        assert!(
            all.contains(&format!("basedef {command} succeeded")),
            "{command}"
        );
    }
    assert!(all.contains("setup failed") && all.contains("[edge] deploying db"));
    assert!(!all.contains("registry session") && !all.contains("private-build-argument"));
}

#[test]
fn machine_output_survives_hook_stdout_and_closed_stdin() {
    for capture in ["  file: {path: logs}", "  {}"] {
        let dir = project(capture);
        let root = dir.path();
        executable(
            &root.join("basedef/hooks/pre-deploy"),
            "if read -r line; then exit 17; fi\necho 'hook output, not a JSON record'",
        );
        let output = cli(root, &["--json", "deploy", "api", "-P", "--skip-apply"])
            .stdin(fs::File::open(root.join("basedef/basedef.yml")).unwrap())
            .output()
            .unwrap();
        let data: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(data["ok"], true, "{data}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("hook output, not a JSON record"));
        if capture.contains("file") {
            let log = fs::read_to_string(&logs(&root.join("logs"))[0]).unwrap();
            assert!(log.contains("hook output, not a JSON record"));
            assert!(!log.contains('\x1b'));
        }
    }
}

#[test]
fn build_output_does_not_change_git_selection_or_enter_the_build_context() {
    let dir = project("  file: {path: journal}");
    let root = dir.path();
    executable(
        &root.join("git"),
        r#"
case "$1" in
  rev-parse) echo abc123 ;;
  status) if test -d journal; then echo '?? journal'; fi ;;
  *) exit 9 ;;
esac"#,
    );
    executable(
        &root.join("docker"),
        r#"
test ! -d journal
printf '%080000d\n' 1 >&2
echo 'build progress'
printf 'Buildx finished' >&2"#,
    );
    let result = cli(root, &["build", "dev", "api"]).output().unwrap();
    assert!(result.status.success());
    let stdout = String::from_utf8(result.stdout).unwrap();
    assert!(stdout.contains("build progress") && stdout.contains("api:abc123"));
    assert!(!stdout.contains("dirty"));
    assert!(result.stderr.len() > 80_000 && result.stderr.ends_with(b"Buildx finished"));
    let log = fs::read_to_string(&logs(&root.join("journal"))[0]).unwrap();
    assert!(log.contains("build progress") && log.contains("Buildx finished"));
    assert!(log.contains("line omitted") && log.contains("build dev succeeded"));
}

#[test]
fn invalid_output_stops_before_running_hooks_or_creating_files() {
    for output in [
        "  file: {path: ' '}",
        "  file: {path: logs, unsupported: true}",
        "  files: {path: logs}",
        "  file: {path: logs}\n  otel: {endpoint: 'http://127.0.0.1:0', headers: {Authorization: private-literal}}",
    ] {
        let dir = project(output);
        let root = dir.path();
        executable(&root.join("basedef/hooks/pre-deploy"), "echo ran >hook");
        let result = cli(root, &["ship"]).output().unwrap();
        assert!(!result.status.success());
        assert!(!String::from_utf8_lossy(&result.stderr).contains("private-literal"));
        assert!(!root.join("logs").exists() && !root.join("hook").exists());
    }
}

fn text(value: &Option<AnyValue>) -> &str {
    let Some(Value::StringValue(s)) = &value.as_ref().unwrap().value else {
        panic!("expected a string")
    };
    s
}

fn attribute<'a>(values: &'a [KeyValue], key: &str) -> &'a str {
    text(&values.iter().find(|v| v.key == key).unwrap().value)
}

// Serve every batch until the CLI finishes flushing. No traffic leaves loopback.
async fn collect(
    listener: TcpListener,
    command: Command,
    reject: bool,
) -> (Output, Vec<LogRecord>) {
    let mut records = Vec::new();
    let mut cmd = tokio::process::Command::from(command);
    let output = cmd.kill_on_drop(true).output();
    tokio::pin!(output);
    loop {
        let socket = tokio::select! {
            result = &mut output => return (result.unwrap(), records),
            connection = listener.accept() => connection.unwrap().0,
        };
        let mut request = BufReader::new(socket);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert_ne!(request.read_line(&mut headers).await.unwrap(), 0);
        }
        assert!(headers.starts_with("POST /otlp/v1/logs HTTP/1.1\r\n"));
        let headers = headers.to_ascii_lowercase();
        assert!(headers.contains("content-type: application/x-protobuf\r\n"));
        assert!(headers.contains("authorization: bearer destination-secret\r\n"));
        let length = headers
            .lines()
            .find_map(|line| line.strip_prefix("content-length: "))
            .unwrap()
            .parse()
            .unwrap();
        let mut body = vec![0; length];
        request.read_exact(&mut body).await.unwrap();
        if reject {
            request.get_mut().write_all(b"HTTP/1.1 503 Unavailable\r\nContent-Length: 14\r\nConnection: close\r\n\r\nrejected-token").await.unwrap();
        } else {
            request.get_mut().write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/x-protobuf\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
        }
        for sensitive in [
            "destination-secret",
            "registry-private",
            "ci-private",
            "private-build-argument",
        ] {
            assert!(!String::from_utf8_lossy(&body).contains(sensitive));
        }
        let batch = ExportLogsServiceRequest::decode(body.as_slice()).unwrap();
        for resource in batch.resource_logs {
            let attributes = resource.resource.unwrap().attributes;
            assert_eq!(attribute(&attributes, "service.name"), "basedef");
            assert_eq!(attribute(&attributes, "basedef.base"), "prod");
            assert_eq!(attribute(&attributes, "basedef.command"), "redeploy");
            records.extend(
                resource
                    .scope_logs
                    .into_iter()
                    .flat_map(|scope| scope.log_records),
            );
        }
    }
}

#[tokio::test]
async fn otlp_exports_actual_records_and_sink_failures_preserve_the_deploy_result() {
    for reject in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let endpoint = if reject { "otlp/v1/logs" } else { "otlp" };
        let dir = project(&format!(
            "  file: {{path: logs}}\n  otel:\n    endpoint: http://{address}/{endpoint}\n    headers: {{Authorization: 'dotenv://AUTH'}}"
        ));
        let root = dir.path();
        fs::write(root.join("basedef/basedef.prod.yml"), "base: prod\n").unwrap();
        fs::write(
            root.join("basedef/secrets.prod"),
            "AUTH='Bearer destination-secret'\n",
        )
        .unwrap();
        let mut cmd = cli(root, &["ship", "-d", "prod"]);
        if reject {
            // The inaccessible directory and the rejected export are independent of the rollout.
            fs::write(root.join("logs"), "unchanged").unwrap();
        } else {
            cmd.env("GITHUB_TOKEN", "ci-private")
                .env("BUILDER_AUTH", "registry-private");
            executable(
                &root.join("basedef/hooks/pre-deploy"),
                r#"
echo 'migration blocked' >&2
echo 'Bearer destination-secret'
echo "$GITHUB_TOKEN"
echo "$BUILDER_AUTH"
exit 9"#,
            );
        }
        let (output, records) =
            tokio::time::timeout(Duration::from_secs(10), collect(listener, cmd, reject))
                .await
                .unwrap();
        let last = records.last().unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(last.time_unix_nano > 0);
        assert_eq!(attribute(&last.attributes, "basedef.service"), "api");
        assert_eq!(attribute(&last.attributes, "basedef.release"), "v1");
        if reject {
            assert!(output.status.success());
            assert!(text(&last.body).contains("redeploy succeeded"));
            assert!(
                records
                    .iter()
                    .any(|r| text(&r.body).contains("[edge] Host progress"))
            );
            assert!(stderr.contains("output.file") && stderr.contains("output.otel"));
            assert!(!stderr.contains("rejected-token") && !stderr.contains("destination-secret"));
            assert_eq!(fs::read_to_string(root.join("logs")).unwrap(), "unchanged");
        } else {
            assert!(!output.status.success());
            assert!(last.severity_number >= 17 && text(&last.body).contains("redeploy failed"));
            assert!(
                records
                    .iter()
                    .any(|r| text(&r.body).contains("migration blocked"))
            );
            let file = fs::read_to_string(&logs(&root.join("logs"))[0]).unwrap();
            assert!(!file.contains("destination-secret"));
        }
    }
}
