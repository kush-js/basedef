//! Buildx runs on the developer/CI machine. Hosts pull using their own credentials.

#[cfg(target_os = "linux")]
use crate::Context;
use crate::{
    manifest::{Manifest, Service},
    output, secrets,
};
use anyhow::{Context as _, Result, ensure};
#[cfg(target_os = "linux")]
use base64::{Engine, engine::general_purpose::URL_SAFE};
#[cfg(target_os = "linux")]
use serde_json::json;
use std::{path::Path, process::Stdio};
use tokio::{io::AsyncWriteExt, process::Command};

pub async fn run(cmd: &mut Command) -> Result<()> {
    let status = output::status(cmd).await?;
    ensure!(
        status.success(),
        "{} returned {status}",
        cmd.as_std().get_program().to_string_lossy()
    );
    Ok(())
}

pub async fn hook(name: &str, base: &str, service: &str, version: &str) -> Result<()> {
    let path = Path::new(crate::init::HOOKS_DIR).join(name);
    #[cfg(windows)]
    let powershell = path.with_extension("ps1");
    #[cfg(windows)]
    let path = if powershell.try_exists()? {
        powershell
    } else {
        path
    };
    if path.try_exists()? {
        output::note(format_args!("{service}: hook {name}"));
        #[cfg(windows)]
        let mut command = if path.extension().is_some_and(|ext| ext == "ps1") {
            let mut shell = Command::new("powershell.exe");
            shell
                .args(["-NoProfile", "-NonInteractive", "-File"])
                .arg(&path);
            shell
        } else {
            let mut shell = Command::new("sh");
            shell.arg(&path);
            shell
        };
        #[cfg(not(windows))]
        let mut command = Command::new(&path);
        run(command
            .env("BASEDEF_BASE", base)
            .env("BASEDEF_SERVICE", service)
            .env("BASEDEF_RELEASE", version))
        .await
        .with_context(|| format!("hook {name}"))?;
    }
    Ok(())
}

fn split_ref(image: &str) -> (&str, Option<&str>) {
    if let Some((repo, digest)) = image.split_once('@') {
        return (repo, Some(digest));
    }
    match image.rsplit_once(':') {
        Some((repo, tag)) if !tag.contains('/') => (repo, Some(tag)),
        _ => (image, None),
    }
}

pub fn artifact(svc: &Service, version: &str) -> Result<String> {
    let (repo, pinned) = split_ref(&svc.artifact);
    if svc.artifact.contains('@') {
        ensure!(
            pinned == Some(version),
            "cannot override a digest-pinned Artifact"
        );
        return Ok(svc.artifact.clone());
    }
    ensure!(
        !version.is_empty()
            && version.len() <= 128
            && !version.starts_with(['-', '.'])
            && version
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c)),
        "expected a valid Release tag, not an image or URL"
    );
    Ok(format!("{repo}:{version}"))
}

pub async fn version(svc: &Service, explicit: Option<&str>, skip: bool) -> Result<String> {
    if let Some(tag) = explicit {
        return Ok(tag.into());
    }
    if skip && let Some(tag) = split_ref(&svc.artifact).1 {
        return Ok(tag.into());
    }
    let rev = Command::new("git")
        .args(["rev-parse", "--verify", "HEAD"])
        .output()
        .await
        .context("read Git version or pass --version")?;
    ensure!(
        rev.status.success(),
        "not a Git checkout; pass --version TAG"
    );
    let mut tag = String::from_utf8(rev.stdout)?.trim().to_owned();
    let dirty = Command::new("git")
        .args(["status", "--porcelain"])
        .output()
        .await?;
    ensure!(dirty.status.success(), "could not check Git working tree");
    if !dirty.stdout.is_empty() {
        ensure!(
            !skip,
            "dirty checkout: use --version TAG to deploy a prebuilt Artifact"
        );
        tag.push_str(&format!("-dirty-{:08x}", rand::random::<u32>()));
    }
    Ok(tag)
}

