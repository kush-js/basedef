use std::{
    env,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use iroh::{PublicKey, SecretKey, Signature};
use serde::{Deserialize, Serialize};

use super::github::{self, GitHub};
#[cfg(target_os = "linux")]
use crate::Context;
use crate::state::private_key;

const MAX_TTL: u64 = 3600;
const TOKEN_ENV: &str = "BASEDEF_DEPLOY_TOKEN";
const AUDIENCE_ENV: &str = "BASEDEF_GITHUB_AUDIENCE";

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    pub controllers: Vec<Grant>,
    pub github: Vec<GitHub>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub id: String,
    pub scopes: Vec<String>,
    pub service: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wire: Option<String>,
    pub expires: Option<u64>,
}

pub fn admin_policy(id: &str) -> Policy {
    Policy {
        controllers: vec![Grant {
            id: id.to_owned(),
            scopes: vec!["admin".into()],
            service: None,
            wire: None,
            expires: None,
        }],
        github: vec![],
    }
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn covers(grant: Option<&str>, requested: Option<&str>) -> bool {
    grant.is_none() || grant == requested
}

impl Policy {
    pub fn validate(&self) -> Result<()> {
        for grant in &self.controllers {
            let key = grant
                .id
                .parse::<PublicKey>()
                .context("invalid controller id")?;
            ensure!(
                key.to_string() == grant.id,
                "use a lowercase hex controller id"
            );
            ensure!(
                !grant.scopes.is_empty()
                    && grant.scopes.iter().all(|s| matches!(
                        s.as_str(),
                        "admin" | "deploy" | "read" | "exec" | "wire"
                    )),
                "controller scopes must be admin, deploy, read, exec or wire"
            );
            if let Some(wire) = &grant.wire {
                ensure!(
                    crate::manifest::label(wire) && grant.scopes.iter().all(|s| s == "wire"),
                    "controller wire must name a Wire on a wire-only grant"
                );
            }
            ensure!(
                grant.service.as_ref().is_none_or(|s| !s.is_empty()),
                "empty controller service"
            );
        }
        for provider in &self.github {
            provider.validate()?;
        }
        Ok(())
    }

    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn grant(
        &self,
        id: &str,
        action: &str,
        service: Option<&str>,
        wire: Option<&str>,
        now: u64,
    ) -> Option<&Grant> {
        self.controllers
            .iter()
            .filter(|grant| {
                grant.id == id
                    && grant.expires.is_none_or(|exp| now < exp)
                    && covers(grant.service.as_deref(), service)
                    && covers(grant.wire.as_deref(), wire)
                    && grant.scopes.iter().any(|s| s == "admin" || s == action)
            })
            .max_by_key(|grant| grant.expires.unwrap_or(u64::MAX))
    }
}

fn controller_key() -> Result<SecretKey> {
    let variable = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let home = env::var_os(variable)
        .filter(|s| !s.is_empty())
        .with_context(|| format!("{variable} is required for the controller key"))?;
    let home = Path::new(&home);
    ensure!(home.is_absolute(), "{variable} must be an absolute path");
    private_key(&home.join(".basedef"), "controller.key")
}

pub fn controller_id() -> Result<String> {
    Ok(controller_key()?.public().to_string())
}

pub(crate) fn wire_controller() -> Result<SecretKey> {
    ensure!(
        !crate::host::ci_auth() && env::var_os("GITHUB_ACTIONS").is_none_or(|v| v != "true"),
        "CI credentials cannot join a Wire"
    );
    controller_key()
}

#[cfg(target_os = "linux")]
pub(super) fn agent_key(ctx: &Context) -> Result<SecretKey> {
    private_key(&ctx.root, "control.key")
}

#[cfg(target_os = "linux")]
pub fn agent_id(ctx: &Context) -> Result<String> {
    Ok(agent_key(ctx)?.public().to_string())
}

pub(crate) fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

// A token conveys a disposable signing key and an admin-signed certificate.
// Only the certificate and a proof of possession are sent to a Host.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Claims {
    issuer: PublicKey,
    subject: PublicKey,
    base: String,
    service: Option<String>,
    issued: u64,
    expires: u64,
}

impl Claims {
    fn message(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&("basedef/deploy/v1", self))?)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Certificate {
    claims: Claims,
    signature: Signature,
}

#[derive(Serialize, Deserialize)]
struct Token {
    key: SecretKey,
    certificate: Certificate,
}

