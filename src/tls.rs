pub(crate) mod dns;

use std::{
    collections::BTreeMap, fs, future::Future, io::ErrorKind, path::Path, pin::Pin, sync::Arc,
    time::Duration,
};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use bytes::Bytes;
use futures_util::{StreamExt, stream::FuturesUnordered};
use instant_acme::{
    Account, AuthorizationStatus, BodyWrapper, BytesResponse, ChallengeType, HttpClient,
    Identifier, KeyAuthorization, LetsEncrypt, NewAccount, NewOrder, Order, OrderStatus,
    RetryPolicy,
};
use rcgen::{CertificateParams, CustomExtension, DistinguishedName, KeyPair};
use reqwest::{Client, Method};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    io::AsyncWriteExt,
    net::TcpListener,
    sync::Mutex,
    time::{sleep, timeout},
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        RootCertStore, ServerConfig,
        client::{WebPkiServerVerifier, danger::ServerCertVerifier, verify_server_name},
        crypto::CryptoProvider,
        pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime, pem::PemObject},
        server::{ClientHello, ParsedCertificate, ResolvesServerCert},
        sign::CertifiedKey,
    },
};
use x509_parser::{extensions::GeneralName, parse_x509_certificate};

use crate::{Context, manifest::Manifest, save, secrets};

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

const TXT_PREFIX: &str = "_acme-challenge.";
const ALPN: &[u8] = b"acme-tls/1";
const POLL: RetryPolicy = RetryPolicy::new().timeout(Duration::from_secs(120));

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

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(data) => Ok(Some(data)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
    }
}

// The operator chooses the issuer (including private CAs and Cloudflare Origin CA).
// Check identity and lifetime, not public trust or ACME's exact SAN set.
fn custom_pem(mut certificate: String, key: &str, domains: &[String]) -> Result<Vec<u8>> {
    let chain = CertificateDer::pem_slice_iter(certificate.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| anyhow!("invalid certificate PEM"))?;
    ensure!(
        !chain.is_empty() && certificate.matches("-----BEGIN ").count() == chain.len(),
        "certificate_pem must contain only a PEM certificate chain, leaf first"
    );
    ensure!(
        key.matches("-----BEGIN ").count() == 1,
        "expected a single PEM private key"
    );
    let private_key = PrivateKeyDer::from_pem_slice(key.as_bytes())
        .map_err(|_| anyhow!("expected an unencrypted PEM private key"))?;
    let pair = CertifiedKey::from_der(chain, private_key, &iroh_relay::tls::default_provider())
        .context("invalid TLS key or key does not match the leaf certificate")?;
    for der in &pair.cert {
        let (_, cert) =
            parse_x509_certificate(der).map_err(|_| anyhow!("invalid TLS certificate"))?;
        ensure!(
            cert.validity().is_valid(),
            "TLS certificate chain is expired or not yet valid"
        );
    }
    let leaf = ParsedCertificate::try_from(pair.end_entity_cert()?)?;
    for domain in domains {
        verify_server_name(&leaf, &ServerName::try_from(domain.as_str())?)
            .with_context(|| format!("supplied certificate does not cover {domain}"))?;
    }
    if !certificate.ends_with('\n') {
        certificate.push('\n');
    }
    certificate.push_str(key.trim());
    certificate.push('\n');
    Ok(certificate.into_bytes())
}

// The agent has a single ingress. A deploy can coincide with the renewal timer.
static ISSUANCE: Mutex<()> = Mutex::const_new(());

