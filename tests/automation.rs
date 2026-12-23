//! Exercise the operator's automation contract without credentials or a reachable Host.

use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output, Stdio},
    time::Duration,
};
use tempfile::{TempDir, tempdir};

fn basedef(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_basedef"));
    cmd.current_dir(root)
        .env_clear()
        .env("HOME", root)
        .env("PATH", root)
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        cmd.env("USERPROFILE", root)
            .env("TEMP", root)
            .env("TMP", root);
        for name in ["SystemRoot", "WINDIR"] {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
    }
    cmd
}

fn project(manifest: &str) -> TempDir {
    let dir = tempdir().unwrap();
    fs::create_dir(dir.path().join("basedef")).unwrap();
    fs::write(dir.path().join("basedef/basedef.yml"), manifest).unwrap();
    dir
}

// Normalize the stream only after checking its framing and terminal event.
fn report(output: Output, jsonl: bool, code: i32) -> Value {
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(code), "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    assert!(
        !stdout.contains('\x1b') && !stdout.contains("\\u001b"),
        "{stdout}"
    );

    let mut lines = stdout
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap());
    let mut result = lines.next_back().expect("missing command result");
    if jsonl {
        assert!(stdout.ends_with('\n'));
        assert_eq!(result["event"], "result");
        result["results"] = Value::Array(lines.collect());
    } else {
        assert!(lines.next().is_none(), "expected a single JSON object");
    }
    for event in result["results"].as_array().unwrap() {
        assert!(event["event"].is_string());
        assert_ne!(event["event"], "result", "duplicate terminal event");
    }
    assert_eq!(result["exit_code"], code);
    assert_eq!(result["ok"], code == 0);
    if code == 0 {
        assert_eq!(result.get("error"), Some(&Value::Null));
    } else {
        assert!(!result["error"].as_str().unwrap().trim().is_empty());
    }
    result
}

fn machine(root: &Path, args: &[&str], code: i32) -> Value {
    let output = basedef(root).args(args).output().unwrap();
    report(output, args.contains(&"--jsonl"), code)
}

#[test]
fn invalid_private_iroh_relay_settings_fail_before_a_deploy_plan() {
    for (settings, reason) in [
        ("{relays: []}", "at least one HTTPS relay"),
        ("{relays: [http://relay.example.org]}", "HTTPS origins"),
        (
            "{relays: ['https://user@relay.example.org/']}",
            "HTTPS origins",
        ),
        (
            "{relays: ['https://relay.example.org/?token=value']}",
            "HTTPS origins",
        ),
        (
            "{relays: ['https://relay.example.org/#fragment']}",
            "HTTPS origins",
        ),
        (
            "{relays: [https://relay.example.org/custom]}",
            "HTTPS origins",
        ),
        (
            "{relays: [https://relay.example.org], ca_pem: invalid}",
            "PEM certificate bundle",
        ),
    ] {
        let dir = project(&format!(
            "base: lab\nhosts: {{api: {{}}}}\nservices: {{api: {{hosts: [api], artifact: app}}}}\niroh: {settings}\n"
        ));
        let result = machine(
            dir.path(),
            &[
                "--json",
                "deploy",
                "api",
                "-P",
                "--version",
                "v1",
                "--dry-run",
            ],
            1,
        );
        assert!(
            result["error"].as_str().unwrap().contains(reason),
            "{result}"
        );
    }

    let dir = project(
        "base: lab\nhosts: {api: {}}\niroh: {relays: [https://relay.example.org:8443, https://backup.example.org]}\n",
    );
    let result = machine(dir.path(), &["--json", "manifest", "check"], 0);
    assert_eq!(result["results"][0]["valid"], true);
}
#[test]
fn upgrade_checks_the_target_without_downloading_a_binary_or_loading_a_manifest() {
    let dir = project("bad: [");
    let root = dir.path();
    let latest = root.join("latest/download");
    fs::create_dir_all(&latest).unwrap();
    let mirror = reqwest::Url::from_directory_path(root).unwrap();
    let run = |args: &[&str], code| {
        let output = basedef(root)
            .env("BASEDEF_DOWNLOAD_BASE", mirror.as_str())
            .arg("--json")
            .arg("upgrade")
            .args(args)
            .output()
            .unwrap();
        report(output, false, code)
    };
    fs::write(latest.join("VERSION"), "v100.2.3\r\n").unwrap();
    let check = run(&["--check"], 0);
    let event = &check["results"][0];
    assert_eq!(event["target"], "100.2.3");
    assert_eq!(event["current"], env!("CARGO_PKG_VERSION"));
    assert_eq!(event["available"], true);
    assert_eq!(event["updated"], false);
    fs::write(
        latest.join("VERSION"),
        concat!("v", env!("CARGO_PKG_VERSION")),
    )
    .unwrap();
    let current = run(&[], 0);
    assert_eq!(current["results"][0]["available"], false);
    assert_eq!(current["results"][0]["updated"], false);
    fs::write(latest.join("VERSION"), "v99.0.0/../../other").unwrap();
    assert!(
        run(&["--check"], 1)["error"]
            .as_str()
            .unwrap()
            .contains("release tag")
    );
    assert!(
        run(&["--version", "v0.0.1"], 1)["error"]
            .as_str()
            .unwrap()
            .contains("downgrade")
    );
    assert!(
        run(&["--host", "db"], 1)["error"]
            .as_str()
            .unwrap()
            .contains("host upgrade")
    );
    let insecure = basedef(root)
        .env("BASEDEF_DOWNLOAD_BASE", "http://example.invalid/")
        .args(["--json", "upgrade", "--check"])
        .output()
        .unwrap();
    assert!(
        report(insecure, false, 1)["error"]
            .as_str()
            .unwrap()
            .contains("HTTPS")
    );
}

