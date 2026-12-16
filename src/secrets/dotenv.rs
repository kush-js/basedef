//! Read operator dotenv files without exporting them into the CLI, hooks or build.
//! Only explicitly referenced names belong in an individual Host's Apply payload.

#[cfg(target_os = "linux")]
use std::collections::BTreeSet;
use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, anyhow, ensure};
use serde::{Deserialize, Deserializer, de::Error};
#[cfg(target_os = "linux")]
use sha2::{Digest, Sha256};

use super::{MAX_SECRET, refs, valid_name};
use crate::{init::SECRETS_PATH, manifest::Manifest};

pub(crate) type Values = BTreeMap<String, String>;

// Kamal's list syntax is shorthand for the same named references we store in maps.
pub(crate) fn bindings<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Values, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Bindings {
        Named(Values),
        Keys(Vec<String>),
    }
    let keys = match Bindings::deserialize(deserializer)? {
        Bindings::Named(map) => return Ok(map),
        Bindings::Keys(keys) => keys,
    };
    let mut map = Values::new();
    for binding in &keys {
        let (name, key) = binding.split_once(':').unwrap_or((binding, binding));
        if !valid_name(name) || !valid_name(key) {
            return Err(D::Error::custom(
                "expected env.secret entries NAME or NAME:SOURCE",
            ));
        }
        if map
            .insert(name.to_owned(), format!("dotenv://{key}"))
            .is_some()
        {
            return Err(D::Error::custom("duplicate env.secret name"));
        }
    }
    Ok(map)
}

fn keys<'a>(m: &'a Manifest, host: &'a str) -> impl Iterator<Item = &'a str> {
    refs(m, host).filter_map(|(_, _, reference)| reference.strip_prefix("dotenv://"))
}

pub(crate) fn needed(m: &Manifest, host: &str) -> bool {
    keys(m, host).next().is_some()
}

fn read_file(path: &Path, optional: bool, values: &mut Values) -> Result<()> {
    let file = match fs::File::open(path) {
        Err(e) if optional && e.kind() == ErrorKind::NotFound => return Ok(()),
        result => result.with_context(|| format!("open env file {}", path.display()))?,
    };
    ensure!(
        file.metadata()?.is_file(),
        "expected a regular env file: {}",
        path.display()
    );
    for (index, entry) in dotenvy::from_read_iter(file).enumerate() {
        // The parser's error includes the original input, which may be a secret.
        let (key, value) = entry
            .map_err(|_| anyhow!("invalid entry {} in env file {}", index + 1, path.display()))?;
        values.insert(key, value);
    }
    Ok(())
}

pub(crate) fn load(m: &Manifest, destination: Option<&str>) -> Result<Values> {
    let mut values = Values::new();
    if let Some(path) = &m.secrets.env_file {
        read_file(path, false, &mut values)?;
    } else {
        read_file(Path::new("basedef/secrets-common"), true, &mut values)?;
        let mut path = PathBuf::from(SECRETS_PATH);
        if let Some(destination) = destination {
            path.set_extension(destination);
        }
        read_file(&path, true, &mut values)?;
    }
    Ok(values)
}

pub(crate) fn required<'a>(values: &'a Values, key: &str) -> Result<&'a str> {
    let value = values
        .get(key)
        .with_context(|| format!("missing env-file key {key}"))?;
    ensure!(
        !value.is_empty() && value.len() <= MAX_SECRET && !value.contains('\0'),
        "invalid or empty env-file key {key}"
    );
    Ok(value)
}

pub(crate) fn registry_password(
    m: &Manifest,
    destination: Option<&str>,
    key: &str,
) -> Result<String> {
    Ok(required(&load(m, destination)?, key)?.to_owned())
}

pub(crate) fn prepare(
    m: &Manifest,
    hosts: &[String],
    destination: Option<&str>,
) -> Result<BTreeMap<String, Values>> {
    let source = if hosts.iter().any(|host| needed(m, host)) {
        load(m, destination)?
    } else {
        Values::new()
    };
    let mut selected = BTreeMap::new();
    for host in hosts {
        let mut scoped = Values::new();
        for key in keys(m, host) {
            let value = required(&source, key).with_context(|| format!("Host {host}"))?;
            scoped
                .entry(key.to_owned())
                .or_insert_with(|| value.to_owned());
        }
        selected.insert(host.clone(), scoped);
    }
    Ok(selected)
}

#[cfg(target_os = "linux")]
pub(crate) fn verify(m: &Manifest, host: &str) -> Result<()> {
    let names: BTreeSet<_> = keys(m, host).collect();
    for key in &names {
        required(&m.secrets.values, key)?;
    }
    ensure!(
        names.len() == m.secrets.values.len(),
        "unexpected env-file keys for Host {host}"
    );
    Ok(())
}

