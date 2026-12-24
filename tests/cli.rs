//! Exercise the shipped CLI from a fresh project, without a daemon or real credentials.

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{fs, path::Path, process::Command};
use tempfile::tempdir;

fn basedef(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_basedef"));
    // Never inherit an operator's credentials, Docker context or Git checkout.
    cmd.current_dir(root)
        .env_clear()
        .env("HOME", root)
        .env("PATH", root);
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

fn manifest_path(root: &Path) -> std::path::PathBuf {
    let folder = root.join("basedef");
    fs::create_dir_all(&folder).unwrap();
    folder.join("basedef.yml")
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
fn ingress_log_targets_are_exclusive_and_alderson_requires_opt_in() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(
        manifest_path(root),
        "base: demo\nhosts: {api: {}}\nservices: {api: {artifact: nginx, hosts: [api], port: 80}}\ningress: {hosts: [api], routes: {api.example.org: api}}\n",
    )
    .unwrap();
    rejected(
        basedef(root).args(["ingress", "logs", "--alderson", "--tunnel"]),
        "cannot be used with",
    );
    rejected(
        basedef(root).args(["ingress", "logs", "--alderson"]),
        "no Alderson sidecar configured",
    );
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
fn init_keeps_project_files_separate_from_the_operator_identity() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let message = ok(basedef(root).arg("init"));
    assert!(message.contains("basedef/basedef.yml"));
    assert!(root.join("basedef/basedef.yml").is_file());
    assert!(!root.join("basedef.yml").exists());
    assert!(!root.join(".basedef").exists());
    assert_eq!(
        ok(basedef(root).args(["manifest", "check"])).trim(),
        "demo: valid Manifest"
    );

    let identity = ok(basedef(root).args(["auth", "id"]));
    assert_eq!(ok(basedef(root).args(["auth", "id"])), identity);
    assert!(root.join(".basedef/controller.key").is_file());
    assert!(!root.join("basedef/controller.key").exists());
    #[cfg(unix)]
    for folder in ["basedef", ".basedef"] {
        assert_eq!(
            fs::metadata(root.join(folder))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
}

#[test]
fn standalone_manifests_do_not_merge_or_infer_a_destination_from_the_filename() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let cli = || basedef(root);
    let prod = "basedef/basedef.prod.yml";
    ok(cli().args(["--manifest", prod, "init"]));
    assert!(!root.join("basedef/basedef.yml").exists());
    fs::write(
        root.join(prod),
        "base: production\nhosts: {live: {}}\naliases: {where: [manifest, check]}\n",
    )
    .unwrap();
    assert_eq!(
        ok(cli().args(["--manifest", prod, "manifest", "check"])).trim(),
        "production: valid Manifest"
    );
    fs::write(
        manifest_path(root),
        "base: dev\nhosts: {local: {}}\naliases: {where: [callsign, absent]}\n",
    )
    .unwrap();
    assert_eq!(
        ok(cli().args(["manifest", "check"])).trim(),
        "dev: valid Manifest"
    );
    assert_eq!(
        ok(cli().args(["where", "--manifest", prod])).trim(),
        "production: valid Manifest"
    );
    let read = |args: &[&str]| {
        serde_yaml_ng::from_str::<serde_json::Value>(&ok(cli().args(args))).unwrap()
    };
    let standalone = read(&["manifest", "-c", prod]);
    assert!(standalone["hosts"].get("local").is_none());
    assert!(standalone["hosts"].get("live").is_some());
    let merged = read(&["-d", "prod", "manifest"]);
    assert!(merged["hosts"].get("local").is_some());
    assert!(merged["hosts"].get("live").is_some());
}

#[test]
fn init_scaffolds_private_secrets_inactive_hooks_and_ignore_entries() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    ok(basedef(root).arg("init"));

    let secrets = fs::read_to_string(root.join("basedef/secrets")).unwrap();
    assert!(
        secrets
            .lines()
            .any(|line| line.trim_start().starts_with("# DATABASE_URL="))
    );
    assert!(
        secrets
            .lines()
            .any(|line| line.trim_start().starts_with("# API_KEY="))
    );
    assert!(
        secrets
            .lines()
            .filter(|line| !line.trim().is_empty())
            .all(|line| line.trim_start().starts_with('#')),
        "{secrets}"
    );
    assert!(!root.join(".env").exists());
    #[cfg(unix)]
    assert_eq!(
        fs::metadata(root.join("basedef/secrets"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    #[cfg(unix)]
    for name in ["pre-build", "pre-deploy", "post-deploy"] {
        let sample = root.join(format!("basedef/hooks/{name}.sample"));
        assert!(!root.join(format!("basedef/hooks/{name}")).exists());
        let output = ok(Command::new(sample)
            .env_clear()
            .current_dir(root)
            .env("BASEDEF_BASE", "demo")
            .env("BASEDEF_SERVICE", "api")
            .env("BASEDEF_RELEASE", "v1"));
        assert_eq!(output, format!("{name}: demo api v1\n"));
    }

    for name in [".gitignore", ".dockerignore"] {
        let text = fs::read_to_string(root.join(name)).unwrap();
        for pattern in [
            ".env",
            ".env.*",
            "basedef/secrets*",
            "basedef/logs/",
            "basedef/*.ssh.json",
            "basedef/*.cloud-init.sh",
            "*.token",
            "*.key",
        ] {
            assert_eq!(
                text.lines().filter(|line| line.trim() == pattern).count(),
                1,
                "{name}: {text}"
            );
        }
        // The Manifest, hooks and public pins must remain committable.
        assert!(!text.contains(".pins"));
        assert!(!text.lines().any(|line| {
            matches!(
                line.trim(),
                "basedef" | "basedef/" | "basedef/*" | "basedef/**"
            )
        }));
    }
}

#[cfg(unix)]
#[test]
fn init_preserves_existing_local_assets_and_appends_only_missing_ignores() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("basedef/hooks")).unwrap();
    let secrets = root.join("basedef/secrets");
    fs::write(&secrets, "EXISTING=kept\n").unwrap();
    fs::set_permissions(&secrets, fs::Permissions::from_mode(0o640)).unwrap();
    fs::write(
        root.join("basedef/hooks/pre-build.sample"),
        "custom sample\n",
    )
    .unwrap();
    fs::write(root.join("basedef/hooks/pre-deploy"), "#!/bin/sh\nexit 0\n").unwrap();
    fs::write(root.join(".gitignore"), "/target/\n.env\n").unwrap();
    fs::write(
        root.join(".dockerignore"),
        "# build context\nbasedef/secrets*",
    )
    .unwrap();

    ok(basedef(root).arg("init"));

    assert_eq!(fs::read_to_string(&secrets).unwrap(), "EXISTING=kept\n");
    assert_eq!(
        fs::metadata(&secrets).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert_eq!(
        fs::read_to_string(root.join("basedef/hooks/pre-build.sample")).unwrap(),
        "custom sample\n"
    );
    assert_eq!(
        fs::read_to_string(root.join("basedef/hooks/pre-deploy")).unwrap(),
        "#!/bin/sh\nexit 0\n"
    );
    assert_eq!(
        fs::read_to_string(root.join(".gitignore")).unwrap(),
        "/target/\n.env\n.env.*\nbasedef/secrets*\nbasedef/logs/\nbasedef/*.ssh.json\nbasedef/*.cloud-init.sh\n*.token\n*.key\n"
    );
    assert_eq!(
        fs::read_to_string(root.join(".dockerignore")).unwrap(),
        "# build context\nbasedef/secrets*\n.env\n.env.*\nbasedef/logs/\nbasedef/*.ssh.json\nbasedef/*.cloud-init.sh\n*.token\n*.key\n"
    );

    // The other samples are filled in without touching the custom one.
    assert!(root.join("basedef/hooks/post-deploy.sample").is_file());
}

#[test]
fn init_keeps_auxiliary_assets_at_the_project_root_for_nested_manifests() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    ok(basedef(root).args(["init", "-c", "config/deploy/project.yml"]));

    assert!(root.join("config/deploy/project.yml").is_file());
    assert!(root.join("basedef/secrets").is_file());
    #[cfg(unix)]
    assert!(root.join("basedef/hooks/pre-build.sample").is_file());
    #[cfg(windows)]
    assert!(root.join("basedef/hooks/pre-build.ps1.sample").is_file());
    assert!(root.join(".gitignore").is_file());
    assert!(root.join(".dockerignore").is_file());
    assert!(!root.join("config/basedef").exists());
    assert!(!root.join("config/deploy/basedef").exists());
    assert!(!root.join("config/.gitignore").exists());
    ok(basedef(root).args(["-c", "config/deploy/project.yml", "manifest", "check"]));
}

#[test]
fn init_refuses_an_existing_manifest_before_creating_any_assets() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(manifest_path(root), "base: kept\n").unwrap();
    fs::write(root.join(".gitignore"), "already\n").unwrap();

    rejected(basedef(root).arg("init"), "File exists");

    assert_eq!(
        fs::read_to_string(root.join("basedef/basedef.yml")).unwrap(),
        "base: kept\n"
    );
    assert_eq!(
        fs::read_to_string(root.join(".gitignore")).unwrap(),
        "already\n"
    );
    assert!(!root.join("basedef/secrets").exists());
    assert!(!root.join("basedef/hooks").exists());
    assert!(!root.join(".dockerignore").exists());
}

#[cfg(unix)]
#[test]
fn init_rejects_auxiliary_symlinks_before_writing_anywhere() {
    let project = tempdir().unwrap();
    let outside = tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), project.path().join("basedef")).unwrap();
    rejected(basedef(project.path()).arg("init"), "symlink");
    assert!(!outside.path().join("secrets").exists());
    assert!(!outside.path().join("hooks").exists());
    assert!(!project.path().join("basedef/basedef.yml").exists());

    let project = tempdir().unwrap();
    let outside = tempdir().unwrap();
    let target = outside.path().join("gitignore");
    fs::write(&target, "keep\n").unwrap();
    std::os::unix::fs::symlink(&target, project.path().join(".gitignore")).unwrap();
    rejected(basedef(project.path()).arg("init"), "symlink");
    assert_eq!(fs::read_to_string(&target).unwrap(), "keep\n");
    assert!(!project.path().join("basedef/basedef.yml").exists());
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
fn alias_lookup_uses_the_selected_manifest_even_when_selectors_follow_the_name() {
    let dir = tempdir().unwrap();
    let cli = || basedef(dir.path());
    fs::write(
        dir.path().join("app.yml"),
        "base: test\nhosts: {edge: {}}\naliases: {current: [callsign, missing]}\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("app.lab.yml"),
        "base: lab\naliases: {current: [manifest, check], lab-only: [manifest, check]}\n",
    )
    .unwrap();
    for args in [
        &["-c", "app.yml", "current", "-d", "lab"][..],
        &["-c", "app.yml", "lab-only", "--destination=lab"],
        &["current", "-c", "app.yml", "-dlab"],
        &["lab-only", "-capp.yml", "--destination", "lab"],
        &["current", "--manifest=app.yml", "--destination=lab"],
    ] {
        assert_eq!(ok(cli().args(args)).trim(), "lab: valid Manifest");
    }
    rejected(
        cli().args(["lab-only", "-c", "app.yml"]),
        "unknown command lab-only",
    );
}

