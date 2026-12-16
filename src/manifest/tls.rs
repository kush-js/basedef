//! Shared TLS policy and ingress hostname validation.

use crate::secrets;
use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tls {
    pub email: Option<String>,
    pub staging: bool,
    pub cloudflare: Option<Cloudflare>,
    pub certificate_pem: Option<String>,
    pub private_key_pem: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cloudflare {
    pub zone_id: String,
    pub token: String,
    #[serde(default = "proxied_by_default")]
    pub proxied: bool,
    #[serde(default)]
    pub set_strict: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub manage_dns: bool,
}

fn proxied_by_default() -> bool {
    true
}

pub(crate) const TXT_PREFIX: &str = "_acme-challenge.";

pub fn validate_domain(domain: &str) -> Result<()> {
    ensure!(
        domain.len() <= 253
            && domain
                .rsplit_once('.')
                .is_some_and(|(_, tld)| tld.bytes().any(|b| b.is_ascii_lowercase()))
            && domain.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            }),
        "expected a lowercase DNS hostname, not an IP address, wildcard or URL: {domain:?}"
    );
    Ok(())
}

pub fn validate(tls: &Tls, domains: &[String]) -> Result<()> {
    ensure!(!domains.is_empty(), "TLS requires at least one hostname");
    match (&tls.certificate_pem, &tls.private_key_pem) {
        (Some(cert), Some(key)) => {
            ensure!(
                tls.email.is_none() && !tls.staging,
                "omit Let's Encrypt email and staging when supplying a certificate"
            );
            secrets::validate_ref(cert)
                .context("tls.certificate_pem must be a secret reference")?;
            secrets::validate_ref(key).context("tls.private_key_pem must be a secret reference")?;
        }
        (None, None) => ensure!(
            domains.len() <= 100,
            "Let's Encrypt allows at most 100 hostnames"
        ),
        _ => bail!("set both tls.certificate_pem and tls.private_key_pem"),
    }
    for (i, name) in domains.iter().enumerate() {
        validate_domain(name)?;
        ensure!(
            !domains[..i].contains(name),
            "duplicate TLS hostname: {name}"
        );
        ensure!(
            tls.certificate_pem.is_some()
                || tls.cloudflare.is_none()
                || TXT_PREFIX.len() + name.len() <= 253,
            "DNS-01 record name for {name} exceeds 253 bytes"
        );
    }
    if let Some(email) = &tls.email {
        ensure!(
            email.split_once('@').is_some_and(|(user, host)| {
                !user.is_empty() && !host.is_empty() && !host.contains('@')
            }) && email
                .bytes()
                .all(|b| b.is_ascii_graphic() && !b":?#,".contains(&b)),
            "tls.email must be a single email address, without mailto:"
        );
    }
    if let Some(cf) = &tls.cloudflare {
        ensure!(
            cf.zone_id.len() == 32 && cf.zone_id.bytes().all(|b| b.is_ascii_hexdigit()),
            "tls.cloudflare.zone_id must be a 32-digit hexadecimal Cloudflare zone ID"
        );
        secrets::validate_ref(&cf.token)
            .context("tls.cloudflare.token must be a secret reference")?;
        ensure!(
            cf.proxied || !cf.set_strict,
            "tls.cloudflare.set_strict requires proxied: true"
        );
        ensure!(
            !cf.proxied || !tls.staging,
            "Cloudflare Full (strict) rejects Let's Encrypt staging certificates; use production or a DNS-only test hostname with proxied: false"
        );
    }
    Ok(())
}