// A changed Manifest cannot accidentally read the preceding Manifest's keys,
// even if the agent exits between the two atomic renames.
#[cfg(target_os = "linux")]
pub(crate) fn snapshot(root: &Path, manifest: &[u8]) -> PathBuf {
    root.join(format!(
        "dotenv-{}.json",
        hex::encode(Sha256::digest(manifest))
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn registry_uses_only_the_explicit_file_and_preserves_quoted_values() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(".env");
        let m: Manifest = serde_json::from_value(json!({
            "base":"prod", "hosts":{"api":{}}, "secrets":{"env_file":path},
            "registry":{"server":"registry.example","username":"ci","password":"dotenv://PASSWORD"},
            "services":{"api":{"hosts":["api"],"artifact":"registry.example/api"}}
        }))?;
        m.validate()?;
        fs::write(
            &path,
            "# operator credentials\nexport PASSWORD='abc$123=# xyz'\n",
        )?;
        assert_eq!(
            registry_password(&m, Some("prod"), "PASSWORD")?,
            "abc$123=# xyz"
        );
        let files = prepare(&m, &["api".into()], Some("prod"))?;
        assert_eq!(files["api"]["PASSWORD"], "abc$123=# xyz");
        fs::write(&path, "PASSWORD=\n")?;
        assert!(registry_password(&m, None, "PASSWORD").is_err());
        Ok(())
    }

    #[test]
    fn otlp_credentials_follow_effective_placement_not_service_environments() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("collector.env");
        fs::write(&path, "DEPLOY=operator\nTEAM=shared\nDB=database\n")?;
        let m: Manifest = serde_json::from_value(json!({
            "base":"lab", "hosts":{"api":{}, "jobs":{}, "data":{}, "cache":{}},
            "secrets":{"env_file":path},
            "output":{"otel":{"endpoint":"https://deploy.test","headers":{"authorization":"dotenv://DEPLOY"}}},
            "logging":{"otel":{"endpoint":"https://logs.test","headers":{"dd-api-key":"dotenv://TEAM"}}},
            "services":{
                "web":{"artifact":"web","hosts":["api"]},
                "worker":{"artifact":"worker","hosts":["jobs"],"logging":{}}
            },
            "accessories":{
                "redis":{"artifact":"redis","hosts":["cache"]},
                "postgres":{"artifact":"postgres","hosts":["data"],"logging":{
                    "otel":{"endpoint":"https://db.test","headers":{"x-sentry-auth":"dotenv://DB"}}
                }}
            }
        }))?;
        m.validate()?;
        let hosts = m.hosts.keys().cloned().collect::<Vec<_>>();
        let data = prepare(&m, &hosts, None)?;
        assert_eq!(
            data["api"],
            Values::from([("TEAM".into(), "shared".into())])
        );
        assert_eq!(
            data["data"],
            Values::from([("DB".into(), "database".into())])
        );
        assert!(data["jobs"].is_empty() && data["cache"].is_empty());
        fs::remove_file(path)?;
        assert!(prepare(&m, &["jobs".into(), "cache".into()], None).is_ok());
        assert!(prepare(&m, &["api".into()], None).is_err());
        Ok(())
    }

    #[test]
    fn scopes_credentials_to_matching_hosts_before_transfer() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("credentials");
        fs::write(&path, "APP=one\nWORKER=two\nIGNORED=unrelated\nCF=three\n")?;
        let m: Manifest = serde_json::from_value(json!({
            "base":"prod", "hosts":{"api":{},"worker":{},"redis":{}},
            "secrets":{"env_file":path}, "env":{"secret":["TOKEN:APP"]},
            "services":{
                "api":{"hosts":["api"],"artifact":"api","port":3000},
                "worker":{"hosts":["worker"],"artifact":"worker","env":{"secret":["TOKEN:WORKER"]}}
            },
            "accessories":{"cache":{"hosts":["redis"],"artifact":"redis"}},
            "ingress":{"hosts":["api"],"routes":{"api.example.org":"api"},"tunnel":"dotenv://CF"}
        }))?;
        m.validate()?;
        let files = prepare(&m, &["api".into(), "worker".into(), "redis".into()], None)?;
        assert_eq!(
            files["api"],
            Values::from([("APP".into(), "one".into()), ("CF".into(), "three".into())])
        );
        assert_eq!(
            files["worker"],
            Values::from([("WORKER".into(), "two".into())])
        );
        assert!(files["redis"].is_empty());
        fs::remove_file(path)?;
        assert!(prepare(&m, &["redis".into()], None)?["redis"].is_empty());
        Ok(())
    }
}
