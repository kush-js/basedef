//! A trusted Host agent owns Docker state. Only typed operations cross control RPC.

pub(crate) mod handoff;
pub(crate) mod logs;
mod recovery;

use crate::{
    control, deploy, docker::Docker, host::Enrollment, ingress, manifest::Manifest, rpc, save,
    secrets, wire,
};
use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::{Mutex, RwLock, mpsc},
    time::{Instant, sleep},
};

// Container-local, never shared through /state. A standby must answer its own
// readiness checks even while the current agent still owns the Base.
const SOCKET: &str = "/.basedef-control.sock";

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
    pub(crate) iroh: Option<Arc<crate::iroh_config::PrivateIroh>>,
    pub http: reqwest::Client,
    pub live: Arc<RwLock<BTreeMap<String, Vec<String>>>>,
    pub switchboard: Arc<Mutex<wire::Switchboard>>,
    pub(crate) wire: wire::Bridge,
    pub(crate) logs: Arc<Mutex<logs::Forwarders>>,
    pub(crate) lease: Arc<rpc::lease::State>,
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
        iroh: None,
        http: reqwest::Client::new(),
        live: Default::default(),
        switchboard: Default::default(),
        lease: Default::default(),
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
        let report = deploy::scan(self, m).await?;
        wire::reconcile(self, m).await?;
        // Defer first ingress setup until needed, but remove an installed
        // scorer's socket mount even after the last local Release is gone.
        if let Some(ing) = &m.ingress
            && ing.hosts.contains(&self.host)
            && (ing.routes.values().any(|s| {
                m.workload(s)
                    .is_ok_and(|svc| svc.hosts.iter().any(|h| h != &self.host))
                    || deploy::history(self, s).is_ok_and(|h| !h.releases.is_empty())
            }) || (ing.alderson.is_none()
                && ingress::alderson::has_socket_volume(self).await?))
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
        ensure!(
            m.iroh == self.iroh,
            "Manifest iroh settings differ from Host enrollment; use host bootstrap --replace"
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

// Only Docker administrators can reach this socket. Handoff commands are not
// part of the remotely authenticated Request protocol.
async fn local(
    ctx: Context,
    mut stream: UnixStream,
    handoff: mpsc::Sender<handoff::Command>,
) -> Result<()> {
    let mut payload = Vec::new();
    (&mut stream)
        .take(4 * 1024 * 1024)
        .read_to_end(&mut payload)
        .await?;
    let (tx, mut rx) = mpsc::channel(64);
    let task = tokio::spawn(async move {
        if let Ok(action) = serde_json::from_slice::<handoff::Action>(&payload) {
            return handoff::request(handoff, action).await;
        }
        let req = serde_json::from_slice(&payload)?;
        drop(payload);
        rpc::run(&ctx, req, tx).await
    });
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

pub(crate) async fn context(switchboard: bool) -> Result<Context> {
    let root = PathBuf::from("/state");
    let enrollment: Enrollment = serde_json::from_slice(&fs::read(root.join("host.json"))?)?;
    enrollment.policy.validate()?;
    if let Some(private) = &enrollment.iroh {
        private.validate()?;
    }
    let prefix = format!("bd-{}", enrollment.base);
    let docker = Docker::new()?;
    let component = if switchboard { "switchboard" } else { "agent" };
    let agent = format!("{prefix}-{component}");
    Ok(Context {
        docker,
        wire: Default::default(),
        network: prefix.clone(),
        agent,
        prefix,
        base: enrollment.base,
        host: enrollment.host,
        policy: enrollment.policy,
        iroh: enrollment.iroh,
        root,
        http: reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(3))
            .build()?,
        live: Default::default(),
        lease: Default::default(),
        gate: Default::default(),
        switchboard: Default::default(),
        logs: Default::default(),
    })
}

pub async fn serve() -> Result<()> {
    if Path::new(SOCKET).exists() {
        fs::remove_file(SOCKET)?;
    }
    let socket = UnixListener::bind(SOCKET)?;
    fs::set_permissions(SOCKET, fs::Permissions::from_mode(0o600))?;
    let mut ctx = context(false).await?;
    wire::attach(&mut ctx).await?;
    handoff::serve(&ctx, socket).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::{LeaseAction, Request};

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
        let (_, output) =
            tokio::try_join!(local(ctx.clone(), server, mpsc::channel(1).0), exchange)?;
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
        let acquire = Request::DeployLock {
            action: LeaseAction::Acquire,
            owner: [1; 16],
            service: None,
        };
        let err = request(&restarted, acquire).await.unwrap_err();
        assert!(err.to_string().contains("Deploy lock"));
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
    async fn automatic_lock_requires_its_owner_and_is_lost_on_restart() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let ctx = test_context(tmp.path())?;
        let owner = [1; 16];
        let lease = |action| Request::DeployLock {
            action,
            owner,
            service: None,
        };
        let locked = |owner, request| Request::Locked {
            owner,
            request: Box::new(request),
        };
        let apply = Request::Apply {
            manifest: Arc::new(serde_json::from_value(json!({
                "base": ctx.base, "hosts": {"edge": {}}
            }))?),
            dotenv: Default::default(),
        };

        assert!(request(&ctx, lease(LeaseAction::Acquire)).await?.is_empty());
        for req in [
            Request::Lock(Some(true)),
            Request::Lock(Some(false)),
            apply.clone(),
            locked([2; 16], apply.clone()),
            locked(owner, Request::Lock(Some(true))),
            locked(owner, locked(owner, apply.clone())),
        ] {
            assert!(request(&ctx, req).await.is_err());
        }
        let status = request(&ctx, Request::Lock(None)).await?;
        assert!(status[0].starts_with("locked (automatic Deploy, expires in "));
        request(&ctx, locked(owner, apply.clone())).await?;
        assert_eq!(
            request(&ctx, Request::Status(None)).await?,
            [format!("Host edge online; Base {}", ctx.base)]
        );

        let mut restarted = test_context(tmp.path())?;
        restarted.base = ctx.base;
        assert_eq!(
            request(&restarted, Request::Lock(None)).await?,
            ["unlocked"]
        );
        assert!(
            request(&restarted, lease(LeaseAction::Renew))
                .await
                .is_err()
        );
        assert!(request(&restarted, locked(owner, apply)).await.is_err());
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