impl Token {
    fn issue(
        issuer: &SecretKey,
        base: &str,
        service: Option<&str>,
        ttl: u64,
        issued: u64,
    ) -> Result<Self> {
        ensure!(
            (1..=MAX_TTL).contains(&ttl),
            "Deploy token TTL must be 1–{MAX_TTL} seconds"
        );
        ensure!(
            !base.is_empty() && service != Some(""),
            "empty Base or Service"
        );
        let key = SecretKey::generate();
        let claims = Claims {
            issuer: issuer.public(),
            subject: key.public(),
            base: base.into(),
            service: service.map(str::to_owned),
            issued,
            expires: issued.checked_add(ttl).context("invalid expiry")?,
        };
        let signature = issuer.sign(&claims.message()?);
        Ok(Self {
            key,
            certificate: Certificate { claims, signature },
        })
    }

    fn encode(&self) -> Result<String> {
        Ok(format!(
            "bd1.{}",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(self)?)
        ))
    }

    fn decode(s: &str) -> Result<Self> {
        // Never include an environment value, even a malformed one, in errors.
        s.strip_prefix("bd1.")
            .and_then(|data| URL_SAFE_NO_PAD.decode(data).ok())
            .and_then(|json| serde_json::from_slice(&json).ok())
            .context("invalid BASEDEF_DEPLOY_TOKEN")
    }
}

pub fn token(base: &str, service: Option<&str>, ttl: u64) -> Result<String> {
    Token::issue(&controller_key()?, base, service, ttl, now()?)?.encode()
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) enum Proof {
    Controller(PublicKey, Signature),
    Deploy(Certificate, Signature),
    GitHub(String),
}

impl Proof {
    pub(super) async fn create(channel: &[u8; 32], action: &str) -> Result<Self> {
        match (env::var_os(TOKEN_ENV), env::var_os(AUDIENCE_ENV)) {
            (Some(_), Some(_)) => bail!("choose either {TOKEN_ENV} or {AUDIENCE_ENV}"),
            (None, None) if env::var_os("GITHUB_ACTIONS").is_some_and(|v| v == "true") => {
                bail!("set {TOKEN_ENV} or {AUDIENCE_ENV} for GitHub Actions")
            }
            (None, None) => {
                let key = controller_key()?;
                Ok(Self::Controller(key.public(), key.sign(channel)))
            }
            _ if action != "deploy" => bail!("CI credentials allow only Deploy operations"),
            (Some(token), None) => {
                let token = Token::decode(token.to_str().context("invalid BASEDEF_DEPLOY_TOKEN")?)?;
                Ok(Self::Deploy(token.certificate, token.key.sign(channel)))
            }
            (None, Some(audience)) => {
                let audience = audience
                    .to_str()
                    .filter(|s| !s.is_empty())
                    .context("invalid BASEDEF_GITHUB_AUDIENCE")?;
                Ok(Self::GitHub(github::request(audience, channel).await?))
            }
        }
    }

    #[cfg(any(target_os = "linux", test))]
    pub(super) async fn authorize(
        self,
        policy: &Policy,
        base: &str,
        (action, service): (&str, Option<&str>),
        channel: &[u8; 32],
        verifier: &github::Verifier,
    ) -> Result<(String, Option<u64>)> {
        let actor = match self {
            Self::Controller(key, signature) => {
                let id = key.to_string();
                let grant = policy
                    .grant(&id, action, service, None, now()?)
                    .context("controller not allowed")?;
                key.verify(channel, &signature)?;
                return Ok((id, grant.expires));
            }
            Self::Deploy(cert, signature) if action == "deploy" => {
                cert.verify(policy, base, service, now()?, channel, &signature)?
            }
            Self::GitHub(jwt) if action == "deploy" && !policy.github.is_empty() => {
                verifier
                    .authorize(&jwt, &policy.github, service, channel)
                    .await?
            }
            _ => bail!("credential does not allow this action"),
        };
        Ok((actor, None))
    }
}