pub async fn certificate(
    ctx: &Context,
    m: &Manifest,
    tls: &Tls,
    domains: &[String],
) -> Result<Vec<u8>> {
    validate(tls, domains)?;
    if let (Some(cert), Some(key)) = (&tls.certificate_pem, &tls.private_key_pem) {
        let certificate = secrets::resolve(ctx, m, cert)
            .await
            .context("resolve tls.certificate_pem")?;
        let key = secrets::resolve(ctx, m, key)
            .await
            .context("resolve tls.private_key_pem")?;
        return custom_pem(certificate, &key, domains);
    }
    let _lock = ISSUANCE.lock().await;
    let root = ctx.root.join("acme");
    let dir = root.join(if tls.staging { "staging" } else { "production" });
    let path = dir.join("haproxy.pem");
    let cached = read_optional(&path)?;
    let journal = tls
        .cloudflare
        .as_ref()
        .map(|cf| root.join(format!("dns-{}", cf.zone_id)));
    let cached_state = cached
        .as_deref()
        .map(|pem| fresh(pem, domains, tls.staging, UnixTime::now()));
    if matches!(cached_state, Some(Ok(true))) && !journal.as_ref().is_some_and(|j| j.exists()) {
        return Ok(cached.unwrap());
    }
    let renewal = async {
        let http = https()?;
        let mut zone = None;
        if let (Some(cf), Some(journal)) = (&tls.cloudflare, journal.as_deref()) {
            let api = Zone::connect(ctx, m, cf, http.clone()).await?;
            if let Some(tag) = read_optional(journal)? {
                api.recover(journal, std::str::from_utf8(&tag)?).await?;
            }
            zone = Some((api, journal));
        }
        if matches!(cached_state, Some(Ok(true))) {
            return Ok(None);
        }
        let account = account(&dir.join("account.json"), tls, http).await?;
        let pem = issue(account, domains, zone).await?;
        ensure!(
            fresh(&pem, domains, tls.staging, UnixTime::now())?,
            "new ACME certificate is already due for renewal"
        );
        save(&path, &pem)?;
        Ok(Some(pem))
    }
    .await;
    match renewal {
        Ok(Some(pem)) => Ok(pem),
        Ok(None) => Ok(cached.unwrap()),
        Err(error) => {
            // Validation may have taken several minutes. Never fall back to an expired
            // certificate, a broken keypair, or the wrong hostnames.
            if let Some(pem) = cached
                && matches!(cached_state, Some(Ok(_)))
                && fresh(&pem, domains, tls.staging, UnixTime::now()).is_ok()
            {
                eprintln!(
                    "Let's Encrypt maintenance failed; keeping the existing valid certificate: {error:#}"
                );
                return Ok(pem);
            }
            Err(error)
        }
    }
}

async fn issue(
    account: Account,
    domains: &[String],
    zone: Option<(Zone, &Path)>,
) -> Result<Vec<u8>> {
    let ids: Vec<_> = domains.iter().cloned().map(Identifier::Dns).collect();
    let mut order = account.new_order(&NewOrder::new(&ids)).await?;
    if order.state().status != OrderStatus::Ready {
        let kind = if zone.is_some() {
            ChallengeType::Dns01
        } else {
            ChallengeType::TlsAlpn01
        };
        let proofs = pending(&mut order, domains, &kind).await?;
        if proofs.is_empty() {
            confirm(&mut order, kind).await?;
        } else if let Some((zone, journal)) = zone {
            zone.authorize(&mut order, proofs, journal)
                .await
                .context("Let's Encrypt DNS-01 validation")?;
        } else {
            authorize_alpn(&mut order, proofs).await.context(
                "Let's Encrypt TLS-ALPN-01 validation: all public A and AAAA records must reach this HAProxy on TCP 443 without a TLS-terminating proxy")?;
        }
    }
    let mut pem = order.finalize().await?.into_bytes();
    let chain = order.poll_certificate(&POLL).await?;
    pem.extend_from_slice(chain.as_bytes());
    Ok(pem)
}

