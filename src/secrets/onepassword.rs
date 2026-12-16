//! Read through 1Password Connect, never a shell or a locally installed `op`.

use anyhow::{Context as _, Result, ensure};
use reqwest::Url;
use serde::{Deserialize, Serialize};

use super::Local;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Connect {
    host: Option<String>,
    token: Option<String>,
}

pub(super) struct Reference<'a> {
    vault: &'a str,
    item: &'a str,
    section: Option<&'a str>,
    field: &'a str,
}

impl<'a> Reference<'a> {
    const EXPECTED: &'static str =
        "expected op://vault/item/[section/]field (use IDs for special characters)";

    pub(super) fn split(path: &'a str) -> Result<Self> {
        let mut parts = path.split('/');
        let vault = parts.next().context(Self::EXPECTED)?;
        let item = parts.next().context(Self::EXPECTED)?;
        let third = parts.next().context(Self::EXPECTED)?;
        let (section, field) = match parts.next() {
            None => (None, third),
            Some(field) => (Some(third), field),
        };
        ensure!(parts.next().is_none(), Self::EXPECTED);
        Ok(Self {
            vault,
            item,
            section,
            field,
        })
    }

    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            [
                Some(self.vault),
                Some(self.item),
                self.section,
                Some(self.field)
            ]
            .into_iter()
            .flatten()
            .all(|p| {
                !p.trim().is_empty()
                    && p.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_. ".contains(&b))
            }),
            Self::EXPECTED
        );
        Ok(())
    }
}

fn endpoint(host: &str) -> Result<Url> {
    Url::parse(host)
        .ok()
        .filter(|u| {
            u.scheme() == "https"
                && u.has_host()
                && u.username().is_empty()
                && u.password().is_none()
                && u.path() == "/"
                && u.query().is_none()
                && u.fragment().is_none()
        })
        .context("1Password Connect requires an HTTPS origin without credentials, path or query")
}

impl Connect {
    pub(super) fn validate(&self) -> Result<()> {
        if let Some(host) = &self.host {
            endpoint(host)?;
        }
        self.token()
            .context("invalid 1Password Connect token reference")?;
        Ok(())
    }

    fn token(&self) -> Result<Local<'_>> {
        let Some(reference) = &self.token else {
            return Ok(Local::Env("OP_CONNECT_TOKEN"));
        };
        let token = reference
            .split_once("://")
            .and_then(|(scheme, path)| Local::from_parts(scheme, path))
            .context("expected an env:// or file:// credential reference")?;
        token.validate()?;
        Ok(token)
    }
}

#[cfg(target_os = "linux")]
mod agent {
    use std::sync::LazyLock;
    use std::time::Duration;

    use anyhow::{Context as _, Result, anyhow, ensure};
    use reqwest::{Client, Url, redirect};
    use serde::{Deserialize, de::DeserializeOwned};

    use super::{Connect, Reference, endpoint};
    use crate::{
        Context,
        secrets::{MAX_SECRET, body},
    };

    static CLIENT: LazyLock<reqwest::Result<Client>> = LazyLock::new(|| {
        Client::builder()
            .https_only(true)
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .build()
    });

    impl Connect {
        pub(in crate::secrets) async fn read(
            &self,
            ctx: &Context,
            reference: Reference<'_>,
        ) -> Result<String> {
            let host = match &self.host {
                Some(host) => endpoint(host)?,
                None => endpoint(
                    &std::env::var("OP_CONNECT_HOST")
                        .map_err(|_| anyhow!("set OP_CONNECT_HOST on the agent"))?,
                )?,
            };
            let token = self
                .token()?
                .read(ctx)
                .await
                .context("reading 1Password Connect token")?;
            let token = token.trim_end_matches(['\r', '\n']);
            ensure!(!token.is_empty(), "1Password Connect token is empty");
            let session = Session { host, token };
            let vault = session
                .id("/v1/vaults", "name", reference.vault, "vault")
                .await?;
            let items = format!("/v1/vaults/{vault}/items");
            let item = session.id(&items, "title", reference.item, "item").await?;
            let path = format!("{items}/{item}");
            let item: Item = decode(&session.get(&path, None).await?)?;
            match item.select(&reference)? {
                Selected::Value(value) => Ok(value),
                Selected::File(id) => {
                    // Never follow a server-supplied content_path with a bearer token.
                    ensure!(is_id(&id), "invalid 1Password attachment ID");
                    let file = session
                        .get(&format!("{path}/files/{id}/content"), None)
                        .await?;
                    String::from_utf8(file)
                        .map_err(|_| anyhow!("1Password attachment is not UTF-8"))
                }
            }
        }
    }

