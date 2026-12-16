#[cfg(any(target_os = "linux", test))]
use std::time::Instant;
use std::{env, time::Duration};

use anyhow::{Context as _, Result, anyhow, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{Client, RequestBuilder, Url, redirect};
#[cfg(any(target_os = "linux", test))]
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
#[cfg(any(target_os = "linux", test))]
use tokio::sync::Mutex;

#[cfg(any(target_os = "linux", test))]
use super::auth::{covers, now};

#[cfg(any(target_os = "linux", test))]
const ISSUER: &str = "https://token.actions.githubusercontent.com";
#[cfg(any(target_os = "linux", test))]
const JWKS: &str = "https://token.actions.githubusercontent.com/.well-known/jwks";

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitHub {
    pub repository: String,
    pub repository_id: Option<String>,
    pub workflow_ref: String,
    pub environment: String,
    pub audience: String,
    pub service: Option<String>,
}

impl GitHub {
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            self.repository
                .split_once('/')
                .is_some_and(|(owner, repo)| !owner.is_empty()
                    && !repo.is_empty()
                    && !repo.contains('/'))
                && self
                    .repository_id
                    .as_ref()
                    .is_none_or(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())),
            "GitHub trust requires owner/repository and, if set, a numeric repository_id"
        );
        ensure!(
            self.workflow_ref
                .strip_prefix(&self.repository)
                .and_then(|s| s.strip_prefix("/.github/workflows/"))
                .and_then(|s| s.split_once('@'))
                .is_some_and(|(file, git_ref)| !file.is_empty() && !git_ref.is_empty()),
            "pin workflow_ref to owner/repository/.github/workflows/file.yml@ref"
        );
        ensure!(
            !self.environment.is_empty()
                && !self.audience.is_empty()
                && self.service.as_ref().is_none_or(|s| !s.is_empty()),
            "GitHub trust requires a nonempty environment, audience and optional service"
        );
        Ok(())
    }
}

// Include the TLS exporter in the actual audience. A JWT seen by one Host is
// useless on a different connection, even to a Host with identical trust.
fn audience(name: &str, channel: &[u8; 32]) -> String {
    format!("{name}:{}", URL_SAFE_NO_PAD.encode(channel))
}

fn http() -> Result<Client> {
    Ok(Client::builder()
        .https_only(true)
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()?)
}

async fn fetch<T: DeserializeOwned>(request: RequestBuilder) -> Result<T> {
    let mut response = request.send().await?;
    ensure!(response.status().is_success(), "GitHub OIDC request failed");
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            body.len() + chunk.len() <= 256 * 1024,
            "GitHub OIDC response too large"
        );
        body.extend_from_slice(&chunk);
    }
    Ok(serde_json::from_slice(&body)?)
}

pub(super) async fn request(name: &str, channel: &[u8; 32]) -> Result<String> {
    #[derive(Deserialize)]
    struct Response {
        value: String,
    }

    let missing = "GitHub Actions requires permissions: id-token: write";
    let source = env::var("ACTIONS_ID_TOKEN_REQUEST_URL")
        .ok()
        .context(missing)?;
    let token = env::var("ACTIONS_ID_TOKEN_REQUEST_TOKEN")
        .ok()
        .context(missing)?;
    let mut url = Url::parse(&source)?;
    ensure!(
        url.scheme() == "https"
            && url
                .host_str()
                .is_some_and(|s| s.ends_with(".actions.githubusercontent.com")),
        "untrusted GitHub Actions token origin"
    );
    url.query_pairs_mut()
        .append_pair("audience", &audience(name, channel));
    let response: Response = fetch(http()?.get(url).bearer_auth(token))
        .await
        .map_err(|_| anyhow!("could not obtain GitHub Actions identity token"))?;
    Ok(response.value)
}

#[cfg(any(target_os = "linux", test))]
#[derive(Deserialize)]
struct Header {
    alg: String,
    typ: String,
    kid: String,
    #[serde(default)]
    crit: Vec<String>,
    b64: Option<bool>,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Deserialize)]
struct Keys {
    keys: Vec<Key>,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Deserialize)]