// Ok(false) is still usable during renewal. Err means this keypair must not be served.
fn fresh(pem: &[u8], domains: &[String], staging: bool, now: UnixTime) -> Result<bool> {
    let chain = CertificateDer::pem_slice_iter(pem).collect::<Result<Vec<_>, _>>()?;
    let provider = iroh_relay::tls::default_provider();
    let pair = CertifiedKey::from_der(chain, PrivateKeyDer::from_pem_slice(pem)?, &provider)?;
    let (leaf, intermediates) = pair.cert.split_first().context("empty certificate chain")?;
    let (_, cert) =
        parse_x509_certificate(leaf).map_err(|_| anyhow!("invalid leaf certificate"))?;
    let names = &cert
        .subject_alternative_name()?
        .context("missing certificate SANs")?
        .value
        .general_names;
    ensure!(
        names.len() == domains.len()
            && domains
                .iter()
                .all(|d| names.contains(&GeneralName::DNSName(d))),
        "ACME certificate SANs do not match ingress hostnames"
    );
    if !staging {
        let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let verifier =
            WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider).build()?;
        verifier.verify_server_cert(
            leaf,
            intermediates,
            &ServerName::try_from(domains[0].as_str())?,
            &[],
            now,
        )?;
    }
    let start = cert.validity().not_before.timestamp();
    let end = cert.validity().not_after.timestamp();
    let now = now.as_secs() as i64;
    ensure!(
        (start..end).contains(&now),
        "certificate is not currently valid"
    );
    let lifetime = end - start;
    // Follow the issuing profile even as Let's Encrypt shortens its certificate lifetimes.
    let renew_before = lifetime / if lifetime < 10 * 86400 { 2 } else { 3 };
    Ok(end - now > renew_before)
}

fn https() -> Result<Client> {
    Ok(Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()?)
}

// instant-acme's default HTTP transport relies on system roots, absent in our scratch agent.
struct AcmeHttp(Client);

impl HttpClient for AcmeHttp {
    fn request(
        &self,
        req: http::Request<BodyWrapper<Bytes>>,
    ) -> Pin<Box<dyn Future<Output = Result<BytesResponse, instant_acme::Error>> + Send>> {
        let client = self.0.clone();
        Box::pin(async move {
            let error = |e: reqwest::Error| instant_acme::Error::Other(Box::new(e));
            let req = reqwest::Request::try_from(req.map(reqwest::Body::wrap)).map_err(error)?;
            let response: http::Response<reqwest::Body> =
                client.execute(req).await.map_err(error)?.into();
            Ok(response.into())
        })
    }
}

async fn account(path: &Path, tls: &Tls, http: Client) -> Result<Account> {
    let builder = Account::builder_with_http(Box::new(AcmeHttp(http)));
    if let Some(data) = read_optional(path)? {
        let credentials = serde_json::from_slice(&data)
            .map_err(|_| anyhow!("invalid stored ACME credentials"))?;
        return Ok(builder.from_credentials(credentials).await?);
    }
    let issuer = if tls.staging {
        LetsEncrypt::Staging
    } else {
        LetsEncrypt::Production
    };
    let mailto = tls.email.as_ref().map(|email| format!("mailto:{email}"));
    let (account, credentials) = builder
        .create(
            &NewAccount {
                contact: mailto.as_deref().as_slice(),
                terms_of_service_agreed: true,
                only_return_existing: false,
            },
            issuer.url().to_owned(),
            None,
        )
        .await?;
    save(path, &serde_json::to_vec(&credentials)?)?;
    Ok(account)
}

type Proofs = Vec<(String, KeyAuthorization)>;

async fn pending(order: &mut Order, domains: &[String], kind: &ChallengeType) -> Result<Proofs> {
    let mut auths = order.authorizations();
    let mut proofs = Vec::new();
    while let Some(auth) = auths.next().await {
        let mut auth = auth?;
        match auth.status {
            AuthorizationStatus::Valid => continue,
            AuthorizationStatus::Pending => {}
            other => bail!("unexpected ACME authorization status: {other:?}"),
        }
        let challenge = auth
            .challenge(kind.clone())
            .context("ACME challenge unavailable")?;
        let name = challenge.identifier().to_string();
        ensure!(
            domains.contains(&name),
            "ACME returned an unrequested identifier"
        );
        proofs.push((name, challenge.key_authorization()));
    }
    Ok(proofs)
}