#[test]
fn upgrade_preserves_the_running_cli_on_failure_and_replaces_only_the_invoked_copy() {
    use flate2::{Compression, write::GzEncoder};
    use sha2::{Digest, Sha256};
    use std::io::Write;

    let dir = tempdir().unwrap();
    let root = dir.path();
    let bin = root.join("custom bin");
    let mirror = root.join("local releases");
    let release = mirror.join("download/v100.0.0");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&release).unwrap();
    let cli = bin.join(format!("custom-name{}", std::env::consts::EXE_SUFFIX));
    // Keep the write descriptor out of concurrent test forks. Even a briefly
    // inherited descriptor can make exec return ETXTBSY before the child execs.
    #[cfg(unix)]
    assert!(
        Command::new("cp")
            .arg(env!("CARGO_BIN_EXE_basedef"))
            .arg(&cli)
            .status()
            .unwrap()
            .success()
    );
    #[cfg(windows)]
    fs::copy(env!("CARGO_BIN_EXE_basedef"), &cli).unwrap();
    let platform = match std::env::consts::OS {
        "linux" => "unknown-linux-musl",
        "macos" => "apple-darwin",
        "windows" => "pc-windows-msvc",
        _ => return,
    };
    let asset = release.join(format!("basedef-{}-{platform}.gz", std::env::consts::ARCH));
    let checksum = asset.with_extension("gz.sha256");
    let run = |code| {
        let output = Command::new(&cli)
            .current_dir(root)
            .env(
                "BASEDEF_DOWNLOAD_BASE",
                reqwest::Url::from_directory_path(&mirror).unwrap().as_str(),
            )
            .env("BASEDEF_VERSION", "v100.0.0")
            .env("BASEDEF_INSTALL_DIR", root.join("unused"))
            .args(["upgrade", "--jsonl"])
            .output()
            .unwrap();
        report(output, true, code)
    };
    let version = || Command::new(&cli).arg("--version").output().unwrap().stdout;
    let before = version();
    fs::write(&asset, "invalid").unwrap();
    fs::write(&checksum, "0".repeat(64)).unwrap();
    assert!(
        run(1)["error"]
            .as_str()
            .unwrap()
            .contains("checksum mismatch")
    );
    fs::write(&checksum, hex::encode(Sha256::digest(b"invalid"))).unwrap();
    assert!(run(1)["error"].as_str().unwrap().contains("gzip"));
    assert_eq!(version(), before);

    // A small native executable exercises the real mapped-image swap on Windows, too.
    let candidate = root.join(format!("candidate{}", std::env::consts::EXE_SUFFIX));
    let source = root.join("candidate.rs");
    fs::write(&source, r#"fn main() { println!("basedef 100.0.0"); }"#).unwrap();
    assert!(
        Command::new("rustc")
            .arg(&source)
            .arg("-o")
            .arg(&candidate)
            .status()
            .unwrap()
            .success()
    );
    let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
    gzip.write_all(&fs::read(&candidate).unwrap()).unwrap();
    let archive = gzip.finish().unwrap();
    fs::write(&asset, &archive).unwrap();
    fs::write(
        &checksum,
        format!("{:x}  release.gz\n", Sha256::digest(&archive)),
    )
    .unwrap();
    let wrong = mirror.join("download/v100.0.1");
    fs::rename(&release, &wrong).unwrap();
    let mismatch = Command::new(&cli)
        .env(
            "BASEDEF_DOWNLOAD_BASE",
            reqwest::Url::from_directory_path(&mirror).unwrap().as_str(),
        )
        .args(["--json", "upgrade", "--version", "v100.0.1"])
        .output()
        .unwrap();
    assert!(
        report(mismatch, false, 1)["error"]
            .as_str()
            .unwrap()
            .contains("did not report")
    );
    assert_eq!(version(), before);
    fs::rename(&wrong, &release).unwrap();

    let result = run(0);
    assert_eq!(result["results"][0]["updated"], true);
    assert_eq!(version(), b"basedef 100.0.0\n");
    assert!(!root.join("unused").exists());
    assert_eq!(fs::read_dir(&bin).unwrap().count(), 1);
}