struct Key {
    kid: String,
    kty: String,
    alg: String,
    #[serde(rename = "use")]
    usage: String,
    n: String,
    e: String,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Deserialize)]
struct Claims {
    iss: String,
    aud: String,
    exp: u64,
    iat: u64,
    nbf: u64,
    repository: String,
    repository_id: String,
    workflow_ref: String,
    environment: String,
    run_id: String,
}

#[cfg(any(target_os = "linux", test))]
impl Claims {
    fn allows(
        &self,
        trust: &[GitHub],
        service: Option<&str>,
        channel: &[u8; 32],
        now: u64,
    ) -> bool {
        self.iss == ISSUER
            && self.nbf <= now
            && self.iat <= now
            && now < self.exp
            && self.exp - self.iat <= 900
            && trust.iter().any(|g| {
                g.repository == self.repository
                    && g.repository_id
                        .as_ref()
                        .is_none_or(|id| id == &self.repository_id)
                    && g.workflow_ref == self.workflow_ref
                    && g.environment == self.environment
                    && covers(g.service.as_deref(), service)
                    && self.aud == audience(&g.audience, channel)
            })
    }
}

// Single-flight, short cache including misses: untrusted kids cannot force
// unbounded requests to GitHub. Signing keys are never taken from the JWT.
#[cfg(any(target_os = "linux", test))]
#[derive(Default)]
pub(super) struct Verifier(Mutex<Option<(Instant, Vec<Key>)>>);

#[cfg(any(target_os = "linux", test))]
impl Verifier {
    async fn verify(&self, kid: &str, message: &[u8], signature: &[u8]) -> Result<()> {
        let mut cache = self.0.lock().await;
        if cache
            .as_ref()
            .is_none_or(|(stamp, _)| stamp.elapsed() >= Duration::from_secs(60))
        {
            let (_, keys) = cache.insert((Instant::now(), Vec::new()));
            *keys = fetch::<Keys>(http()?.get(JWKS)).await?.keys;
        }
        let (_, keys) = cache.as_ref().context("no GitHub keys")?;
        let key = keys
            .iter()
            .find(|k| k.kid == kid && k.kty == "RSA" && k.alg == "RS256" && k.usage == "sig")
            .context("unrecognized GitHub signing key")?;
        RsaPublicKeyComponents {
            n: URL_SAFE_NO_PAD.decode(&key.n)?,
            e: URL_SAFE_NO_PAD.decode(&key.e)?,
        }
        .verify(&RSA_PKCS1_2048_8192_SHA256, message, signature)
        .map_err(|_| anyhow!("invalid GitHub signature"))
    }