// instant-acme caches the authorizations fetched above. Don't notify the CA until all
// proofs are simultaneously available, and keep them available until the order is ready.
async fn confirm(order: &mut Order, kind: ChallengeType) -> Result<()> {
    let mut auths = order.authorizations();
    while let Some(auth) = auths.next().await {
        let mut auth = auth?;
        if auth.status == AuthorizationStatus::Pending {
            auth.challenge(kind.clone())
                .context("ACME challenge unavailable")?
                .set_ready()
                .await?;
        }
    }
    let status = order.poll_ready(&POLL).await?;
    ensure!(
        status == OrderStatus::Ready,
        "ACME order status: {status:?}"
    );
    Ok(())
}

#[derive(Debug)]
struct ChallengeKeys(BTreeMap<String, Arc<CertifiedKey>>);

impl ResolvesServerCert for ChallengeKeys {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        if !hello.alpn()?.eq([ALPN]) {
            return None;
        }
        self.0.get(hello.server_name()?).cloned()
    }
}

fn challenge_key(name: &str, digest: &[u8], provider: &CryptoProvider) -> Result<CertifiedKey> {
    let mut params = CertificateParams::new(vec![name.to_owned()])?;
    params.distinguished_name = DistinguishedName::new();
    params
        .custom_extensions
        .push(CustomExtension::new_acme_identifier(digest));
    let key = KeyPair::generate()?;
    let cert = params.self_signed(&key)?;
    // This freshly self-signed proof intentionally has a critical extension that
    // WebPKI rejects on ordinary end-entity certificates.
    let signing_key = provider.key_provider.load_private_key(key.into())?;
    Ok(CertifiedKey::new(vec![cert.into()], signing_key))
}

async fn authorize_alpn(order: &mut Order, proofs: Proofs) -> Result<()> {
    let builder = ServerConfig::builder_with_provider(iroh_relay::tls::default_provider())
        .with_safe_default_protocol_versions()?;
    let mut keys = BTreeMap::new();
    for (name, auth) in proofs {
        let key = challenge_key(&name, auth.digest().as_ref(), builder.crypto_provider())?;
        keys.insert(name, Arc::new(key));
    }
    let mut config = builder
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(ChallengeKeys(keys)));
    config.alpn_protocols = vec![ALPN.to_vec()];
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("0.0.0.0:9443").await?;
    let mut accepting = FuturesUnordered::new();
    let validation = confirm(order, ChallengeType::TlsAlpn01);
    tokio::pin!(validation);
    loop {
        tokio::select! {
            result = &mut validation => return result,
            socket = listener.accept(), if accepting.len() < 64 => {
                let handshake = acceptor.accept(socket?.0);
                accepting.push(timeout(Duration::from_secs(5), async move {
                    if let Ok(mut tls) = handshake.await {
                        let _ = tls.shutdown().await;
                    }
                }));
            }
            Some(_) = accepting.next() => {}
        }
    }
}

struct Zone {
    http: Client,
    url: String,
    token: String,
}

impl Zone {
    async fn connect(ctx: &Context, m: &Manifest, cf: &Cloudflare, http: Client) -> Result<Self> {
        let token = secrets::resolve(ctx, m, &cf.token).await?;
        ensure!(!token.trim().is_empty(), "empty Cloudflare API token");
        let url = format!("https://api.cloudflare.com/client/v4/zones/{}", cf.zone_id);
        Ok(Self { http, url, token })
    }

    fn request(&self, method: Method, resource: &str) -> reqwest::RequestBuilder {
        let url = if resource.is_empty() {
            self.url.clone()
        } else {
            format!("{}/{resource}", self.url)
        };
        self.http
            .request(method, url)
            .bearer_auth(self.token.trim())
    }

    async fn response(req: reqwest::RequestBuilder) -> Result<Value> {
        let response = req.send().await?.error_for_status()?;
        let bytes = secrets::body(response, 2 * 1024 * 1024).await?;
        let response: Value =
            serde_json::from_slice(&bytes).context("invalid Cloudflare response")?;
        ensure!(
            response["success"] == true,
            "Cloudflare rejected request (code {})",
            response["errors"][0]["code"].as_u64().unwrap_or_default()
        );
        Ok(response)
    }

    async fn send(req: reqwest::RequestBuilder) -> Result<Value> {
        Ok(Self::response(req).await?["result"].take())
    }