#[test]
fn init_and_check_report_the_written_manifest() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let path = "project file.yml";
    let init = machine(root, &["--json", "init", "-c", path], 0);
    assert_eq!(init["results"], json!([{"event": "init", "path": path}]));
    let written: Value = serde_yaml_ng::from_slice(&fs::read(root.join(path)).unwrap()).unwrap();
    let check = machine(root, &["manifest", "check", "--jsonl", "-c", path], 0);
    assert_eq!(
        check["results"],
        json!([{"event": "check", "base": written["base"], "valid": true}])
    );
}

#[test]
fn validation_and_usage_failures_have_distinct_exit_codes() {
    let dir = project(
        "base: lab\nhosts: {edge: {}}\nservices: {api: {hosts: [absent], artifact: app}}\n",
    );
    for mode in ["--json", "--jsonl"] {
        let invalid = machine(dir.path(), &[mode, "manifest", "check"], 1);
        assert!(
            !invalid["results"]
                .as_array()
                .unwrap()
                .iter()
                .any(|event| event["valid"] == true)
        );
        machine(dir.path(), &[mode, "--bad-flag"], 2);
    }
}

#[test]
fn help_version_and_follow_are_safe_for_machine_consumers() {
    let dir =
        project("base: lab\nhosts: {edge: {}}\nservices: {api: {hosts: [edge], artifact: app}}\n");
    let root = dir.path();
    for mode in ["--json", "--jsonl"] {
        let help = machine(root, &[mode, "deploy", "--help"], 0);
        assert!(
            help["results"][0]["text"]
                .as_str()
                .unwrap()
                .contains("--dry-run")
        );
        let version = machine(root, &[mode, "--version"], 0);
        assert_eq!(version["results"][0]["version"], env!("CARGO_PKG_VERSION"));
    }
    let follow = machine(root, &["--json", "logs", "api", "-f"], 1);
    assert!(follow["error"].as_str().unwrap().contains("--jsonl"));
    let stream = machine(root, &["--jsonl", "service", "logs", "api", "-f"], 1);
    assert!(
        stream["error"]
            .as_str()
            .unwrap()
            .contains("no pinned endpoint")
    );
}

#[test]
fn plans_respect_aliases_and_deploy_only_credentials() {
    let dir = project(
        "base: lab\nhosts: {edge: {}}\nservices: {api: {hosts: [edge], artifact: api:v1}}\naliases: {ship: [deploy, api]}\n",
    );
    let root = dir.path();
    let local = machine(
        root,
        &[
            "ship",
            "--dry-run",
            "--json",
            "--local-image",
            "--skip-apply",
        ],
        0,
    );
    let plan = &local["results"][0];
    assert_eq!(plan["apply_hosts"], json!([]));
    assert_eq!(plan["pull"], false);
    assert_eq!(plan["artifact"], "api:v1");
    for auth in ["BASEDEF_DEPLOY_TOKEN", "BASEDEF_GITHUB_AUDIENCE"] {
        let output = basedef(root)
            .env(auth, "not-an-actual-credential")
            .args(["--jsonl", "deploy", "api", "--dry-run", "--version", "next"])
            .output()
            .unwrap();
        let data = report(output, true, 0);
        let plan = &data["results"][0];
        assert_eq!(plan["apply_hosts"], json!([]));
        assert_eq!(plan["artifact"], "api:next");
        assert_eq!(plan["build"], true);
        assert_eq!(plan["pull"], true);
    }
}