#[test]
fn an_exec_alias_preserves_program_flags_that_look_like_selectors() {
    let dir = tempdir().unwrap();
    fs::write(
        manifest_path(dir.path()),
        "base: lab\nhosts: {edge: {}}\naliases: {sql: [accessory, exec, absent, psql]}\n",
    )
    .unwrap();
    rejected(
        basedef(dir.path()).args(["sql", "-c", "select 1", "-d", "test"]),
        "unknown workload absent",
    );
}

#[test]
fn no_implicit_vault_or_env_file_and_no_plaintext_in_manifest_output() {
    let dir = tempdir().unwrap();
    let cli = || basedef(dir.path());
    let path = manifest_path(dir.path());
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
    fs::create_dir(dir.path().join("basedef")).unwrap();
    fs::write(dir.path().join("basedef/secrets"), "PASSWORD=development\n").unwrap();
    fs::write(dir.path().join("basedef/secrets-common"), "TOKEN=shared\n").unwrap();
    fs::write(dir.path().join("basedef/basedef.prod.yml"), "base: prod\n").unwrap();
    let path = manifest_path(dir.path());
    let base = "base: demo\nhosts: {edge: {address: local}}\nservices:\n  api:\n    hosts: [edge]\n    artifact: api\n    env:\n";
    fs::write(&path, format!("{base}      secret: [TOKEN, PASSWORD]\n")).unwrap();
    rejected(
        cli().args(["secrets", "init", "prod"]),
        "requires a deadbolt:// reference",
    );
    rejected(
        cli().env("PASSWORD", "shell").args(["setup", "-d", "prod"]),
        "missing env-file key PASSWORD",
    );
    fs::write(dir.path().join("basedef/secrets.prod"), "PASSWORD=\n").unwrap();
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

#[cfg(unix)]
#[test]
fn an_unavailable_deploy_lock_prevents_hooks_even_for_prebuilt_and_aliased_releases() {
    let dir = tempdir().unwrap();
    let cli = || basedef(dir.path());
    fs::write(
        manifest_path(dir.path()),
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
  gpu-only: [deploy, -P, --skip-apply, --tag, gpu]
"#,
    )
    .unwrap();
    let hooks = dir.path().join("basedef/hooks");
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
        cli().args(["deploy", "api", "--skip-apply", "--version", "v2"]),
        "reserve all Hosts",
    );
    rejected(
        cli().args([
            "deploy",
            "api",
            "--skip-push",
            "--skip-apply",
            "--version",
            "v3",
        ]),
        "reserve all Hosts",
    );
    rejected(
        cli().args(["--site", "home", "gpu-only"]),
        "no matching Hosts",
    );
    rejected(cli().args(["gpu-only", "--host", "a"]), "no matching Hosts");
    rejected(cli().arg("gpu-only"), "reserve all Hosts");
    assert!(!dir.path().join("events").exists());
}