    async fn authorize(&self, order: &mut Order, proofs: Proofs, journal: &Path) -> Result<()> {
        // Save the unique comment *before* the first POST. Even a lost HTTP response or
        // an interrupted agent leaves enough information to clean up the next time.
        let tag = format!("basedef ACME {:032x}", rand::random::<u128>());
        save(journal, tag.as_bytes())?;
        let count = proofs.len();
        let mut records = Vec::with_capacity(count);
        let mut ids = Vec::with_capacity(count);
        let validation = async {
            for (domain, auth) in proofs {
                let name = format!("{TXT_PREFIX}{domain}");
                let content = format!("\"{}\"", auth.dns_value());
                let request = self.request(Method::POST, "dns_records").json(&json!({
                    "type": "TXT", "name": name, "content": content, "ttl": 60, "comment": tag,
                }));
                let result = Self::send(request).await.with_context(|| {
                    format!("create {name}; check zone_id and Zone DNS Edit permission")
                })?;
                let id =
                    owned_txt(&result, &tag).context("missing Cloudflare challenge record ID")?;
                ids.push(id.to_owned());
                records.push((name, content));
            }
            wait_for_dns(&self.http, &records).await?;
            confirm(order, ChallengeType::Dns01).await
        }
        .await;
        let cleanup = if ids.len() == count {
            self.delete(journal, ids.iter().map(String::as_str)).await
        } else {
            // A failed POST might still have reached Cloudflare.
            self.recover(journal, &tag).await
        };
        if let Err(error) = cleanup {
            return Err(error.context(match validation {
                Ok(()) => "DNS-01 validated, but Cloudflare TXT cleanup failed".to_owned(),
                Err(e) => format!("{e:#}; Cloudflare TXT cleanup also failed"),
            }));
        }
        validation
    }

    async fn recover(&self, journal: &Path, tag: &str) -> Result<()> {
        let result = Self::send(self.request(Method::GET, "dns_records").query(&[
            ("type", "TXT"),
            ("comment.exact", tag),
            ("per_page", "100"),
        ]))
        .await?;
        let records = result
            .as_array()
            .context("invalid Cloudflare DNS response")?;
        self.delete(journal, records.iter().filter_map(|r| owned_txt(r, tag)))
            .await
    }

    async fn delete<'a>(&self, journal: &Path, ids: impl Iterator<Item = &'a str>) -> Result<()> {
        let mut failure = None;
        for id in ids {
            let request = self.request(Method::DELETE, &format!("dns_records/{id}"));
            if let Err(e) = Self::send(request).await {
                failure = Some(e);
            }
        }
        if let Some(e) = failure {
            return Err(
                e.context("remove Cloudflare challenge records; check Zone DNS Edit permission")
            );
        }
        fs::remove_file(journal)?;
        Ok(())
    }
}

fn owned_txt<'a>(record: &'a Value, tag: &str) -> Option<&'a str> {
    let id = record["id"].as_str()?;
    (record["type"] == "TXT"
        && record["comment"] == tag
        && record["name"].as_str()?.starts_with(TXT_PREFIX)
        && !id.is_empty()
        && id.bytes().all(|b| b.is_ascii_hexdigit()))
    .then_some(id)
}

fn contains_txt(response: &Value, name: &str, quoted: &str) -> bool {
    response["Status"] == 0
        && response["Answer"].as_array().is_some_and(|answers| {
            answers.iter().any(|answer| {
                answer["type"] == 16
                    && answer["name"]
                        .as_str()
                        .is_some_and(|n| n.trim_end_matches('.').eq_ignore_ascii_case(name))
                    && answer["data"]
                        .as_str()
                        .is_some_and(|v| v == quoted || v == quoted.trim_matches('"'))
            })
        })
}