#[test]
fn merged_manifest_round_trips_escaped_text_and_only_secret_references() {
    let dir = project(
        r#"
base: lab
hosts: {dev: {}, edge: {}}
x-app: &app
  hosts: [dev]
  artifact: app
  env:
    clear:
      BANNER: |-
        first "line"\path
        second line
    secret: [TOKEN:API_KEY]
services:
  api: {<<: *app}
"#,
    );
    let root = dir.path();
    fs::write(
        root.join("basedef/basedef.prod.yml"),
        "base: prod\nservices: {api: {hosts: [edge]}}\n",
    )
    .unwrap();
    fs::write(
        root.join("basedef/secrets.prod"),
        "API_KEY=never-print-this\n",
    )
    .unwrap();
    for mode in ["--json", "--jsonl"] {
        let output = basedef(root)
            .args(["manifest", "-d", "prod", mode])
            .output()
            .unwrap();
        assert!(!String::from_utf8_lossy(&output.stdout).contains("never-print-this"));
        let result = report(output, mode == "--jsonl", 0);
        let event = &result["results"][0];
        assert_eq!(event["event"], "manifest");
        let manifest = &event["manifest"];
        assert_eq!(manifest["base"], "prod");
        assert!(manifest.get("x-app").is_none());
        let api = &manifest["services"]["api"];
        assert_eq!(api["hosts"], json!(["edge"]));
        assert_eq!(
            api["env"]["clear"]["BANNER"],
            "first \"line\"\\path\nsecond line"
        );
        assert_eq!(api["env"]["secret"]["TOKEN"], "dotenv://API_KEY");
    }
}

#[test]
fn each_wire_gets_a_callsign_event_but_plain_output_stays_plain() {
    let dir = project(
        r#"
base: lab
hosts: {edge: {}}
wires: {asia: {}}
services:
  api: {hosts: [edge], artifact: app, callsign: web, port: 8080, wires: [default, asia]}
"#,
    );
    let expected = json!([
        {"event": "callsign", "service": "api", "address": "web.wire:8080"},
        {"event": "callsign", "service": "api", "address": "web.asia.wire:8080"}
    ]);
    for args in [
        ["--json", "callsign", "api"],
        ["callsign", "api", "--jsonl"],
    ] {
        assert_eq!(machine(dir.path(), &args, 0)["results"], expected);
    }
    let plain = basedef(dir.path())
        .args(["callsign", "api", "--non-interactive"])
        .output()
        .unwrap();
    assert!(plain.status.success() && plain.stderr.is_empty());
    assert!(
        String::from_utf8(plain.stdout)
            .unwrap()
            .lines()
            .eq(["web.wire:8080", "web.asia.wire:8080"])
    );
}

#[test]
fn wire_join_rejects_unapproved_and_untrusted_sessions_before_elevation() {
    let dir = project("base: shop\nhosts: {api: {}}\n");
    let root = dir.path();
    let join = |args: &[&str]| {
        let mut cmd = basedef(root);
        cmd.args(["wire", "join"]).args(args);
        cmd
    };
    let invalid = |output: Output, expected: &str| {
        let data = report(output, false, 1);
        assert!(data["error"].as_str().unwrap().contains(expected), "{data}");
        assert!(!root.join(".basedef").exists());
    };
    invalid(join(&["--json"]).output().unwrap(), "--jsonl");
    invalid(
        join(&["--json", "--persist", "--yes"]).output().unwrap(),
        "Wire pin",
    );
    invalid(
        join(&["--json", "--persist", "--wire", "asia"])
            .output()
            .unwrap(),
        "unknown Wire",
    );
    for key in ["BASEDEF_DEPLOY_TOKEN", "BASEDEF_GITHUB_AUDIENCE"] {
        invalid(
            join(&["--json", "--persist", "--yes"])
                .env(key, "untrusted")
                .output()
                .unwrap(),
            "CI Deploy credentials",
        );
    }
    let pin = "fcebbbc343846bd1cc4d524319a219b13054ac6862265afc2aed66c13458d2c8";
    let control = "f4c2b4f7aa9ea132ca0ac5ec52a6d62a0e5dbc93424fc4ca29f22f27e83a3a70";
    fs::write(
        root.join("basedef/shop.pins.yml"),
        format!("api: {{endpoint: {control}, wire: {pin}}}\n"),
    )
    .unwrap();
    invalid(join(&["--json", "--persist"]).output().unwrap(), "--yes");
}