#[cfg(unix)]
#[test]
fn deploy_preflights_apply_before_hooks_but_not_for_deploy_only_jobs() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(
        manifest_path(root),
        "base: shop
hosts: {edge: {}, data: {}}
services:
  api: {hosts: [edge], artifact: api:v2}
accessories:
  db: {hosts: [data], artifact: postgres:17, env: {secret: [DB_PASSWORD]}}
",
    )
    .unwrap();
    let hooks = root.join("basedef/hooks");
    fs::create_dir(&hooks).unwrap();
    for hook in ["pre-build", "pre-deploy"] {
        let path = hooks.join(hook);
        fs::write(&path, "#!/bin/sh\necho ran >> events\nexit 9\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let cli = || basedef(root);
    // The same Host filters apply to the full Manifest, even for a named Service.
    for args in [
        &["deploy", "api", "--version", "v2"][..],
        &["deploy", "api", "-P"],
        &["deploy", "--local-image"],
    ] {
        rejected(cli().args(args), "missing env-file key DB_PASSWORD");
    }
    rejected(
        cli().args(["--host", "edge", "deploy", "api", "-P"]),
        "no pinned endpoint",
    );
    rejected(
        cli().args(["--host", "data", "deploy", "-P"]),
        "no matching workloads",
    );
    rejected(cli().args(["deploy", "unknown", "-P"]), "unknown Service");
    rejected(
        cli().args(["deploy", "api", "--version", "bad/tag"]),
        "valid Release tag",
    );
    assert!(!root.join("events").exists());

    for auth in ["BASEDEF_DEPLOY_TOKEN", "BASEDEF_GITHUB_AUDIENCE"] {
        rejected(
            cli().env(auth, "test-only").args(["deploy", "api", "-P"]),
            "no pinned endpoint",
        );
    }
    rejected(
        cli().args(["deploy", "api", "-P", "--skip-apply"]),
        "no pinned endpoint",
    );
    assert!(!root.join("events").exists());
}

#[cfg(windows)]
#[test]
fn powershell_hook_stops_build_and_writes_a_local_log() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("project with spaces");
    fs::create_dir(&root).unwrap();
    ok(basedef(&root).arg("init"));
    fs::write(
        manifest_path(&root),
        "base: win\nhosts: {edge: {}}\nservices: {api: {artifact: image:v1, hosts: [edge]}}\noutput: {file: {path: logs}}\n",
    ).unwrap();
    let hooks = root.join("basedef/hooks");
    fs::rename(
        hooks.join("pre-build.ps1.sample"),
        hooks.join("pre-build.ps1"),
    )
    .unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(hooks.join("pre-build.ps1"))
        .and_then(|mut f| {
            use std::io::Write;
            f.write_all(b"\r\nexit 17\r\n")
        })
        .unwrap();
    let mut cmd = basedef(&root);
    cmd.env("PATH", std::env::var_os("PATH").unwrap()).args([
        "build",
        "push",
        "api",
        "--version",
        "v1",
    ]);
    rejected(&mut cmd, "hook pre-build");
    let log = root
        .join("logs")
        .read_dir()
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let text = fs::read_to_string(log.path()).unwrap();
    assert!(
        text.contains("pre-build: win api v1") && text.contains("build push failed"),
        "{text}"
    );
}