    struct Session<'a> {
        host: Url,
        token: &'a str,
    }

    fn is_id(value: &str) -> bool {
        value.len() == 26 && value.bytes().all(|b| b.is_ascii_alphanumeric())
    }

    impl Session<'_> {
        async fn get(&self, path: &str, filter: Option<&str>) -> Result<Vec<u8>> {
            let client = CLIENT
                .as_ref()
                .map_err(|_| anyhow!("initializing 1Password Connect client"))?;
            let mut request = client.get(self.host.join(path)?).bearer_auth(self.token);
            if let Some(filter) = filter {
                request = request.query(&[("filter", filter)]);
            }
            let response = request
                .send()
                .await
                .map_err(|_| anyhow!("1Password Connect request failed"))?;
            ensure!(
                response.status().is_success(),
                "1Password Connect returned HTTP {}",
                response.status().as_u16()
            );
            body(response, MAX_SECRET).await
        }

        async fn id(&self, path: &str, attribute: &str, name: &str, kind: &str) -> Result<String> {
            if is_id(name) {
                return Ok(name.to_ascii_lowercase());
            }
            // Reference names cannot contain quotes or backslashes. Only IDs
            // validated here are ever interpolated into a request path.
            let filter = format!("{attribute} eq \"{name}\"");
            let entries: Vec<Entry> = decode(&self.get(path, Some(&filter)).await?)?;
            let found = unique(
                entries
                    .into_iter()
                    .filter(|e| e.matches(name) && e.active()),
                kind,
            )?;
            ensure!(is_id(&found.id), "invalid 1Password {kind} ID");
            Ok(found.id)
        }
    }

    fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
        serde_json::from_slice(bytes).map_err(|_| anyhow!("invalid 1Password Connect response"))
    }

    fn unique<T>(mut matches: impl Iterator<Item = T>, kind: &str) -> Result<T> {
        let item = matches
            .next()
            .with_context(|| format!("1Password {kind} not found"))?;
        ensure!(
            matches.next().is_none(),
            "ambiguous 1Password {kind}; use an ID"
        );
        Ok(item)
    }

    #[derive(Deserialize)]
    struct Id {
        id: String,
    }

    #[derive(Deserialize)]
    struct Entry {
        id: String,
        #[serde(alias = "name", alias = "title")]
        label: Option<String>,
        state: Option<String>,
        section: Option<Id>,
        value: Option<String>,
    }

    impl Entry {
        fn matches(&self, name: &str) -> bool {
            self.id.eq_ignore_ascii_case(name)
                || self
                    .label
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(name))
        }

        fn active(&self) -> bool {
            !matches!(self.state.as_deref(), Some("ARCHIVED" | "DELETED"))
        }
    }

    #[derive(Deserialize)]
    struct Item {
        state: Option<String>,
        sections: Option<Vec<Entry>>,
        fields: Option<Vec<Entry>>,
        files: Option<Vec<Entry>>,
    }

    enum Selected {
        Value(String),
        File(String),
    }

    impl Item {
        fn select(self, reference: &Reference<'_>) -> Result<Selected> {
            ensure!(
                !matches!(self.state.as_deref(), Some("ARCHIVED" | "DELETED")),
                "1Password item is not active"
            );
            let section = match reference.section {
                Some(name) => Some(
                    unique(
                        self.sections
                            .into_iter()
                            .flatten()
                            .filter(|s| s.matches(name)),
                        "section",
                    )?
                    .id,
                ),
                None => None,
            };
            let fields = self.fields.into_iter().flatten().map(|e| (false, e));
            let files = self.files.into_iter().flatten().map(|e| (true, e));
            let candidates = fields.chain(files).filter(|(_, e)| {
                e.matches(reference.field)
                    && section
                        .as_ref()
                        .is_none_or(|s| e.section.as_ref().is_some_and(|id| &id.id == s))
            });
            let (file, entry) = unique(candidates, "field or attachment")?;
            if file {
                Ok(Selected::File(entry.id))
            } else {
                Ok(Selected::Value(
                    entry.value.context("1Password field has no value")?,
                ))
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn duplicate_field_labels_need_a_section_or_id() {
            let item = || {
                decode::<Item>(
                    br#"{
            "sections":[{"id":"s1","label":"Settings"}],
            "fields":[{"id":"first","label":"Key","value":"other"},
                      {"id":"second","label":"Key","section":{"id":"s1"},"value":"expected"}]
        }"#,
                )
                .unwrap()
            };
            assert!(
                item()
                    .select(&Reference::split("V/I/key").unwrap())
                    .is_err()
            );
            for path in ["V/I/settings/KEY", "V/I/second", "V/I/s1/second"] {
                assert!(
                    matches!(item().select(&Reference::split(path).unwrap()), Ok(Selected::Value(v)) if v == "expected")
                );
            }
            assert!(
                item()
                    .select(&Reference::split("V/I/s1/first").unwrap())
                    .is_err()
            );
        }

        #[test]
        fn attachments_cannot_shadow_fields_or_come_from_inactive_items() -> Result<()> {
            let item = || {
                decode::<Item>(br#"{
                "sections":[{"id":"s1","label":"TLS"}],
                "fields":[{"id":"note","label":"cert.pem","value":"sentinel"}],
                "files":[{"id":"abcdefghijklmnopqrstuvwxyz","name":"CERT.pem","section":{"id":"s1"}}]
            }"#)
            };
            let error = item()?
                .select(&Reference::split("V/I/cert.pem")?)
                .err()
                .expect("a label shared by a field and an attachment is ambiguous");
            assert!(error.to_string().contains("ambiguous"));
            assert!(!format!("{error:#}").contains("sentinel"));

            let file = Reference::split("V/I/TLS/cert.pem")?;
            assert!(matches!(
                item()?.select(&file)?,
                Selected::File(id) if id == "abcdefghijklmnopqrstuvwxyz"
            ));
            for state in ["ARCHIVED", "DELETED"] {
                let mut inactive = item()?;
                inactive.state = Some(state.into());
                assert!(inactive.select(&file).is_err(), "{state}");
            }
            Ok(())
        }

        #[test]
        fn token_and_payload_errors_do_not_echo_credentials() {
            for input in [
                "http://connect.example",
                "https://u:sentinel@connect.example",
                "https://connect.example/?key=sentinel",
            ] {
                let error = endpoint(input).unwrap_err();
                assert!(!format!("{error:#}").contains("sentinel"));
            }
            let cfg = Connect {
                token: Some("sentinel".into()),
                host: None,
            };
            assert!(!format!("{:#}", cfg.validate().unwrap_err()).contains("sentinel"));
            let error = decode::<Item>(br#"{"fields":"sentinel"}"#).err().unwrap();
            assert!(!format!("{error:#}").contains("sentinel"));
        }
    }
}
