//! Explicit secret sources. Only admin Apply may supply operator env-file values;
//! the Host resolves the remaining references without exposing them to CI.

#[cfg(target_os = "linux")]
mod deadbolt;
pub(crate) mod dotenv;
mod onepassword;

use std::collections::BTreeMap;
#[cfg(any(target_os = "linux", test))]
use std::collections::BTreeSet;
use std::path::PathBuf;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
#[cfg(target_os = "linux")]
use tokio::io::AsyncReadExt;

#[cfg(target_os = "linux")]
use crate::Context;
use crate::manifest::Manifest;
#[cfg(target_os = "linux")]
pub use deadbolt::deadbolt_join;

const MAX_SECRET: usize = 10 * 1024 * 1024;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Secrets {
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<Provider>,
    #[serde(skip_serializing_if = "Option::is_none")]
    env_file: Option<PathBuf>,
    onepassword: onepassword::Connect,
    // Never serialize values into a Manifest, including CLI output and public pins.
    #[cfg(target_os = "linux")]
    #[serde(skip)]
    pub(crate) values: dotenv::Values,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Provider {
    Deadbolt,
    #[serde(rename = "1password")]
    OnePassword,
}

enum Reference<'a> {
    Deadbolt,
    OnePassword(onepassword::Reference<'a>),
    Local(Local<'a>),
    Dotenv(&'a str),
}

enum Local<'a> {
    Env(&'a str),
    File(&'a str),
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
}

impl<'a> Local<'a> {
    fn from_parts(scheme: &str, path: &'a str) -> Option<Self> {
        match scheme {
            "env" => Some(Self::Env(path)),
            "file" => Some(Self::File(path)),
            _ => None,
        }
    }

    fn validate(&self) -> Result<()> {
        match self {
            Self::Env(name) => ensure!(
                valid_name(name),
                "expected env://NAME with a valid environment variable name"
            ),
            // These are Linux Host paths, not paths on the operator's computer.
            Self::File(path) => ensure!(
                path.starts_with('/')
                    && !path.chars().any(char::is_control)
                    && path[1..].split('/').all(|p| !matches!(p, "" | "." | ".."))
                    && !matches!(path.split('/').nth(1), Some("proc" | "sys" | "dev")),
                "expected file:///absolute/path to a regular secret file"
            ),
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    async fn read(self, ctx: &Context) -> Result<String> {
        match self {
            Self::Env(name) => std::env::var(name)
                .map_err(|_| anyhow!("agent environment variable {name} is missing or not UTF-8")),
            Self::File(path) => {
                let path = std::path::Path::new(path);
                ensure!(
                    path != ctx.root.join(deadbolt::KEY_FILE),
                    "reserved secret path"
                );
                let mut options = tokio::fs::OpenOptions::new();
                options.read(true);
                options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY);
                let file = options
                    .open(path)
                    .await
                    .context("opening agent secret file")?;
                let meta = file.metadata().await?;
                ensure!(meta.is_file(), "secret path is not a regular file");
                ensure!(
                    meta.len() <= MAX_SECRET as u64,
                    "secret file exceeds 10 MiB"
                );
                let mut value = String::with_capacity(meta.len() as usize);
                file.take(MAX_SECRET as u64 + 1)
                    .read_to_string(&mut value)
                    .await
                    .context("reading UTF-8 agent secret file")?;
                ensure!(value.len() <= MAX_SECRET, "secret file exceeds 10 MiB");
                Ok(value)
            }
        }
    }
}

fn validate_deadbolt_path(path: &str) -> Result<()> {
    const EXPECTED: &str =
        "expected deadbolt://[vault/]item/field, with / and % in names percent-encoded";
    ensure!(matches!(path.split('/').count(), 2 | 3), EXPECTED);
    for name in path.split('/') {
        ensure!(!name.trim().is_empty(), EXPECTED);
        if !name.contains('%') {
            continue;
        }
        let mut parts = name.split('%');
        let mut bytes = Vec::with_capacity(name.len());
        bytes.extend_from_slice(parts.next().unwrap_or_default().as_bytes());
        for escaped in parts {
            let (digits, rest) = escaped.split_at_checked(2).context(EXPECTED)?;
            ensure!(digits.bytes().all(|d| d.is_ascii_hexdigit()), EXPECTED);
            bytes.push(u8::from_str_radix(digits, 16)?);
            bytes.extend_from_slice(rest.as_bytes());
        }
        let decoded = std::str::from_utf8(&bytes).map_err(|_| anyhow!(EXPECTED))?;
        ensure!(
            !decoded.trim().is_empty() && !decoded.chars().any(char::is_control),
            EXPECTED
        );
    }
    Ok(())
}

impl<'a> Reference<'a> {
    fn parse(reference: &'a str, provider: Option<Provider>) -> Result<Self> {
        ensure!(
            reference.len() <= 4096 && !reference.chars().any(char::is_control),
            "invalid secret reference"
        );
        let Some((scheme, path)) = reference.split_once("://") else {
            bail!("expected a secret reference, not a literal value");
        };
        let scheme = match scheme {
            "secret" => match provider.context("secret:// requires secrets.provider: deadbolt or 1password; otherwise use an explicit reference")? {
                Provider::Deadbolt => "deadbolt",
                Provider::OnePassword => "op",
            },
            explicit => explicit,
        };
        let parsed = match scheme {
            "deadbolt" => Self::Deadbolt,
            "op" => Self::OnePassword(onepassword::Reference::split(path)?),
            "dotenv" => Self::Dotenv(path),
            _ => Self::Local(Local::from_parts(scheme, path).context(
                "unknown secret scheme; use dotenv://, env://, file://, deadbolt:// or op://",
            )?),
        };
        match &parsed {
            Self::Deadbolt => validate_deadbolt_path(path)?,
            Self::OnePassword(reference) => reference.validate()?,
            Self::Local(local) => local.validate()?,
            Self::Dotenv(name) => ensure!(
                valid_name(name),
                "expected dotenv://NAME with a valid env-file key"
            ),
        }
        Ok(parsed)
    }
}

// TLS/Wire validate syntax independently; the Manifest checks the configured provider.
pub fn validate_ref(reference: &str) -> Result<()> {
    if reference.starts_with("secret://") {
        Reference::parse(reference, Some(Provider::OnePassword))
            .or_else(|_| Reference::parse(reference, Some(Provider::Deadbolt)))?;
    } else {
        Reference::parse(reference, None)?;
    }
    Ok(())
}

// Use the same overrides as deployment. A global secret shadowed on this Host
// must not require vault access here, and accessories never inherit globals.
fn effective<'a>(
    local: &'a BTreeMap<String, String>,
    global: Option<&'a BTreeMap<String, String>>,
) -> impl Iterator<Item = (&'a String, &'a String)> {
    let inherited = global
        .into_iter()
        .flatten()
        .filter(move |(key, _)| !local.contains_key(*key));
    local.iter().chain(inherited)
}

fn refs<'a>(m: &'a Manifest, host: &'a str) -> impl Iterator<Item = (&'a str, &'a str, &'a str)> {
    let local = move || {
        m.workloads()
            .filter(move |(_, s)| s.hosts.iter().any(|h| h == host))
    };
    let registry = m
        .registry
        .iter()
        .filter(move |r| local().any(|(_, s)| r.applies(&s.artifact)));
    local()
        .flat_map(move |(name, s)| {
            let global = m.services.contains_key(name).then_some(&m.env);
            let headers = m
                .logging_for(name, s)
                .and_then(|log| log.otel.as_ref())
                .into_iter()
                .flat_map(|otel| &otel.headers);
            effective(&s.env.secret, global.map(|env| &env.secret))
                .chain(effective(&s.env.files, global.map(|env| &env.files)))
                .chain(headers)
                .map(move |(key, value)| (name.as_str(), key.as_str(), value.as_str()))
        })
        .chain(registry.map(|r| ("registry", "password", r.password.as_str())))
        .chain(
            crate::wire::secret_refs(m, host)
                .into_iter()
                .map(|r| ("wire", "credential", r)),
        )
        .chain(
            crate::manifest::ingress::secret_refs(m, host)
                .into_iter()
                .map(|r| ("ingress", "credential", r)),
        )
}

pub fn validate(m: &Manifest) -> Result<()> {
    m.secrets.onepassword.validate()?;
    let workloads = m.workloads().map(|(name, s)| (name.as_str(), &s.env));
    for (name, env) in std::iter::once(("global", &m.env)).chain(workloads) {
        for (key, reference) in env.secret.iter().chain(&env.files) {
            Reference::parse(reference, m.secrets.provider)
                .with_context(|| format!("invalid secret reference for {name} ({key})"))?;
        }
    }
    for logging in m
        .logging
        .iter()
        .chain(m.workloads().filter_map(|(_, s)| s.logging.as_ref()))
    {
        if let Some(otel) = &logging.otel {
            for reference in otel.headers.values() {
                Reference::parse(reference, m.secrets.provider)
                    .context("invalid logging.otel header reference")?;
            }
        }
    }
    if let Some(registry) = &m.registry {
        Reference::parse(&registry.password, m.secrets.provider)
            .context("invalid registry password reference")?;
    }
    for host in m.hosts.keys() {
        for reference in crate::wire::secret_refs(m, host)
            .into_iter()
            .chain(crate::manifest::ingress::secret_refs(m, host))
        {
            Reference::parse(reference, m.secrets.provider)
                .with_context(|| format!("invalid infrastructure secret reference for {host}"))?;
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub async fn resolve(ctx: &Context, m: &Manifest, reference: &str) -> Result<String> {
    let value = match Reference::parse(reference, m.secrets.provider)? {
        Reference::Dotenv(key) => m
            .secrets
            .values
            .get(key)
            .with_context(|| {
                format!("env-file key {key} not installed; run basedef manifest apply")
            })?
            .clone(),
        Reference::Deadbolt => deadbolt::read(ctx, reference).await?,
        Reference::OnePassword(reference) => m.secrets.onepassword.read(ctx, reference).await?,
        Reference::Local(local) => local.read(ctx).await?,
    };
    ensure!(!value.is_empty(), "secret value is empty");
    ensure!(
        value.len() <= MAX_SECRET && !value.contains('\0'),
        "expected a text secret of at most 10 MiB"
    );
    Ok(value)
}

#[cfg(target_os = "linux")]
pub async fn check(ctx: &Context, m: &Manifest) -> Result<()> {
    let mut checked = BTreeSet::new();
    for (scope, key, reference) in refs(m, &ctx.host) {
        if checked.insert(reference) {
            resolve(ctx, m, reference)
                .await
                .with_context(|| format!("checking {scope} secret {key}"))?;
        }
    }
    Ok(())
}

pub(crate) fn uses_deadbolt(m: &Manifest, host: &str) -> bool {
    refs(m, host).any(|(_, _, r)| {
        matches!(
            Reference::parse(r, m.secrets.provider),
            Ok(Reference::Deadbolt)
        )
    })
}

pub(crate) fn deadbolt_configured(m: &Manifest) -> bool {
    m.secrets.provider == Some(Provider::Deadbolt)
        || m.hosts.keys().any(|host| uses_deadbolt(m, host))
}

#[cfg(target_os = "linux")]
pub async fn reconcile(ctx: &Context, m: &Manifest) -> Result<()> {
    if uses_deadbolt(m, &ctx.host) {
        deadbolt::ready(ctx).await?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub async fn pair(ctx: &Context, m: &Manifest, code: &str) -> Result<()> {
    ensure!(
        uses_deadbolt(m, &ctx.host),
        "no Deadbolt references on this Host"
    );
    deadbolt::pair(ctx, code).await
}

#[cfg(target_os = "linux")]
pub async fn status(ctx: &Context, m: &Manifest) -> Result<String> {
    if uses_deadbolt(m, &ctx.host) {
        deadbolt::status(ctx).await
    } else {
        let count = refs(m, &ctx.host).count();
        Ok(if count == 0 {
            "No secret references on this Host".into()
        } else {
            format!("{count} secret references on this Host; run basedef secrets check to verify")
        })
    }
}

/// Limit chunked responses as well as those with a declared length. Neither
/// provider response bodies nor request URLs are safe to attach to errors.
pub(crate) async fn body(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    let len = response.content_length().unwrap_or(0);
    ensure!(len <= limit as u64, "provider response exceeds size limit");
    let mut bytes = Vec::with_capacity(len as usize);
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow!("reading provider response"))?
    {
        ensure!(
            chunk.len() <= limit - bytes.len(),
            "provider response exceeds size limit"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_literals_and_malformed_references_without_echoing_them() {
        for input in [
            "env://",
            "env://1NAME",
            "file://remote/file",
            "file://C:/vault/key",
            "file:///vault/../key",
            "file:///proc/1/environ",
            "deadbolt://item/%00",
            "deadbolt://it%ffem/field",
            "deadbolt://vault//field",
            "deadbolt://item/bad%",
            "op://vault/item",
        ] {
            assert!(validate_ref(input).is_err(), "{input}");
        }
        for input in [
            "sentinel",
            "env://TOKEN=sentinel",
            "op://v/i/f?attr=sentinel",
        ] {
            let error = validate_ref(input).unwrap_err();
            assert!(!format!("{error:#}").contains("sentinel"));
        }
    }

    #[test]
    fn only_effective_local_references_require_access() {
        let m: Manifest = serde_yaml_ng::from_str(
            r#"
base: infra
hosts: {api: {}, bg: {}, db: {}}
secrets:
  onepassword: {host: "https://connect.example", token: "file:///run/secrets/connect"}
env:
  secret: {TOKEN: "deadbolt://global/key"}
  files: {CERT: "deadbolt://global/cert"}
registry: {server: registry.test, username: pull, password: "env://PULL"}
services:
  app:
    hosts: [api]
    artifact: registry.test/image
    env:
      secret: {TOKEN: "env://LOCAL"}
      files: {CERT: "file:///run/secrets/cert"}
  worker: {hosts: [bg], artifact: worker}
accessories:
  cache: {hosts: [db], artifact: redis, env: {secret: {KEY: "env://CACHE"}}}
"#,
        )
        .unwrap();
        m.validate().unwrap();
        let values =
            |host: &'static str| refs(&m, host).map(|(_, _, r)| r).collect::<BTreeSet<_>>();
        assert_eq!(
            values("api"),
            BTreeSet::from(["env://LOCAL", "file:///run/secrets/cert", "env://PULL"])
        );
        assert_eq!(
            values("bg"),
            BTreeSet::from(["deadbolt://global/key", "deadbolt://global/cert"])
        );
        assert_eq!(values("db"), BTreeSet::from(["env://CACHE"]));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn preflight_reloads_the_effective_file_on_each_host() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut ctx = crate::agent::test_context(tmp.path())?;
        let global = tmp.path().join("private-global");
        let local = tmp.path().join("private-local");
        let reference = format!("file://{}", local.display());
        let m: Manifest = serde_json::from_value(serde_json::json!({
            "base": ctx.base,
            "hosts": {"edge": {}, "batch": {}},
            "env": {"files": {"TLS_KEY": format!("file://{}", global.display())}},
            "services": {
                "api": {"artifact": "api", "hosts": ["edge"],
                        "env": {"files": {"TLS_KEY": reference}}},
                "worker": {"artifact": "worker", "hosts": ["batch"]}
            }
        }))?;
        m.validate()?;

        crate::save(&local, b"first")?;
        check(&ctx, &m).await?;
        ctx.host = "batch".into();
        let error = format!("{:#}", check(&ctx, &m).await.unwrap_err());
        assert!(error.contains("worker secret TLS_KEY"), "{error}");
        assert!(!error.contains("private-global"));
        crate::save(&global, b"shared")?;
        check(&ctx, &m).await?;

        // A bad rotation must not fall back to the global or last good value.
        ctx.host = "edge".into();
        for (bytes, reason) in [
            (b"".as_slice(), "empty"),
            (b"sentinel\0", "text secret"),
            (b"sentinel\xff", "UTF-8"),
        ] {
            crate::save(&local, bytes)?;
            let error = format!("{:#}", check(&ctx, &m).await.unwrap_err());
            assert!(
                error.contains("api secret TLS_KEY") && error.contains(reason),
                "{error}"
            );
            assert!(!error.contains("private-local") && !error.contains("sentinel"));
        }
        let rotated = "  new key\nsecond line\r\n";
        crate::save(&local, rotated.as_bytes())?;
        check(&ctx, &m).await?;
        assert_eq!(resolve(&ctx, &m, &reference).await?, rotated);
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn file_references_reject_agent_keys_links_directories_and_oversize_files() -> Result<()>
    {
        let tmp = tempfile::tempdir()?;
        let ctx = crate::agent::test_context(tmp.path())?;
        let key = ctx.root.join(deadbolt::KEY_FILE);
        std::fs::write(&key, [b'a'; 64])?;
        let link = tmp.path().join("alias");
        std::os::unix::fs::symlink(&key, &link)?;
        for path in [key.as_path(), link.as_path(), tmp.path()] {
            assert!(
                Local::File(path.to_str().unwrap())
                    .read(&ctx)
                    .await
                    .is_err(),
                "accepted {}",
                path.display()
            );
        }

        let large = tmp.path().join("large");
        std::fs::File::create(&large)?.set_len(MAX_SECRET as u64 + 1)?;
        let error = Local::File(large.to_str().unwrap())
            .read(&ctx)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("exceeds"), "{error}");
        Ok(())
    }

    #[test]
    fn generic_references_require_opt_in_and_explicit_adapters_can_be_mixed() {
        let mut m: Manifest = serde_yaml_ng::from_str(
            "base: prod\nhosts: {edge: {}}\nservices:\n  api: {hosts: [edge], artifact: api, env: {secret: {TOKEN: 'secret://prod/app/token'}}}",
        ).unwrap();
        let error = m.validate().unwrap_err();
        assert!(format!("{error:#}").contains("secrets.provider"));
        assert!(!uses_deadbolt(&m, "edge"));

        m.secrets.provider = Some(Provider::OnePassword);
        m.validate().unwrap();
        assert!(!uses_deadbolt(&m, "edge"));
        assert!(matches!(
            Reference::parse("secret://prod/app/token", m.secrets.provider),
            Ok(Reference::OnePassword(_))
        ));
        assert!(matches!(
            Reference::parse("deadbolt://item/token", m.secrets.provider),
            Ok(Reference::Deadbolt)
        ));
        m.secrets.provider = Some(Provider::Deadbolt);
        m.validate().unwrap();
        assert!(uses_deadbolt(&m, "edge"));
        assert!(matches!(
            Reference::parse("op://Ops/App/API Key", m.secrets.provider),
            Ok(Reference::OnePassword(_))
        ));
    }
}