pub async fn login(m: &Manifest, destination: Option<&str>) -> Result<()> {
    let registry = m
        .registry
        .as_ref()
        .context("registry configuration required")?;
    let secret = if let Some(key) = registry.password.strip_prefix("dotenv://") {
        secrets::dotenv::registry_password(m, destination, key)?
    } else {
        let name = registry.password.strip_prefix("env://").context(
            "operator login requires env:// or dotenv://; otherwise use docker login on the builder",
        )?;
        std::env::var(name).with_context(|| format!("set {name} for builder authentication"))?
    };
    let mut child = Command::new("docker")
        .args([
            "login",
            "--username",
            &registry.username,
            "--password-stdin",
            &registry.server,
        ])
        .stdin(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(secret.as_bytes())
        .await?;
    ensure!(child.wait().await?.success(), "registry login failed");
    Ok(())
}

pub async fn build(
    m: &Manifest,
    name: &str,
    version: &str,
    no_cache: bool,
    push: bool,
) -> Result<()> {
    let svc = m.workload(name)?;
    let image = artifact(svc, version)?;
    ensure!(
        !image.contains('@'),
        "digest-pinned Artifacts require --skip-push"
    );
    hook("pre-build", &m.base, name, version).await?;
    if push
        && let Some(registry) = &m.registry
        && registry
            .password
            .strip_prefix("env://")
            .is_some_and(|k| std::env::var_os(k).is_some())
    {
        login(m, None).await?;
    }
    let b = &svc.builder;
    let mut cmd = Command::new("docker");
    cmd.args([
        "buildx",
        "build",
        if push { "--push" } else { "--load" },
        "--tag",
        &image,
    ]);
    if no_cache {
        cmd.arg("--no-cache");
    }
    if !b.platforms.is_empty() {
        cmd.arg("--platform").arg(b.platforms.join(","));
    }
    for (flag, value) in [
        ("--builder", &b.remote),
        ("--target", &b.target),
        ("--file", &b.dockerfile),
        ("--cache-from", &b.cache_from),
        ("--cache-to", &b.cache_to),
    ] {
        if let Some(v) = value {
            cmd.args([flag, v]);
        }
    }
    for (key, value) in &b.args {
        cmd.arg("--build-arg").arg(format!("{key}={value}"));
    }
    output::note(format_args!("{name}: building {image}"));
    run(cmd.arg("--").arg(b.context.as_deref().unwrap_or("."))).await?;
    output::progress(format_args!("{name}: built {image}"));
    Ok(())
}

#[cfg(target_os = "linux")]
pub async fn pull(
    ctx: &Context,
    m: &Manifest,
    svc: &Service,
    version: &str,
    local: bool,
) -> Result<String> {
    let image = artifact(svc, version)?;
    if !local {
        let mut auth = None;
        if let Some(reg) = &m.registry
            && reg.applies(&image)
        {
            let secret = secrets::resolve(ctx, m, &reg.password).await?;
            let data =
                json!({"username":reg.username,"password":secret,"serveraddress":reg.server});
            auth = Some(URL_SAFE.encode(serde_json::to_vec(&data)?));
        }
        ctx.docker.pull(&image, auth).await?;
    }
    match ctx.docker.image_id(&image).await? {
        Some(id) => Ok(id),
        None => anyhow::bail!("{image} is not available on {}", ctx.host),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn pinned_artifacts_do_not_depend_on_a_checkout_or_accept_digest_overrides() -> Result<()>
    {
        let mut service: Service =
            serde_yaml_ng::from_str("artifact: localhost:5000/team/api:stable\nhosts: [edge]")?;
        let selected = version(&service, None, true).await?;
        assert_eq!(
            artifact(&service, &selected)?,
            "localhost:5000/team/api:stable"
        );
        assert_eq!(
            artifact(&service, "v2.4-rc1")?,
            "localhost:5000/team/api:v2.4-rc1"
        );

        let digest = format!("sha256:{}", "ab".repeat(32));
        service.artifact = format!("localhost:5000/team/api@{digest}");
        let selected = version(&service, None, true).await?;
        assert_eq!(artifact(&service, &selected)?, service.artifact);
        assert!(artifact(&service, "latest").is_err());
        Ok(())
    }

    #[test]
    fn a_release_tag_cannot_redirect_an_authorized_pull_to_another_repository() {
        let service: Service =
            serde_yaml_ng::from_str("artifact: images.test/team/api\nhosts: [edge]").unwrap();
        for bad in [
            "",
            "-tag",
            ".tag",
            "../other",
            "other:v1",
            "v1@sha256:abcd",
            "with space",
            "v1\n",
        ] {
            assert!(artifact(&service, bad).is_err(), "{bad:?}");
        }
        assert!(artifact(&service, &"a".repeat(129)).is_err());
        assert_eq!(
            artifact(&service, &"a".repeat(128)).unwrap(),
            format!("images.test/team/api:{}", "a".repeat(128))
        );
    }

    #[test]
    fn registry_port_does_not_count_as_a_release_tag() {
        assert_eq!(
            split_ref("localhost:5000/org/api"),
            ("localhost:5000/org/api", None)
        );
        assert_eq!(
            split_ref("localhost:5000/org/api:sha"),
            ("localhost:5000/org/api", Some("sha"))
        );
        assert_eq!(
            split_ref("org/api@sha256:aa"),
            ("org/api", Some("sha256:aa"))
        );
    }
}