async fn wait_for_dns(http: &Client, records: &[(String, String)]) -> Result<()> {
    // Avoid priming a recursive resolver's negative cache immediately after publication.
    sleep(Duration::from_secs(5)).await;
    timeout(Duration::from_secs(180), async {
        for (name, quoted) in records {
            loop {
                // The Cloudflare bearer token must *not* be sent to the public resolver.
                let answer = http
                    .get("https://cloudflare-dns.com/dns-query")
                    .query(&[("name", name.as_str()), ("type", "TXT")])
                    .header("accept", "application/dns-json")
                    .send()
                    .await?
                    .error_for_status()?
                    .json::<Value>()
                    .await?;
                if contains_txt(&answer, name, quoted) {
                    break;
                }
                sleep(Duration::from_secs(5)).await;
            }
        }
        Ok(())
    })
    .await
    .context("timed out waiting for public DNS-01 TXT propagation; check delegation and zone_id")?
}

fn needs_strict(mode: &str, opt_in: bool) -> Result<bool> {
    match mode {
        "strict" | "origin_pull" => Ok(false),
        "off" | "flexible" | "full" if opt_in => Ok(true),
        "off" | "flexible" | "full" => bail!(
            "Cloudflare SSL mode '{mode}' does not verify the origin. Choose Full (strict) in SSL/TLS Overview or explicitly enable tls.cloudflare.set_strict: true (zone-wide; requires Zone Settings Edit)."
        ),
        _ => bail!("unknown Cloudflare SSL mode; verify Full (strict) in SSL/TLS Overview"),
    }
}

/// Only publish the proxy after activation and any required Full (strict) audit.
pub async fn check_origin<'a>(
    ctx: &Context,
    m: &Manifest,
    tls: &Tls,
    routes: impl Iterator<Item = &'a str>,
) -> Result<()> {
    let Some(cf) = tls
        .cloudflare
        .as_ref()
        .filter(|cf| cf.proxied || cf.manage_dns)
    else {
        return Ok(());
    };
    let zone = Zone::connect(ctx, m, cf, https()?).await?;
    if cf.manage_dns {
        let ingress = m.ingress.as_ref().context("no ingress for managed DNS")?;
        zone.validate_names(ingress.routes.keys().map(String::as_str))
            .await?;
    }
    if cf.proxied {
        ensure!(
            !tls.staging,
            "Cloudflare Full (strict) requires a production certificate"
        );
        audit_ssl(&zone, cf.set_strict).await?;
    }
    if cf.manage_dns {
        dns::sync(ctx, m, &zone, cf.proxied, routes).await?;
    }
    Ok(())
}