    async fn signed_claims(&self, jwt: &str) -> Result<Claims> {
        ensure!(jwt.len() <= 32 * 1024, "GitHub token too large");
        let (signed, signature) = jwt.rsplit_once('.').context("invalid JWT")?;
        let (header, payload) = signed.split_once('.').context("invalid JWT")?;
        let header: Header = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(header)?)?;
        ensure!(
            header.alg == "RS256"
                && header.typ == "JWT"
                && header.crit.is_empty()
                && header.b64 != Some(false),
            "unsupported JWT header"
        );
        self.verify(
            &header.kid,
            signed.as_bytes(),
            &URL_SAFE_NO_PAD.decode(signature)?,
        )
        .await?;
        Ok(serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload)?)?)
    }

    pub(super) async fn authorize(
        &self,
        jwt: &str,
        trust: &[GitHub],
        service: Option<&str>,
        channel: &[u8; 32],
    ) -> Result<String> {
        let claims = self.signed_claims(jwt).await?;
        ensure!(
            claims.allows(trust, service, channel, now()?),
            "GitHub claims do not match trust policy"
        );
        Ok(format!(
            "github:{} run {}",
            claims.workflow_ref, claims.run_id
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Synthetic RS256 token from a disposable key, valid at t=1000..1299.
    const N: &str = "8CrYdjVFYEHl7mrbdewCVipxWz-C3oM5qTioYIABgJ57IlB-5K5Bi8JqjpoUy-zLrb-UOseb-zWLIsbRajS1ypT1SCr2RamQjBZxSvZbH91_I__A5Xbf5xrQFODwMQPzDmyJEFyHi8tL4-LsayLumuwpzgKM9KPdIDfKbOY-rteeXX4X05obxCc_s6D-hn9KwxUzk9Oy4-kDeyIY_ez56_AMRkexTo6C-RrboSOhxB4dfO8Oyi8f3r8O59mo-13QRiOp1jXXtzhHY3_zxHtFkuzv5J19aifrK3uliVUYuYTCEkJH0e02_opxp2cAkLTvqrjWfNZSUFgd4Y2mLYn54Q";
    const JWT: &str = concat!(
        "eyJhbGciOiJSUzI1NiIsInR5cCI6IkpXVCIsImtpZCI6InRlc3QifQ.",
        "eyJpc3MiOiJodHRwczovL3Rva2VuLmFjdGlvbnMuZ2l0aHVidXNlcmNvbnRlbnQuY29tIiwiYXVkIjoiYmFzZWRlZjpwcm9kOkF3TURBd01EQXdNREF3TURBd01EQXdNREF3TURBd01EQXdNREF3TURBd00iLCJpYXQiOjEwMDAsIm5iZiI6OTAwLCJleHAiOjEzMDAsInJlcG9zaXRvcnkiOiJvcmcvc2hvcCIsInJlcG9zaXRvcnlfaWQiOiI0MiIsIndvcmtmbG93X3JlZiI6Im9yZy9zaG9wLy5naXRodWIvd29ya2Zsb3dzL3NoaXAueW1sQHJlZnMvaGVhZHMvbWFpbiIsImVudmlyb25tZW50IjoicHJvZCIsInJ1bl9pZCI6IjQifQ.",
        "Qw353iuzQzQ0GfqUv-vrXW9N7qN6laPP_eFbd_vEk34097s1k_EbhDFxjRLsbhzhKLOjE1xiv-FhWRz1rkNfoQ8HVqizbpKo6jUB0Et5-PdptEVOwLX2Fwjd3Tj6nIt-bdmTU5hQBKWI109G1Twec88eXkJzCQidY2PbnZZqiOiIV7klAwhVcQt-VywkRgX5yxDeNnG-kA5FVyWvNexVRegxwLPNh3hXGiL7cfOiVRzGd6AcqstByQ7wBXk8pmYmZEUe1dJ7eaoab115cmjpgnPGchMdVM4GVLIZD9CNEvNvga7wsr-AJlU2NdXjiAOrbHB_tfUBKM4qAvt70fQeBA"
    );

    #[tokio::test]
    async fn github_requires_a_valid_signature_and_all_pins_in_one_grant() -> Result<()> {
        let key = Key {
            kid: "test".into(),
            kty: "RSA".into(),
            alg: "RS256".into(),
            usage: "sig".into(),
            n: N.into(),
            e: "AQAB".into(),
        };
        let verifier = Verifier(Mutex::new(Some((Instant::now(), vec![key]))));
        let claims = verifier.signed_claims(JWT).await?;
        assert!(
            verifier
                .signed_claims(&JWT.replace(".Qw35", ".Aw35"))
                .await
                .is_err()
        );
        let mut grant = GitHub {
            repository: "org/shop".into(),
            repository_id: Some("42".into()),
            workflow_ref: "org/shop/.github/workflows/ship.yml@refs/heads/main".into(),
            environment: "prod".into(),
            audience: "basedef:prod".into(),
            service: Some("api".into()),
        };
        grant.validate()?;
        let api = Some("api");
        let channel = &[3; 32];
        let trust = std::slice::from_ref(&grant);
        assert!(claims.allows(trust, api, channel, 1000));
        assert!(!claims.allows(trust, api, channel, 999));
        assert!(!claims.allows(trust, api, channel, 1300));
        assert!(!claims.allows(trust, api, &[4; 32], 1000));
        assert!(!claims.allows(trust, None, channel, 1000));
        let mut other = grant.clone();
        other.workflow_ref.push_str("-untrusted");
        grant.environment = "test".into();
        assert!(!claims.allows(&[grant, other], api, channel, 1000));
        Ok(())
    }
}