#[test]
fn setup_rejects_an_unplaced_or_unknown_service_before_reading_secrets_or_enrolling() {
    let dir = tempdir().unwrap();
    fs::write(
        manifest_path(dir.path()),
        "base: shop
hosts: {edge: {}, data: {}}
services:
  api: {hosts: [edge], artifact: api}
accessories:
  postgres: {hosts: [data], artifact: 'postgres:17', env: {secret: [POSTGRES_PASSWORD]}}
",
    )
    .unwrap();
    for (name, reason) in [
        ("api", "api: no matching Hosts"),
        ("typo", "unknown Service typo"),
        ("postgres", "unknown Service postgres"),
    ] {
        rejected(
            basedef(dir.path()).args(["--host", "data", "setup", name]),
            reason,
        );
    }
    assert!(!dir.path().join(".basedef/controller.key").exists());
}

#[test]
fn host_setup_requires_approval_for_the_selected_remote_hosts() {
    let dir = tempdir().unwrap();
    fs::write(
        manifest_path(dir.path()),
        "base: prod\nhosts:\n  edge: {address: deploy@edge.example.org}\n  db: {address: deploy@db.example.org}\n",
    )
    .unwrap();
    rejected(
        basedef(dir.path()).args(["--host", "edge", "host", "setup"]),
        "host setup on edge requires --yes",
    );
}