async fn audit_ssl(zone: &Zone, set_strict: bool) -> Result<()> {
    let settings = Zone::send(zone.request(Method::GET, "settings/ssl"))
        .await
        .context("audit Cloudflare Full (strict); grant Zone Settings Read for this zone")?;
    let mode = settings["value"]
        .as_str()
        .context("missing Cloudflare SSL mode")?;
    if needs_strict(mode, set_strict)? {
        let updated = Zone::send(
            zone.request(Method::PATCH, "settings/ssl")
                .json(&json!({"value": "strict"})),
        )
        .await
        .context("set Cloudflare Full (strict); grant Zone Settings Edit for this zone")?;
        ensure!(
            updated["value"] == "strict",
            "Cloudflare did not confirm Full (strict)"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_hostnames_and_unsafe_proxy_options_fail_before_ordering() {
        for invalid in [
            "a..example.org",
            "127.0.0.1",
            "::1",
            "api.Example.org",
            "*.example.org",
            "-api.example.org",
            "example.org:443",
            "a.example.org\n",
        ] {
            assert!(validate_domain(invalid).is_err(), "{invalid:?}");
        }
        let names = ["api.example.org".to_owned()];
        let mut tls: Tls = serde_json::from_value(json!({
            "staging": true,
            "cloudflare": {"zone_id": "0123456789abcdef0123456789abcdef", "token": "env://CF_TOKEN"}
        }))
        .unwrap();
        assert!(validate(&tls, &names).is_err());
        tls.cloudflare.as_mut().unwrap().proxied = false;
        validate(&tls, &names).unwrap();
        tls.cloudflare.as_mut().unwrap().set_strict = true;
        assert!(validate(&tls, &names).is_err());
    }

    #[test]
    fn custom_certificate_covers_all_routes_and_matches_the_key() {
        let key = KeyPair::generate().unwrap();
        let mut params =
            CertificateParams::new(vec!["*.example.org".into(), "other.test".into()]).unwrap();
        let cert = params.self_signed(&key).unwrap().pem();
        let names = ["api.example.org".into(), "web.example.org".into()];
        let pem = custom_pem(cert.trim_end().to_owned(), &key.serialize_pem(), &names).unwrap();
        assert_eq!(pem, (cert.clone() + &key.serialize_pem()).as_bytes());

        for bad in ["example.org", "nested.api.example.org", "api.other.test"] {
            let routes = ["web.example.org".into(), bad.to_owned()];
            assert!(custom_pem(cert.clone(), &key.serialize_pem(), &routes).is_err());
        }
        let wrong = KeyPair::generate().unwrap().serialize_pem();
        assert!(custom_pem(cert.clone(), &wrong, &names).is_err());
        assert!(custom_pem(cert.clone(), "not a key", &names).is_err());
        assert!(custom_pem("not a certificate".into(), &key.serialize_pem(), &names).is_err());
        params.not_before = rcgen::date_time_ymd(2000, 1, 1);
        params.not_after = rcgen::date_time_ymd(2001, 1, 1);
        let expired = params.self_signed(&key).unwrap().pem();
        assert!(custom_pem(expired, &key.serialize_pem(), &names).is_err());
    }

    #[test]
    fn never_silently_change_or_downgrade_a_zone() {
        let mut config = json!({
            "zone_id": "0123456789abcdef0123456789abcdef", "token": "env://CF_TOKEN"
        });
        let audit: Cloudflare = serde_json::from_value(config.clone()).unwrap();
        assert!(needs_strict("full", audit.set_strict).is_err());
        assert!(!needs_strict("strict", audit.set_strict).unwrap());

        config["set_strict"] = json!(true);
        let apply: Cloudflare = serde_json::from_value(config).unwrap();
        assert!(needs_strict("flexible", apply.set_strict).unwrap());
        assert!(!needs_strict("origin_pull", apply.set_strict).unwrap());
        assert!(needs_strict("unknown", apply.set_strict).is_err());
    }

    #[test]
    fn dns_propagation_and_cleanup_isolate_simultaneous_orders() {
        let name = "_acme-challenge.example.org";
        let answer = json!({"Status": 0, "Answer": [
            {"name": name, "type": 16, "data": "\"another\""},
            {"name": format!("{name}."), "type": 16, "data": "\"xYz\""}
        ]});
        assert!(contains_txt(&answer, name, "\"xYz\""));
        assert!(!contains_txt(&answer, name, "\"xyz\""));
        assert!(!contains_txt(
            &answer,
            "_acme-challenge.other.org",
            "\"xYz\""
        ));
        let mut record = json!({"name": name, "type": "TXT", "id": "ab12", "comment": "first"});
        assert_eq!(owned_txt(&record, "first"), Some("ab12"));
        assert_eq!(owned_txt(&record, "second"), None);
        record["name"] = json!("example.org");
        assert_eq!(owned_txt(&record, "first"), None);
        record["name"] = json!(name);
        record["type"] = json!("A");
        assert_eq!(owned_txt(&record, "first"), None);
    }

    // tests/acme.sh runs this in Pebble's isolated network namespace. No
    // production directory or system trust store is changed for the test.
    #[tokio::test]
    #[ignore = "requires the local ACME CA and DNS setup from tests/acme.sh"]
    async fn pebble_issuance() -> Result<()> {
        let ca = reqwest::Certificate::from_pem(&fs::read("/pebble.minica.pem")?)?;
        let http = Client::builder()
            .no_proxy()
            .add_root_certificate(ca)
            .build()?;
        let (account, _) = Account::builder_with_http(Box::new(AcmeHttp(http)))
            .create(
                &NewAccount {
                    contact: &[],
                    terms_of_service_agreed: true,
                    only_return_existing: false,
                },
                "https://localhost:14000/dir".to_owned(),
                None,
            )
            .await?;
        let names = vec!["api.basedef.test".to_owned(), "www.basedef.test".to_owned()];
        let pem = issue(account, &names, None).await?;
        assert!(fresh(&pem, &names, true, UnixTime::now())?);
        assert!(fresh(&pem, &names, false, UnixTime::now()).is_err());
        Ok(())
    }

    #[test]
    fn challenge_keys_are_only_served_to_matching_acme_client_hellos() {
        use tokio_rustls::rustls::{ClientConfig, ClientConnection, server::Acceptor};

        let provider = iroh_relay::tls::default_provider();
        let name = "api.example.org";
        let key = challenge_key(name, &[3; 32], &provider).unwrap();
        let keys = ChallengeKeys(BTreeMap::from([(name.to_owned(), Arc::new(key))]));
        let resolves = |sni: &'static str, protocols: &[&[u8]]| {
            let mut config = ClientConfig::builder_with_provider(provider.clone())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(RootCertStore::empty())
                .with_no_client_auth();
            config.alpn_protocols = protocols.iter().map(|p| p.to_vec()).collect();
            let mut client =
                ClientConnection::new(Arc::new(config), sni.try_into().unwrap()).unwrap();
            let mut hello = Vec::new();
            client.write_tls(&mut hello).unwrap();
            let mut acceptor = Acceptor::default();
            acceptor.read_tls(&mut hello.as_slice()).unwrap();
            let accepted = acceptor.accept().unwrap().unwrap();
            keys.resolve(accepted.client_hello()).is_some()
        };
        assert!(resolves(name, &[ALPN]));
        assert!(!resolves("other.example.org", &[ALPN]));
        assert!(!resolves(name, &[b"h2", ALPN]));
        assert!(!resolves(name, &[]));
    }

    #[test]
    fn challenge_certificate_has_one_san_and_critical_der_wrapped_digest() {
        let key = challenge_key(
            "api.example.org",
            &[0xa5; 32],
            &iroh_relay::tls::default_provider(),
        )
        .unwrap();
        let (_, cert) = parse_x509_certificate(&key.cert[0]).unwrap();
        let san = cert.subject_alternative_name().unwrap().unwrap();
        assert_eq!(
            san.value.general_names,
            [GeneralName::DNSName("api.example.org")]
        );
        let ext = cert
            .extensions()
            .iter()
            .find(|e| e.oid.to_id_string() == "1.3.6.1.5.5.7.1.31")
            .unwrap();
        assert!(ext.critical);
        assert_eq!(&ext.value[..2], &[4, 32]);
        assert_eq!(&ext.value[2..], &[0xa5; 32]);
    }

    #[test]
    fn reuse_requires_matching_sans_key_trust_and_time() {
        let mut names = ["a.example.org".to_owned(), "b.example.org".to_owned()];
        let mut params = CertificateParams::new(names.to_vec()).unwrap();
        params.not_before = rcgen::date_time_ymd(2026, 1, 1);
        params.not_after = rcgen::date_time_ymd(2026, 4, 1);
        let day = |n: u64| {
            UnixTime::since_unix_epoch(Duration::from_secs(
                params.not_before.unix_timestamp() as u64 + n * 86400,
            ))
        };
        let key = KeyPair::generate().unwrap();
        let cert = params.self_signed(&key).unwrap();
        let pem = (key.serialize_pem() + &cert.pem()).into_bytes();
        names.reverse();
        assert!(fresh(&pem, &names, true, day(59)).unwrap());
        assert!(!fresh(&pem, &names, true, day(60)).unwrap());
        assert!(fresh(&pem, &names, true, day(90)).is_err());
        assert!(fresh(&pem, &names[..1], true, day(1)).is_err());
        assert!(fresh(&pem, &names, false, day(1)).is_err());
        let wrong_key = (KeyPair::generate().unwrap().serialize_pem() + &cert.pem()).into_bytes();
        assert!(fresh(&wrong_key, &names, true, day(1)).is_err());
    }
}