#[test]
fn wire_grants_require_a_declared_wire_and_cannot_expand_other_scopes() {
    let dir = project("base: shop\nhosts: {api: {}}\n");
    let root = dir.path();
    let id = machine(root, &["--json", "auth", "id"], 0)["results"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    for (scope, wire, valid) in [
        ("wire", "default", true),
        ("wire", "asia", true),
        ("wire", "other", false),
        ("read", "asia", false),
        ("admin", "default", false),
    ] {
        fs::write(root.join("basedef/basedef.yml"),format!("base: shop\nhosts: {{api: {{}}}}\nwires: {{asia: {{}}}}\ncontrol:\n  policy:\n    controllers:\n      - id: '{id}'\n        scopes: [{scope}]\n        wire: {wire}\n")).unwrap();
        let result = machine(
            root,
            &["--json", "manifest", "check"],
            if valid { 0 } else { 1 },
        );
        if !valid {
            assert!(
                result["error"]
                    .as_str()
                    .unwrap()
                    .to_lowercase()
                    .contains("wire")
            );
        }
    }
}

#[test]
fn cloud_init_is_local_private_and_never_overwrites_other_user_data() {
    let dir = project("base: lab\nhosts: {edge: {}, worker: {}}\n");
    let root = dir.path();
    let options = [
        "--json",
        "--host",
        "edge",
        "host",
        "cloud-init",
        "--issuer",
        "https://login.example.org/dex",
        "--client-id",
        "ops",
        "--ssh-user",
        "ec2-user",
    ];
    let file = root.join("basedef/lab.edge.cloud-init.sh");
    let denied = machine(root, &options, 1);
    assert!(denied["error"].as_str().unwrap().contains("--yes"));
    assert!(!file.exists());
    let mut approved = options.to_vec();
    approved.push("--yes");
    let result = machine(root, &approved, 0);
    let path = result["results"][0]["path"].as_str().unwrap();
    assert_eq!(root.join(path), file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o077, 0);
        // Cloud images may only have /bin/sh. Parse the whole artifact without
        // executing its privileged first-boot operations.
        assert!(
            Command::new("/bin/sh")
                .arg("-n")
                .arg(&file)
                .status()
                .unwrap()
                .success()
        );
    }
    fs::write(&file, "my provider settings").unwrap();
    machine(root, &approved, 1);
    assert_eq!(fs::read_to_string(file).unwrap(), "my provider settings");
}

#[test]
fn enrollment_rejects_unsafe_access_before_installing_anything() {
    let dir = project("base: lab\nhosts: {edge: {address: admin@box}, laptop: {address: local}}\n");
    let root = dir.path();
    for (args, message) in [
        (&["host", "access", "--yes"][..], "exactly one Host"),
        (
            &["--host", "laptop", "host", "setup", "--opkssh", "--yes"],
            "remote Host",
        ),
        (
            &[
                "--host",
                "edge",
                "host",
                "bootstrap",
                "--issuer",
                "https://login.example.org",
            ],
            "--opkssh",
        ),
        (
            &[
                "--host",
                "edge",
                "host",
                "access",
                "--issuer",
                "https://login.example.org",
                "--ssh-user",
                "ubuntu",
            ],
            "--yes",
        ),
        (
            &["--host", "edge", "host", "bootstrap", "--opkssh", "--yes"],
            "--issuer",
        ),
    ] {
        let data = report(
            basedef(root).arg("--json").args(args).output().unwrap(),
            false,
            1,
        );
        assert!(
            data["error"].as_str().unwrap().contains(message),
            "{args:?}: {data}"
        );
    }
    for (flag, value) in [
        ("--issuer", "https://bad.example/$(id)"),
        ("--issuer", "https://user:secret@id.example.org"),
        ("--issuer", "http://login.example.org"),
        ("--issuer", "https://login.example.org/../admin"),
        ("--issuer", "https://login.example.org:0"),
        ("--client-id", "ops:all"),
        ("--ssh-user", "ubuntu;id"),
    ] {
        let issuer = if flag == "--issuer" {
            value
        } else {
            "https://id.example.org"
        };
        let user = if flag == "--ssh-user" {
            value
        } else {
            "ubuntu"
        };
        let client = if flag == "--client-id" {
            value
        } else {
            "opkssh"
        };
        let result = machine(
            root,
            &[
                "--json",
                "--host",
                "edge",
                "host",
                "cloud-init",
                "--issuer",
                issuer,
                "--client-id",
                client,
                "--ssh-user",
                user,
                "--yes",
            ],
            1,
        );
        assert!(result["error"].as_str().unwrap().contains(flag));
        assert!(!result.to_string().contains("secret"));
    }
    assert!(!root.join("basedef/lab.edge.cloud-init.sh").exists());
    assert!(!root.join("basedef/lab.edge.ssh.json").exists());
}

