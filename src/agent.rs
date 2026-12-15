//! A trusted Host agent owns Docker state. Only typed operations cross control RPC.

pub(crate) mod logs;
mod recovery;

use crate::{control, deploy, docker::Docker, ingress, manifest::Manifest, rpc, secrets, wire};
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    signal::unix::{SignalKind, signal},
    sync::{Mutex, RwLock, mpsc},
    time::{Instant, sleep},
};

const SOCKET: &str = "/state/control.sock";

pub fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("missing state directory")?;
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".write-{:016x}", rand::random::<u64>()));
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        fs::File::open(dir)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    Ok(result?)
}

#[derive(Serialize, Deserialize)]
pub struct Enrollment {
    pub base: String,
    pub host: String,
    pub policy: control::Policy,
}

#[derive(Clone)]
pub struct Context {
    pub docker: Docker,
    pub base: String,
    pub prefix: String,
    pub host: String,
    pub network: String,
    pub agent: String,
    pub root: PathBuf,
    pub policy: control::Policy,
    pub http: reqwest::Client,
    pub live: Arc<RwLock<BTreeMap<String, Vec<String>>>>,
    pub switchboard: Arc<Mutex<wire::Switchboard>>,
    pub(crate) wire: wire::Bridge,
    pub(crate) logs: Arc<Mutex<logs::Forwarders>>,
    pub gate: Arc<Mutex<()>>,
}

// Each test owns a tempdir and independent control, Wire and Release state.
// Constructing the Docker client does not open the Engine socket.
#[cfg(test)]
pub(crate) fn test_context(root: &Path) -> Result<Context> {
    fs::set_permissions(root, fs::Permissions::from_mode(0o700))?;
    let prefix = format!("bd-test-{:016x}", rand::random::<u64>());
    Ok(Context {
        docker: Docker::new()?,
        base: prefix.clone(),
        prefix,
        host: "edge".into(),
        network: "bridge".into(),
        agent: "localhost".into(),
        wire: Default::default(),
        root: root.into(),
        policy: Default::default(),
        http: reqwest::Client::new(),
        live: Default::default(),
        switchboard: Default::default(),
        gate: Default::default(),
        logs: Default::default(),
    })
}

impl Context {
    pub fn component(&self, kind: &str) -> String {
        format!("{}-{kind}", self.prefix)
    }
    pub fn labels(&self, kind: &str) -> Value {
        json!({"basedef.base":self.base,"basedef.host":self.host,"basedef.component":kind})
    }
    pub async fn targets(&self, service: &str) -> Vec<String> {
        self.live
            .read()
            .await
            .get(service)
            .cloned()
            .unwrap_or_default()
    }
    pub fn manifest(&self) -> Result<Manifest> {
        let v = fs::read(self.root.join("manifest.json"))
            .context("no Manifest installed; run basedef manifest apply")?;
        let mut m: Manifest = serde_json::from_slice(&v)?;
        if secrets::dotenv::needed(&m, &self.host) {
            let path = secrets::dotenv::snapshot(&self.root, &v);
            if path.try_exists()? {
                m.secrets.values = serde_json::from_slice(&fs::read(path)?)?;
            }
        }
        Ok(m)
    }

    fn store_manifest(&self, m: &Manifest, previous: Option<&Manifest>) -> Result<()> {
        let encoded = serde_json::to_vec(m)?;
        let snapshot = secrets::dotenv::snapshot(&self.root, &encoded);
        if !m.secrets.values.is_empty() {
            save(&snapshot, &serde_json::to_vec(&m.secrets.values)?)?;
        }
        save(&self.root.join("manifest.json"), &encoded)?;
        if let Some(old) = previous
            && !old.secrets.values.is_empty()
        {
            let obsolete = secrets::dotenv::snapshot(&self.root, &serde_json::to_vec(old)?);
            if obsolete != snapshot {
                fs::remove_file(obsolete)?;
            }
        }
        Ok(())
    }