#[cfg(any(target_os = "linux", test))]
impl Certificate {
    fn verify(
        &self,
        policy: &Policy,
        base: &str,
        service: Option<&str>,
        now: u64,
        channel: &[u8; 32],
        proof: &Signature,
    ) -> Result<String> {
        let c = &self.claims;
        let issuer = c.issuer.to_string();
        ensure!(
            c.base == base
                && covers(c.service.as_deref(), service)
                && c.issued <= now
                && now < c.expires
                && c.expires - c.issued <= MAX_TTL
                && policy
                    .grant(&issuer, "admin", c.service.as_deref(), None, now)
                    .is_some(),
            "Deploy certificate not allowed"
        );
        c.issuer.verify(&c.message()?, &self.signature)?;
        c.subject.verify(channel, proof)?;
        Ok(format!("deploy:{} via {issuer}", c.subject))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_identity_is_private_and_never_silently_rotated() -> Result<()> {
        let dir = env::temp_dir().join(format!("basedef-key-{}", SecretKey::generate().public()));
        let first = private_key(&dir, "key")?.public();
        assert_eq!(private_key(&dir, "key")?.public(), first);
        let path = dir.join("key");
        std::fs::write(&path, b"truncated")?;
        assert!(private_key(&dir, "key").is_err());
        assert_eq!(std::fs::read(path)?, b"truncated");
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn service_grants_cannot_be_combined_or_applied_globally() {
        let policy = Policy {
            controllers: vec![
                Grant {
                    id: "dev".into(),
                    scopes: vec!["read".into()],
                    service: Some("api".into()),
                    wire: None,
                    expires: Some(105),
                },
                Grant {
                    id: "dev".into(),
                    scopes: vec!["exec".into()],
                    service: Some("db".into()),
                    wire: None,
                    expires: None,
                },
            ],
            ..Default::default()
        };
        assert!(
            policy
                .grant("dev", "read", Some("api"), None, 104)
                .is_some()
        );
        assert!(
            policy
                .grant("dev", "read", Some("api"), None, 105)
                .is_none()
        );
        assert!(policy.grant("dev", "read", None, None, 104).is_none());
        assert!(
            policy
                .grant("dev", "exec", Some("api"), None, 104)
                .is_none()
        );
        assert!(
            policy
                .grant("other", "exec", Some("db"), None, 104)
                .is_none()
        );
    }

    #[test]
    fn wire_authority_never_combines_roles_services_or_networks() -> Result<()> {
        let id = SecretKey::generate().public().to_string();
        let mut policy = admin_policy(&id);
        let allowed = |policy: &Policy, service, wire, now| {
            policy
                .grant(&id, "wire", service, Some(wire), now)
                .is_some()
        };
        assert!(allowed(&policy, None, "billing", 100));
        policy.controllers[0].scopes = vec!["read".into(), "deploy".into(), "exec".into()];
        assert!(!allowed(&policy, Some("db"), "billing", 100));
        policy.controllers[0].wire = Some("billing".into());
        assert!(policy.validate().is_err());
        policy.controllers[0].scopes = vec!["wire".into()];
        policy.controllers[0].service = Some("db".into());
        policy.controllers[0].expires = Some(101);
        policy.validate()?;
        assert!(allowed(&policy, Some("db"), "billing", 100));
        assert!(!allowed(&policy, Some("db"), "default", 100));
        assert!(!allowed(&policy, Some("api"), "billing", 100));
        assert!(!allowed(&policy, None, "billing", 100));
        assert!(!allowed(&policy, Some("db"), "billing", 101));
        assert!(policy.grant(&id, "read", Some("db"), None, 100).is_none());
        policy.controllers[0].wire = Some("billing.wire".into());
        assert!(policy.validate().is_err());
        policy.controllers[0].wire = Some("default".into());
        policy.controllers[0].scopes.push("admin".into());
        assert!(policy.validate().is_err());
        Ok(())
    }

    #[test]
    fn deploy_proofs_require_both_signatures_and_live_authority() -> Result<()> {
        let issuer = SecretKey::generate();
        let mut policy = admin_policy(&issuer.public().to_string());
        let encoded = Token::issue(&issuer, "prod", Some("web"), 60, 100)?.encode()?;
        let Token {
            key,
            mut certificate,
        } = Token::decode(&encoded)?;
        let channel = [1; 32];
        let proof = key.sign(&channel);
        let web = Some("web");
        certificate.verify(&policy, "prod", web, 100, &channel, &proof)?;
        for (base, service, at) in [
            ("stage", web, 100),
            ("prod", None, 100),
            ("prod", Some("api"), 100),
            ("prod", web, 99),
            ("prod", web, 160),
        ] {
            assert!(
                certificate
                    .verify(&policy, base, service, at, &channel, &proof)
                    .is_err()
            );
        }
        assert!(
            certificate
                .verify(&policy, "prod", web, 100, &[2; 32], &proof)
                .is_err()
        );
        policy.controllers[0].expires = Some(120);
        assert!(
            certificate
                .verify(&policy, "prod", web, 120, &channel, &proof)
                .is_err()
        );
        certificate.claims.service = None;
        assert!(
            certificate
                .verify(&policy, "prod", Some("api"), 100, &channel, &proof)
                .is_err()
        );
        assert!(Token::issue(&issuer, "prod", None, MAX_TTL + 1, 100).is_err());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn deploy_token_only_reaches_remote_releases_for_its_service() -> Result<()> {
        use crate::{
            control::tests::{Loopback, assert_denied},
            rpc::{LeaseAction, Request},
        };

        let tmp = tempfile::tempdir()?;
        let mut ctx = crate::agent::test_context(tmp.path())?;
        let issuer = SecretKey::generate();
        ctx.policy = admin_policy(&issuer.public().to_string());
        let encoded = Token::issue(&issuer, &ctx.base, Some("api"), MAX_TTL, now()?)?.encode()?;
        let net = Loopback::bind().await?;
        let sign = |binding: &[u8; 32]| {
            let token = Token::decode(&encoded).unwrap();
            Proof::Deploy(token.certificate, token.key.sign(binding))
        };
        let deploy = |service: &str, local| Request::Deploy {
            service: service.into(),
            version: "v1".into(),
            local,
        };

        // The lock gives authorized requests a real command error before any Docker work.
        std::fs::write(ctx.root.join("deploy.lock"), b"locked\n")?;
        let error = net
            .request(&ctx, deploy("api", false), sign)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "Deploy lock is held");
        assert_denied(net.request(&ctx, deploy("db", false), sign).await);
        assert_denied(net.request(&ctx, deploy("api", true), sign).await);
        assert_denied(net.request(&ctx, Request::Lock(Some(false)), sign).await);
        let manifest = serde_json::from_value(serde_json::json!({
            "base":ctx.base, "hosts":{"edge":{}},
            "services":{"api":{"hosts":["edge"],"artifact":"api","env":{"secret":["TOKEN"]}}}
        }))?;
        std::fs::write(
            ctx.root.join("manifest.json"),
            serde_json::to_vec(&manifest)?,
        )?;
        let apply = Request::Apply {
            manifest: std::sync::Arc::new(manifest),
            dotenv: std::collections::BTreeMap::from([("TOKEN".into(), "unauthorized".into())]),
        };
        assert_denied(net.request(&ctx, apply.clone(), sign).await);
        let pull = Request::Pull {
            service: "api".into(),
            version: "v1".into(),
        };
        let error = net.request(&ctx, pull, sign).await.unwrap_err();
        assert_eq!(error.to_string(), "Deploy lock is held");

        std::fs::remove_file(ctx.root.join("deploy.lock"))?;
        let owner = [1; 16];
        let lease = |action, service: Option<&str>| Request::DeployLock {
            action,
            owner,
            service: service.map(str::to_owned),
        };
        let locked = |request| Request::Locked {
            owner,
            request: Box::new(request),
        };
        let api = Some("api");
        for service in [None, Some("db")] {
            let acquire = lease(LeaseAction::Acquire, service);
            assert_denied(net.request(&ctx, acquire, sign).await);
        }
        for action in [LeaseAction::Acquire, LeaseAction::Renew] {
            assert!(
                net.request(&ctx, lease(action, api), sign)
                    .await?
                    .is_empty()
            );
        }
        // Knowing the owner does not confer authority for another operation.
        for req in [
            apply,
            deploy("db", false),
            deploy("api", true),
            Request::Rollback {
                service: "api".into(),
                version: None,
            },
            Request::Accessory {
                service: "api".into(),
                version: "v1".into(),
                local: true,
                replace: true,
            },
        ] {
            assert_denied(net.request(&ctx, locked(req), sign).await);
        }
        // A bad tag reaches the real rollout validation, without pulling an image.
        let invalid = Request::Deploy {
            service: "api".into(),
            version: "invalid tag".into(),
            local: false,
        };
        let error = net.request(&ctx, locked(invalid), sign).await.unwrap_err();
        assert!(error.to_string().contains("valid Release tag"));
        net.request(&ctx, lease(LeaseAction::Release, api), sign)
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn deploy_token_cannot_authorize_exec_or_read() -> Result<()> {
        let issuer = SecretKey::generate();
        let policy = admin_policy(&issuer.public().to_string());
        for action in ["read", "exec", "admin", "wire"] {
            let token = Token::issue(&issuer, "prod", None, 60, now()?)?;
            let proof = Proof::Deploy(token.certificate, token.key.sign(&[0; 32]));
            assert!(
                proof
                    .authorize(
                        &policy,
                        "prod",
                        (action, Some("web")),
                        &[0; 32],
                        &github::Verifier::default()
                    )
                    .await
                    .is_err()
            );
        }
        Ok(())
    }
}
