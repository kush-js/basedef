//! Exercise the shipped CLI from a fresh project, without a daemon or real credentials.

use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};
use tempfile::tempdir;

fn basedef(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_basedef"));
    // Never inherit an operator's credentials, Docker context or Git checkout.
    cmd.current_dir(root)
        .env_clear()
        .env("HOME", root)
        .env("PATH", root);
    cmd
}

fn ok(cmd: &mut Command) -> String {
    let output = cmd.output().unwrap();
    assert!(
        output.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn rejected(cmd: &mut Command, reason: &str) {
    let output = cmd.output().unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && error.contains(reason),
        "{cmd:?}: {error}"
    );
    assert!(!error.contains("panicked"), "{error}");
}

#[test]
fn init_creates_a_usable_manifest_and_never_overwrites_local_edits() {
    let dir = tempdir().unwrap();
    let cli = || basedef(dir.path());
    ok(cli().args(["init", "-c", "project.yaml"]));
    ok(cli().args(["-c", "project.yaml", "manifest", "check"]));
    fs::write(dir.path().join("project.yaml"), "base: edited\nhosts: {dev: {}}\nservices: {web: {artifact: app, hosts: [dev], callsign: external, port: 8181}}\n").unwrap();
    rejected(cli().args(["-c", "project.yaml", "init"]), "File exists");
    assert_eq!(
        ok(cli().args(["callsign", "web", "-c", "project.yaml"])).trim(),
        "external.wire:8181"
    );
}

#[test]
fn overlays_merge_anchors_replace_placement_and_preserve_secret_references() {
    let dir = tempdir().unwrap();
    let cli = || basedef(dir.path());
    fs::write(
        dir.path().join("project.yaml"),
        r#"
base: dev
hosts: {a: {}, b: {}}
x-web: &web
  hosts: [a]
  artifact: registry.example.org/team/api
  env:
    clear: {REGION: east}
    secret: {PASSWORD: env://DB_PASSWORD}
services:
  api:
    <<: *web
    port: 8000
ingress:
  hosts: [a]
  routes: {api.example.org: api}
aliases: {address: [callsign, api]}
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("project.prod.yaml"),
        r#"
base: production
services:
  api:
    hosts: [b]
    callsign: public
    env: {clear: {REGION: west}}
ingress: {proxy: haproxy, hosts: [b]}
"#,
    )
    .unwrap();
    let dump = |dest: &[&str]| {
        let text = ok(cli()
            .env("DB_PASSWORD", "not-for-output")
            .args(["-c", "project.yaml", "manifest"])
            .args(dest));
        assert!(!text.contains("not-for-output"));
        serde_yaml_ng::from_str::<serde_json::Value>(&text).unwrap()
    };
    let original = dump(&[]);
    let prod = dump(&["-d", "prod"]);
    assert_eq!(original["ingress"]["proxy"], "caddy");
    assert_eq!(prod["ingress"]["proxy"], "haproxy");
    let api = &prod["services"]["api"];
    assert_eq!(api["hosts"], serde_json::json!(["b"]));
    assert_eq!(api["env"]["clear"]["REGION"], "west");
    assert_eq!(api["env"]["secret"]["PASSWORD"], "env://DB_PASSWORD");
    assert_eq!(
        ok(cli().args(["-c", "project.yaml", "-d", "prod", "address"])).trim(),
        "public.wire:8000"
    );
    assert_eq!(
        ok(cli().args(["-c", "project.yaml", "address", "-d", "prod"])).trim(),
        "public.wire:8000"
    );
    rejected(
        cli().args(["-c", "project.yaml", "-d", "../prod", "manifest"]),
        "invalid destination",
    );
}

#[test]
fn no_implicit_vault_or_env_file_and_no_plaintext_in_manifest_output() {
    let dir = tempdir().unwrap();
    let cli = || basedef(dir.path());
    let path = dir.path().join("basedef.yml");
    let base = "base: demo\nhosts: {edge: {address: local}}\n";
    fs::write(&path, base).unwrap();
    fs::write(dir.path().join(".env"), "TOKEN=never-print-this\n").unwrap();
    let config = ok(cli().arg("manifest"));
    assert!(!config.contains("provider:") && !config.contains("never-print-this"));
    rejected(
        cli().args(["secrets", "init", "prod"]),
        "requires a deadbolt:// reference",
    );
    fs::write(
        &path,
        format!("{base}env: {{secret: {{TOKEN: 'secret://team/app/key'}}}}\n"),
    )
    .unwrap();
    rejected(
        cli().args(["manifest", "check"]),
        "requires secrets.provider",
    );
    for source in ["deadbolt", "1password"] {
        fs::write(&path, format!("{base}secrets: {{provider: {source}}}\nenv: {{secret: {{TOKEN: 'secret://team/app/key', OTHER: 'env://OTHER'}}}}\n")).unwrap();
        ok(cli().args(["manifest", "check"]));
    }
    fs::write(&path, format!("{base}secrets: {{env_file: .env}}\nservices:\n  api: {{hosts: [edge], artifact: api, env: {{secret: [TOKEN, USER:API_USER]}}}}\n")).unwrap();
    let config = ok(cli().arg("manifest"));
    assert!(!config.contains("never-print-this"));
    assert!(config.contains("dotenv://API_USER"));
    rejected(cli().args(["setup", "-P"]), "missing env-file key API_USER");
    fs::write(
        dir.path().join(".env"),
        "TOKEN=never-print-this\nAPI_USER='unclosed\n",
    )
    .unwrap();
    let error = cli().args(["manifest", "apply"]).output().unwrap();
    let message = String::from_utf8_lossy(&error.stderr);
    assert!(
        !error.status.success() && message.contains("invalid entry"),
        "{message}"
    );
    assert!(!message.contains("never-print-this") && !message.contains("unclosed"));
}

#[test]
fn destination_secrets_are_isolated_and_bad_bindings_fail_before_bootstrap() {
    let dir = tempdir().unwrap();
    let cli = || basedef(dir.path());
    fs::create_dir(dir.path().join(".basedef")).unwrap();
    fs::write(
        dir.path().join(".basedef/secrets"),
        "PASSWORD=development\n",
    )
    .unwrap();
    fs::write(dir.path().join(".basedef/secrets-common"), "TOKEN=shared\n").unwrap();
    fs::write(dir.path().join("basedef.prod.yml"), "base: prod\n").unwrap();
    let path = dir.path().join("basedef.yml");
    let base = "base: demo\nhosts: {edge: {address: local}}\nservices:\n  api:\n    hosts: [edge]\n    artifact: api\n    env:\n";
    fs::write(&path, format!("{base}      secret: [TOKEN, PASSWORD]\n")).unwrap();
    rejected(
        cli().env("PASSWORD", "shell").args(["setup", "-d", "prod"]),
        "missing env-file key PASSWORD",
    );
    fs::write(dir.path().join(".basedef/secrets.prod"), "PASSWORD=\n").unwrap();
    rejected(
        cli().args(["manifest", "apply", "-d", "prod"]),
        "empty env-file key PASSWORD",
    );
    for (keys, reason) in [
        ("[A, A:B]", "duplicate env.secret name"),
        ("[BAD-NAME]", "expected env.secret entries"),
    ] {
        fs::write(&path, format!("{base}      secret: {keys}\n")).unwrap();
        rejected(cli().args(["manifest", "check"]), reason);
    }
}

#[test]
fn a_prebuilt_release_runs_only_the_deploy_hook_and_aborts_before_contacting_hosts() {
    let dir = tempdir().unwrap();
    let cli = || basedef(dir.path());
    fs::write(
        dir.path().join("basedef.yml"),
        r#"
base: prod
sites: {home: {}, cloud: {}}
hosts:
  a: {address: local, site: home, tags: [cpu]}
  b: {address: local, site: cloud, tags: [gpu]}
services:
  api: {hosts: [a], artifact: registry.example.org:5000/team/api:v1}
  inference: {hosts: [b], artifact: registry.example.org:5000/team/worker:v9}
aliases:
  gpu-only: [deploy, -P, --tag, gpu]
"#,
    )
    .unwrap();
    let hooks = dir.path().join(".basedef/hooks");
    fs::create_dir_all(&hooks).unwrap();
    for name in ["pre-build", "pre-deploy", "post-deploy"] {
        let path = hooks.join(name);
        fs::write(&path, format!("#!/bin/sh\necho {name}:$BASEDEF_BASE:$BASEDEF_SERVICE:$BASEDEF_RELEASE >> events\nexit 12\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    rejected(
        cli().args(["--site", "home", "--tag", "gpu", "deploy", "-P"]),
        "no matching Hosts",
    );
    rejected(
        cli().args(["deploy", "-P", "--host", "b", "api"]),
        "no matching workloads",
    );
    rejected(
        cli().args(["deploy", "api", "--version", "v2"]),
        "hook pre-build",
    );
    rejected(
        cli().args(["deploy", "api", "--skip-push", "--version", "v3"]),
        "hook pre-deploy",
    );
    rejected(
        cli().args(["--site", "home", "gpu-only"]),
        "no matching Hosts",
    );
    rejected(cli().args(["gpu-only", "--host", "a"]), "no matching Hosts");
    rejected(cli().arg("gpu-only"), "hook pre-deploy");
    assert_eq!(
        fs::read_to_string(dir.path().join("events")).unwrap(),
        "pre-build:prod:api:v2\npre-deploy:prod:api:v3\npre-deploy:prod:inference:v9\n"
    );
}

#[test]
fn ci_credentials_do_not_fall_back_to_local_docker_or_ssh() {
    let dir = tempdir().unwrap();
    for (mode, address) in [("local", "local"), ("ssh", "user@example.test")] {
        fs::write(dir.path().join("basedef.yml"),format!("base: prod\ncontrol: {{transport: {mode}}}\nhosts: {{node: {{address: {address}}}}}\n")).unwrap();
        for variable in ["BASEDEF_DEPLOY_TOKEN", "BASEDEF_GITHUB_AUDIENCE"] {
            let mut cli = basedef(dir.path());
            rejected(
                cli.env(variable, "test-only").arg("status"),
                "cannot use the bootstrap/admin channel",
            );
        }
    }
}

#[test]
fn destructive_or_ambiguous_operations_fail_before_host_access() {
    let dir = tempdir().unwrap();
    let cli = || basedef(dir.path());
    fs::write(
        dir.path().join("basedef.yml"),
        r#"
base: prod
hosts: {a: {address: local}, b: {address: local}}
services:
  api: {hosts: [a], artifact: api}
  worker: {hosts: [b], artifact: worker}
accessories:
  redis: {hosts: [b], artifact: 'redis:7'}
"#,
    )
    .unwrap();
    rejected(cli().args(["service", "remove", "api"]), "--yes");
    rejected(cli().args(["accessory", "remove", "redis"]), "--yes");
    rejected(cli().args(["service", "stop", "redis"]), "unknown workload");
    rejected(cli().arg("rollback"), "specify --service");
    rejected(cli().args(["secrets", "pair-host"]), "select one Host");
    rejected(cli().args(["--host", "typo", "status"]), "unknown Host");
}