    async fn configure(&self, m: &Manifest) -> Result<deploy::Refresh> {
        secrets::reconcile(self, m).await?;
        let report = deploy::refresh(self, m).await?;
        wire::reconcile(self, m).await?;
        self.wire
            .access
            .set_members(
                m.workloads()
                    .filter(|(_, s)| s.hosts.contains(&self.host))
                    .map(|(name, s)| (name.clone(), s.wires.clone()))
                    .collect(),
            )
            .await;
        // Only issue certificates when a route is first needed or this Host is a dedicated LB.
        if let Some(ing) = &m.ingress
            && ing.hosts.contains(&self.host)
            && ing.routes.values().any(|s| {
                m.workload(s)
                    .is_ok_and(|svc| svc.hosts.iter().any(|h| h != &self.host))
                    || deploy::history(self, s).is_ok_and(|h| !h.releases.is_empty())
            })
        {
            ingress::reconcile(self, m).await?;
        }
        logs::configure(self, m).await?;
        Ok(report)
    }
    pub async fn apply(&self, m: &Manifest) -> Result<()> {
        m.validate()?;
        ensure!(
            m.base == self.base && m.hosts.contains_key(&self.host),
            "Manifest does not match enrolled Base and Host"
        );
        if let Some(id) = &m.hosts[&self.host].endpoint {
            ensure!(
                id == &control::agent_id(self)?,
                "Host control identity mismatch"
            );
        }
        secrets::dotenv::verify(m, &self.host)?;
        let path = self.root.join("manifest.json");
        let prior = if path.try_exists()? {
            Some(self.manifest()?)
        } else {
            None
        };
        if let Some(old) = &prior {
            for (name, _) in old.workloads() {
                if m.workload(name).is_err()
                    || !m.workload(name)?.hosts.contains(&self.host)
                    || old.accessories.contains_key(name) != m.accessories.contains_key(name)
                {
                    ensure!(
                        deploy::history(self, name)?.releases.is_empty(),
                        "remove {name} from this Host before changing its placement or workload kind"
                    );
                }
            }
        }
        // On first enrollment pairing must be possible even if ingress or Wire
        // requires a token stored in the not-yet-paired vault.
        if prior.is_none() {
            self.store_manifest(m, None)?;
        }
        if let Err(e) = self.configure(m).await {
            if let Some(old) = &prior
                && let Err(err) = self.configure(old).await
            {
                eprintln!("restore Host config: {err:#}");
            }
            return Err(e);
        }
        if prior
            .as_ref()
            .and_then(|m| m.ingress.as_ref())
            .is_some_and(|i| i.hosts.contains(&self.host))
            && !m
                .ingress
                .as_ref()
                .is_some_and(|i| i.hosts.contains(&self.host))
        {
            ingress::remove(self).await?;
        }
        if prior.is_some() {
            self.store_manifest(m, prior.as_ref())?;
        }
        Ok(())
    }
}

struct Supervisor {
    monitor: recovery::Monitor,
    refresh_at: Instant,
    interval: Duration,
}

impl Supervisor {
    async fn reconcile(&mut self, ctx: &Context) -> Result<()> {
        let _lock = ctx.gate.lock().await;
        if !ctx.root.join("manifest.json").try_exists()? {
            return Ok(());
        }
        let m = ctx.manifest()?;
        // Short readiness budgets also need timely live probes. Keep the normal
        // ten-second cadence for longer budgets, independent of rollout polling.
        let seconds = m
            .services
            .values()
            .filter(|s| s.hosts.contains(&ctx.host))
            .filter_map(|s| s.health.as_ref())
            .map(|h| h.timeout)
            .fold(10, u64::min);
        self.interval = Duration::from_secs(seconds);
        let report = if Instant::now() >= self.refresh_at {
            let report = ctx.configure(&m).await?;
            self.refresh_at = Instant::now() + Duration::from_secs(3600);
            report
        } else {
            let report = deploy::refresh(ctx, &m).await?;
            if report.changed {
                ingress::reconcile(ctx, &m).await?;
            }
            report
        };
        self.monitor.recover(ctx, &m, report).await
    }

    async fn tick(&mut self, ctx: &Context) {
        if let Err(err) = self.reconcile(ctx).await {
            eprintln!("Host reconciliation failed: {err:#}");
            self.refresh_at = Instant::now() + Duration::from_secs(300);
        }
    }

    async fn run(mut self, ctx: Context) {
        loop {
            sleep(self.interval).await;
            self.tick(&ctx).await;
        }
    }
}

// The local control socket lives inside the agent's private volume. Docker exec
// already requires Host-admin access; never publish it on the workload network.
async fn local(ctx: Context, mut stream: UnixStream) -> Result<()> {
    let mut payload = Vec::new();
    (&mut stream)
        .take(4 * 1024 * 1024)
        .read_to_end(&mut payload)
        .await?;
    let request = serde_json::from_slice(&payload)?;
    let (tx, mut rx) = mpsc::channel(64);
    let task = tokio::spawn(async move { rpc::run(&ctx, request, tx).await });
    while let Some(line) = rx.recv().await {
        stream
            .write_all(&serde_json::to_vec(&Ok::<_, String>(line))?)
            .await?;
        stream.write_all(b"\n").await?;
    }
    let result = task
        .await?
        .map(|_| None::<String>)
        .map_err(|err| format!("{err:#}"));
    stream.write_all(&serde_json::to_vec(&result)?).await?;
    stream.write_all(b"\n").await?;
    Ok(())
}