#[test]
fn ci_credentials_do_not_fall_back_to_local_docker_or_ssh() {
    let dir = tempdir().unwrap();
    for (mode, address) in [("local", "local"), ("ssh", "user@example.test")] {
        fs::write(manifest_path(dir.path()),format!("base: prod\ncontrol: {{transport: {mode}}}\nhosts: {{node: {{address: {address}}}}}\n")).unwrap();
        for variable in ["BASEDEF_DEPLOY_TOKEN", "BASEDEF_GITHUB_AUDIENCE"] {
            let mut cli = basedef(dir.path());
            rejected(
                cli.env(variable, "test-only").arg("status"),
                "cannot use the bootstrap/admin channel",
            );
            rejected(
                basedef(dir.path())
                    .env(variable, "test-only")
                    .args(["host", "setup", "--yes"]),
                "CI Deploy credentials cannot use host setup",
            );
            for args in [
                &["host", "access", "--yes"][..],
                &["host", "setup", "--opkssh", "--yes"],
                &["host", "bootstrap", "--opkssh", "--yes"],
            ] {
                rejected(
                    basedef(dir.path()).env(variable, "test-only").args(args),
                    "CI Deploy credentials cannot configure SSH access",
                );
            }
            rejected(
                basedef(dir.path()).env(variable, "test-only").args([
                    "host",
                    "upgrade",
                    "--offline",
                ]),
                "CI Deploy credentials cannot use host upgrade",
            );
        }
    }
}