#[cfg(unix)]
#[test]
fn first_boot_requires_trusted_pins_and_rejects_conflicting_issuers() {
    let dir = project("base: lab\nhosts: {edge: {}}\n");
    let root = dir.path();
    let args = ["--jsonl", "host", "access", "--yes"];
    let data = machine(root, &args, 1);
    assert!(
        data["error"]
            .as_str()
            .unwrap()
            .contains("lab.edge.ssh.json")
    );
    let profile = root.join("basedef/lab.edge.ssh.json");
    fs::write(&profile, r#"{"issuer":"https://login.example.org","client_id":"opkssh","user":"ubuntu","roost":"bad","host_key":"bad"}"#).unwrap();
    let data = machine(root, &args, 1);
    assert!(data["error"].as_str().unwrap().contains("Pigeons endpoint"));
    let data = machine(
        root,
        &[
            "--json",
            "host",
            "access",
            "--issuer",
            "https://different.example.org",
            "--yes",
        ],
        1,
    );
    assert!(data["error"].as_str().unwrap().contains("conflicts"));
    fs::remove_file(&profile).unwrap();
    std::os::unix::fs::symlink("basedef.yml", &profile).unwrap();
    let data = machine(root, &args, 1);
    assert!(data["error"].as_str().unwrap().contains("symlink"));
}

#[test]
fn automation_never_approves_removal() {
    let dir =
        project("base: lab\nhosts: {edge: {}}\nservices: {api: {hosts: [edge], artifact: app}}\n");
    let plain = basedef(dir.path())
        .args(["--non-interactive", "service", "remove", "api"])
        .output()
        .unwrap();
    assert!(!plain.status.success());
    assert!(String::from_utf8_lossy(&plain.stderr).contains("--yes"));
    for mode in ["--json", "--jsonl"] {
        let result = machine(
            dir.path(),
            &["service", "remove", "api", mode],
            plain.status.code().unwrap(),
        );
        assert!(result["error"].as_str().unwrap().contains("--yes"));
    }
}

#[tokio::test]
async fn pairing_with_eof_fails_without_a_prompt_or_a_host_request() {
    let dir = project("base: lab\nhosts: {edge: {}}\nsecrets: {provider: deadbolt}\n");
    for mode in ["--non-interactive", "--json", "--jsonl"] {
        let mut cmd = tokio::process::Command::from(basedef(dir.path()));
        cmd.args(["secrets", "pair-host", mode]).kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(10), cmd.output())
            .await
            .expect("pairing waited for input after EOF")
            .unwrap();
        if mode == "--non-interactive" {
            assert_eq!(output.status.code(), Some(1));
            assert!(output.stdout.is_empty());
            let error = String::from_utf8(output.stderr).unwrap();
            assert_eq!(error.lines().count(), 1, "unexpected prompt: {error}");
            assert!(error.contains("code"), "{error}");
        } else {
            let result = report(output, mode == "--jsonl", 1);
            assert!(result["error"].as_str().unwrap().contains("code"));
        }
    }
}

#[test]
fn dry_run_distinguishes_release_targets_from_apply_hosts_without_secrets_or_logs() {
    let dir = project(
        r#"
base: lab
hosts: {db: {}, edge: {}, worker: {}}
services:
  api: {hosts: [edge], artifact: app, env: {secret: [MISSING]}}
  jobs: {hosts: [worker], artifact: jobs}
output: {file: {path: logs}}
"#,
    );
    let result = machine(
        dir.path(),
        &[
            "--json",
            "deploy",
            "--dry-run",
            "-P",
            "--version",
            "v42",
            "--host",
            "db,edge",
        ],
        0,
    );
    assert_eq!(
        result["results"],
        json!([{
            "event": "plan", "base": "lab", "service": "api", "artifact": "app:v42", "version": "v42",
            "hosts": ["edge"], "apply_hosts": ["db", "edge"], "build": false, "pull": true
        }])
    );
    assert!(!dir.path().join("logs").exists());
}