pub async fn proxy() -> Result<()> {
    let mut stream = UnixStream::connect(SOCKET).await?;
    tokio::io::copy(&mut tokio::io::stdin(), &mut stream).await?;
    stream.shutdown().await?;
    let mut lines = BufReader::new(stream).lines();
    while let Some(line) = lines.next_line().await? {
        let response: std::result::Result<Option<String>, String> = serde_json::from_str(&line)?;
        match response {
            Ok(Some(item)) => println!("{item}"),
            Ok(None) => return Ok(()),
            Err(e) => anyhow::bail!(e),
        }
    }
    anyhow::bail!("Host agent disconnected")
}

pub async fn serve() -> Result<()> {
    let root = PathBuf::from("/state");
    let enrollment: Enrollment = serde_json::from_slice(&fs::read(root.join("host.json"))?)?;
    enrollment.policy.validate()?;
    let prefix = format!("bd-{}", enrollment.base);
    let docker = Docker::new()?;
    let agent = format!("{prefix}-agent");
    let mut dns_workers = tokio::task::JoinSet::new();
    let wire = wire::Bridge::start(&docker, &agent, &prefix, &mut dns_workers).await?;
    let ctx = Context {
        docker,
        wire,
        network: prefix.clone(),
        agent,
        prefix,
        base: enrollment.base,
        host: enrollment.host,
        policy: enrollment.policy,
        root,
        http: reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(3))
            .build()?,
        live: Default::default(),
        gate: Default::default(),
        switchboard: Default::default(),
        logs: Default::default(),
    };
    if Path::new(SOCKET).exists() {
        fs::remove_file(SOCKET)?;
    }
    let _ = control::agent_id(&ctx)?;
    let _ = wire::identity(&ctx).await?;
    let socket = UnixListener::bind(SOCKET)?;
    fs::set_permissions(SOCKET, fs::Permissions::from_mode(0o600))?;
    // Queue local clients until previously deployed Callsigns have listeners again.
    // A configuration failure must still allow an operator to repair the Host.
    let mut supervisor = Supervisor {
        monitor: recovery::Monitor::default(),
        refresh_at: Instant::now(),
        interval: Duration::from_secs(1),
    };
    supervisor.tick(&ctx).await;
    tokio::spawn(supervisor.run(ctx.clone()));
    let mut terminate = signal(SignalKind::terminate())?;
    let endpoint = control::bind(&ctx).await?;
    let remote = control::serve(ctx.clone(), &endpoint);
    tokio::pin!(remote);
    loop {
        tokio::select! {
            _ = terminate.recv() => {
                // Docker stops the agent with SIGTERM. Notify both kinds of
                // QUIC peers instead of leaving them waiting for idle expiry.
                tokio::join!(endpoint.close(), logs::shutdown(&ctx), async {
                    ctx.switchboard.lock().await.close_iroh().await;
                });
                return Ok(());
            }
            result=&mut remote=>return result,
            client=socket.accept()=>{
                let (stream,_)=client?;
                let ctx=ctx.clone();
                tokio::spawn(async move {if let Err(e)=local(ctx,stream).await{eprintln!("local request: {e:#}");}});
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::Request;

    // Exercise the same Unix socket framing as `docker exec ... internal-rpc`.
    async fn request(ctx: &Context, req: Request) -> Result<Vec<String>> {
        let (mut client, server) = UnixStream::pair()?;
        let exchange = async {
            client.write_all(&serde_json::to_vec(&req)?).await?;
            client.shutdown().await?;
            let mut lines = BufReader::new(client).lines();
            let mut output = Vec::new();
            while let Some(line) = lines.next_line().await? {
                let result: std::result::Result<Option<String>, String> =
                    serde_json::from_str(&line)?;
                match result {
                    Ok(Some(msg)) => output.push(msg),
                    Ok(None) => return Ok(output),
                    Err(err) => anyhow::bail!(err),
                }
            }
            anyhow::bail!("missing terminal response")
        };
        let (_, output) = tokio::try_join!(local(ctx.clone(), server), exchange)?;
        Ok(output)
    }

    #[tokio::test]
    async fn lock_blocks_mutations_across_restart_but_not_status_or_audit() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let ctx = test_context(tmp.path())?;
        let m: Manifest = serde_json::from_value(json!({
            "base": ctx.base, "hosts": {"edge": {}},
            "services": {"worker": {"hosts":["edge"], "artifact":"worker"}}
        }))?;
        request(
            &ctx,
            Request::Apply {
                manifest: Arc::new(m.clone()),
                dotenv: Default::default(),
            },
        )
        .await?;
        request(&ctx, Request::Lock(Some(true))).await?;
        let mut restarted = test_context(tmp.path())?;
        restarted.base = ctx.base;
        let mut edited = m;
        edited.services.clear();
        let update = Request::Apply {
            manifest: Arc::new(edited),
            dotenv: Default::default(),
        };
        let err = request(&restarted, update.clone()).await.unwrap_err();
        assert!(err.to_string().contains("Deploy lock"));
        let status = request(&restarted, Request::Status(None)).await?;
        assert!(
            status
                .iter()
                .any(|line| line.contains("worker not deployed"))
        );
        request(&restarted, Request::Lock(Some(false))).await?;
        request(&restarted, update).await?;
        assert!(restarted.manifest()?.services.is_empty());
        let log = request(&restarted, Request::Audit).await?;
        assert_eq!(
            log.iter()
                .filter(|line| line.ends_with("Manifest applied"))
                .count(),
            2
        );
        Ok(())
    }

    #[tokio::test]
    async fn env_file_apply_is_scoped_private_and_survives_an_agent_restart() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctx = test_context(dir.path())?;
        let mut m: Manifest = serde_json::from_value(json!({
            "base":ctx.base, "hosts":{"edge":{}},
            "services":{"worker":{"hosts":["edge"], "artifact":"worker","env":{"secret":["DB:APP_DB"]}}}
        }))?;
        let apply = |m: &Manifest, dotenv| Request::Apply {
            manifest: Arc::new(m.clone()),
            dotenv,
        };
        let values = BTreeMap::from([("APP_DB".to_owned(), "private-value".to_owned())]);
        request(&ctx, apply(&m, values.clone())).await?;
        let raw = fs::read(ctx.root.join("manifest.json"))?;
        assert!(!std::str::from_utf8(&raw)?.contains("private-value"));
        let path = secrets::dotenv::snapshot(&ctx.root, &raw);
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
        let mut restarted = test_context(dir.path())?;
        restarted.base = ctx.base.clone();
        let read = || restarted.manifest().unwrap().secrets.values;
        assert_eq!(read(), values);
        let mut extra = values.clone();
        extra.insert("OTHER_HOST".into(), "not-for-this-host".into());
        assert!(request(&restarted, apply(&m, extra)).await.is_err());
        assert!(
            request(&restarted, apply(&m, BTreeMap::new()))
                .await
                .is_err()
        );
        assert_eq!(read(), values);
        request(
            &restarted,
            apply(&m, BTreeMap::from([("APP_DB".into(), "rotated".into())])),
        )
        .await?;
        assert_eq!(read()["APP_DB"], "rotated");
        m.services.get_mut("worker").unwrap().env.secret.clear();
        request(&restarted, apply(&m, BTreeMap::new())).await?;
        assert!(!path.exists());
        assert!(read().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn rejected_identity_and_placement_changes_preserve_the_approved_manifest() -> Result<()>
    {
        let tmp = tempfile::tempdir()?;
        let ctx = test_context(tmp.path())?;
        let mut m: Manifest = serde_json::from_value(json!({
            "base":ctx.base, "hosts":{"edge":{}, "other":{}},
            "services":{"worker":{"hosts":["edge"], "artifact":"worker"}}
        }))?;
        ctx.apply(&m).await?;
        m.hosts.get_mut("edge").unwrap().endpoint =
            Some(iroh::SecretKey::generate().public().to_string());
        assert!(
            ctx.apply(&m)
                .await
                .unwrap_err()
                .to_string()
                .contains("identity mismatch")
        );
        assert!(ctx.manifest()?.hosts["edge"].endpoint.is_none());

        let history = json!({"stopped":true, "releases":[{
            "version":"v1", "image":"worker:v1", "containers":["previous"], "volume":null
        }]});
        save(
            &ctx.root.join("releases/worker.json"),
            &serde_json::to_vec(&history)?,
        )?;
        m.hosts.get_mut("edge").unwrap().endpoint = None;
        m.services.get_mut("worker").unwrap().hosts = vec!["other".into()];
        assert!(
            ctx.apply(&m)
                .await
                .unwrap_err()
                .to_string()
                .contains("remove worker")
        );
        assert_eq!(ctx.manifest()?.services["worker"].hosts, ["edge"]);
        Ok(())
    }
}