#[test]
fn only_explicit_callsigns_generate_nearest_and_exact_wire_names() {
    let dir = tempdir().unwrap();
    let cli = || basedef(dir.path());
    fs::write(
        manifest_path(dir.path()),
        r#"
base: lab
hosts: {hostxyz: {}, edge: {}}
wires: {asia: {}, africa: {}}
services:
  worker: {hosts: [edge], artifact: app, port: 9000, wires: [asia, africa]}
  db: {hosts: [edge], artifact: postgres, port: 5432, callsign: cache, wires: [africa]}
accessories:
  redis: {hosts: [hostxyz], artifact: redis, port: 6379, callsign: cache, wires: [default, asia]}
"#,
    )
    .unwrap();
    assert_eq!(
        ok(cli().args(["callsign", "redis"])),
        "cache.wire:6379\ncache.asia.wire:6379\n"
    );
    assert_eq!(
        ok(cli().args([
            "--host", "hostxyz", "callsign", "redis", "--wire", "default"
        ])),
        "cache.hostxyz.wire:6379\n"
    );
    assert_eq!(
        ok(cli().args(["callsign", "db", "--host", "edge"])),
        "cache.edge.africa.wire:5432\n"
    );
    rejected(
        cli().args(["callsign", "redis", "--host", "edge"]),
        "not placed on edge",
    );
    rejected(
        cli().args(["callsign", "redis", "--wire", "africa"]),
        "not on Wire africa",
    );
    rejected(cli().args(["callsign", "worker"]), "no explicit Callsign");
}

#[test]
fn collisions_stop_all_mutations_before_build_or_host_access() {
    let dir = tempdir().unwrap();
    let cli = || basedef(dir.path());
    fs::write(
        manifest_path(dir.path()),
        r#"
base: prod
hosts: {asia: {address: local}, edge: {address: local}}
wires: {asia: {}}
services:
  api: {hosts: [asia], artifact: app, callsign: cache, port: 3000}
accessories:
  redis: {hosts: [edge], artifact: redis, callsign: cache, port: 6379}
"#,
    )
    .unwrap();
    for args in [
        &["deploy", "api", "--host", "asia"][..],
        &["deploy", "api", "-P", "--version", "v1"],
        &["build", "push", "api"],
        &["setup"],
        &["host", "setup", "--yes"],
        &["manifest", "apply"],
    ] {
        rejected(
            cli().args(args),
            "Callsign conflict: cache.wire is claimed by api and redis",
        );
    }
    fs::write(
        dir.path().join("basedef/basedef.test.yml"),
        "accessories: {redis: {wires: [asia]}}\n",
    )
    .unwrap();
    rejected(
        cli().args(["-d", "test", "manifest", "check"]),
        "Callsign conflict: cache.asia.wire",
    );
    for reserved in ["dns", "switchboard", "localhost", "bd-prod-agent"] {
        fs::write(
            dir.path().join("basedef/basedef.test.yml"),
            format!("services: {{api: {{callsign: {reserved}}}}}\n"),
        )
        .unwrap();
        rejected(cli().args(["-d", "test", "deploy"]), "reserved Callsign");
    }
}

#[test]
fn destructive_or_ambiguous_operations_fail_before_host_access() {
    let dir = tempdir().unwrap();
    let cli = || basedef(dir.path());
    fs::write(
        manifest_path(dir.path()),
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
