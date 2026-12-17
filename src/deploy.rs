//! Host-local Release journal, health checks and traffic cutover.

use crate::{
    Context,
    agent::logs,
    build, ingress,
    manifest::{Manifest, Service},
    otel, save, secrets, wire,
};
use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::PathBuf, time::Duration};
use tokio::{
    net::TcpStream,
    sync::mpsc::Sender,
    time::{sleep, timeout},
};

#[derive(Clone, Serialize, Deserialize)]
pub struct Release {
    pub version: String,
    pub image: String,
    pub containers: Vec<String>,
    pub volume: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct History {
    pub releases: Vec<Release>, // current first; stopped containers pin the rollback images
    pub stopped: bool,
    // Never automatically undo a rollback by returning to the failed image.
    #[serde(default)]
    pub rolled_back: bool,
}
fn path(ctx: &Context, name: &str) -> PathBuf {
    ctx.root.join("releases").join(format!("{name}.json"))
}
pub fn history(ctx: &Context, name: &str) -> Result<History> {
    let file = path(ctx, name);
    if !file.try_exists()? {
        return Ok(History::default());
    }
    Ok(serde_json::from_slice(&fs::read(file)?)?)
}
fn store(ctx: &Context, name: &str, h: &History) -> Result<()> {
    save(&path(ctx, name), &serde_json::to_vec(h)?)
}

async fn discard(ctx: &Context, release: &Release) -> Result<()> {
    for id in &release.containers {
        ctx.docker.remove(id).await?;
        logs::stop(ctx, id).await;
    }
    if let Some(volume) = &release.volume {
        ctx.docker.remove_volume(volume).await?;
    }
    Ok(())
}

pub async fn prune(ctx: &Context, name: &str, retain: usize) -> Result<()> {
    let mut history = history(ctx, name)?;
    while history.releases.len() > retain {
        discard(ctx, history.releases.last().unwrap()).await?;
        history.releases.pop();
        store(ctx, name, &history)?;
    }
    Ok(())
}

// A plain named volume populated through a stopped helper avoids a writable mount in
// the Service and avoids leaking secret values through either argv or image layers.
async fn file_secrets(
    ctx: &Context,
    m: &Manifest,
    svc: &Service,
    volume: &str,
    refs: BTreeMap<&String, &String>,
) -> Result<()> {
    let image = ctx
        .docker
        .inspect(&ctx.agent)
        .await?
        .context("agent container missing")?;
    let id=ctx.docker.create(volume,json!({"Image":image["Image"],"Cmd":["/basedef"],"Labels":ctx.labels("secret-writer"),"HostConfig":{"NetworkMode":"none","Binds":[format!("{volume}:/run/secrets")]}})).await?;
    let result = async {
        let uid = svc
            .user
            .as_deref()
            .unwrap_or("0")
            .split(':')
            .next()
            .unwrap()
            .parse::<u64>()
            .context("file secrets need a numeric Service user")?;
        for (key, reference) in refs {
            let value = secrets::resolve(ctx, m, reference).await?;
            ctx.docker
                .put_owned(
                    &id,
                    &format!("/run/secrets/{key}"),
                    value.as_bytes(),
                    0o400,
                    uid,
                )
                .await?;
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    ctx.docker.remove(&id).await?;
    result
}

async fn create(
    ctx: &Context,
    m: &Manifest,
    name: &str,
    svc: &Service,
    release: &mut Release,
) -> Result<()> {
    let instance = format!("{}-svc-{name}-{:016x}", ctx.prefix, rand::random::<u64>());
    let mut env = BTreeMap::new();
    let mut refs = BTreeMap::new();
    let mut files = BTreeMap::new();
    if !m.accessories.contains_key(name) {
        env.extend(m.env.clear.clone());
        refs.extend(&m.env.secret);
        files.extend(&m.env.files);
    }
    env.extend(svc.env.clear.clone());
    refs.extend(&svc.env.secret);
    files.extend(&svc.env.files);
    for (key, reference) in refs {
        env.insert(key.clone(), secrets::resolve(ctx, m, reference).await?);
    }
    let env: Vec<_> = env.into_iter().map(|(k, v)| format!("{k}={v}")).collect();
    let mut binds = svc.volumes.clone();
    if !files.is_empty() {
        let volume = format!("{instance}-secrets");
        release.volume = Some(volume.clone());
        file_secrets(ctx, m, svc, &volume, files).await?;
        binds.push(format!("{volume}:/run/secrets:ro"));
    }
    let mut labels = ctx.labels("workload");
    for (k, v) in &svc.labels {
        labels[k] = json!(v);
    }
    labels["basedef.service"] = json!(name);
    labels["basedef.release"] = json!(release.version);
    if let Some(callsign) = &svc.callsign {
        labels["basedef.callsign"] = json!(callsign);
    }
    let mut config = json!({
        "Image": release.image, "Env": env, "Labels": labels,
        "HostConfig": {
            "NetworkMode": ctx.network, "Binds": binds, "RestartPolicy": {"Name":"unless-stopped"},
            "Dns": [ctx.wire.ip],
        },
        "NetworkingConfig": {"EndpointsConfig": {(ctx.network.as_str()): {}, (ctx.wire.name.as_str()): {}}}
    });
    if !svc.cmd.is_empty() {
        config["Cmd"] = json!(svc.cmd);
    }
    if let Some(user) = &svc.user {
        config["User"] = json!(user);
    }
    if let Some(cpus) = svc.cpus {
        config["HostConfig"]["NanoCpus"] = json!((cpus * 1e9) as i64);
    }
    if let Some(memory) = svc.memory {
        config["HostConfig"]["Memory"] = json!(memory);
    }
    if let Some(log) = m.logging_for(name, svc)
        && let Some(driver) = &log.driver
    {
        config["HostConfig"]["LogConfig"] = json!({"Type":driver,"Config":log.options});
    }
    for i in 1..=svc.replicas {
        let spec = if i == svc.replicas {
            config.take()
        } else {
            config.clone()
        };
        let id = ctx.docker.create(&format!("{instance}-{i}"), spec).await?;
        release.containers.push(id);
        let id = release.containers.last().unwrap();
        ctx.docker.start(id).await?;
        // A newly created ID has no history from before logging was enabled.
        logs::start(ctx, name, &release.version, id, 0).await;
    }
    wire::members(ctx).await
}

fn address(v: &Value, network: &str, port: u16) -> Option<String> {
    let ip = v["NetworkSettings"]["Networks"][network]["IPAddress"].as_str()?;
    (!ip.is_empty()).then(|| format!("{ip}:{port}"))
}

enum Readiness {
    Ready(Option<String>),
    Unhealthy,
    Starting,
    Inactive,
}

async fn healthy(ctx: &Context, svc: &Service, id: &str) -> Result<Readiness> {
    let Some(v) = ctx.docker.inspect(id).await? else {
        return Ok(Readiness::Inactive);
    };
    let state = &v["State"];
    if state["Restarting"] == true {
        return Ok(Readiness::Starting);
    }
    if state["Running"] != true || state["Paused"] == true {
        return Ok(Readiness::Inactive);
    }
    match state["Health"]["Status"].as_str() {
        Some("starting") => return Ok(Readiness::Starting),
        Some("unhealthy") => return Ok(Readiness::Unhealthy),
        Some("healthy") | None => {}
        _ => return Ok(Readiness::Inactive),
    }
    let Some(port) = svc.port else {
        return Ok(Readiness::Ready(None));
    };
    let Some(addr) = address(&v, &ctx.network, port) else {
        return Ok(Readiness::Unhealthy);
    };
    let ok = if let Some(path) = svc.health.as_ref().and_then(|h| h.path.as_ref()) {
        ctx.http
            .get(format!("http://{addr}{path}"))
            .send()
            .await
            .is_ok_and(|r| r.status().is_success())
    } else {
        matches!(
            timeout(Duration::from_secs(2), TcpStream::connect(&addr)).await,
            Ok(Ok(_))
        )
    };
    Ok(if ok {
        Readiness::Ready(Some(addr))
    } else {
        Readiness::Unhealthy
    })
}

#[derive(Default)]
pub(crate) struct Probe {
    pub ready: usize,
    targets: Vec<String>,
    unhealthy: Vec<String>,
    starting: Vec<String>,
}

pub(crate) async fn probe(ctx: &Context, svc: &Service, release: &Release) -> Result<Probe> {
    let mut result = Probe::default();
    for id in &release.containers {
        match healthy(ctx, svc, id).await? {
            Readiness::Ready(addr) => {
                result.ready += 1;
                result.targets.extend(addr);
            }
            Readiness::Unhealthy => result.unhealthy.push(id.clone()),
            Readiness::Starting => result.starting.push(id.clone()),
            Readiness::Inactive => {}
        }
    }
    Ok(result)
}

async fn wait_ready(ctx: &Context, svc: &Service, release: &Release) -> Result<Vec<String>> {
    let health = svc.health.clone().unwrap_or_default();
    timeout(Duration::from_secs(health.timeout), async {
        loop {
            let result = probe(ctx, svc, release).await?;
            if result.ready == release.containers.len() {
                return Ok(result.targets);
            }
            sleep(Duration::from_secs(health.interval)).await;
        }
    })
    .await
    .with_context(|| {
        format!(
            "Release {} failed readiness after {}s",
            release.version, health.timeout
        )
    })?
}

#[derive(Default)]
pub(crate) struct Refresh {
    pub changed: bool,
    pub unhealthy: BTreeMap<String, Vec<String>>,
    pub starting: Vec<String>,
}

// Standby preflight and configuration need a private snapshot. Never publish
// a partially probed list, or a new Manifest's targets under the old plan.
pub(crate) async fn scan(ctx: &Context, m: &Manifest) -> Result<Refresh> {
    sample(ctx, m, false).await
}

pub(crate) async fn refresh(ctx: &Context, m: &Manifest) -> Result<Refresh> {
    sample(ctx, m, true).await
}

async fn sample(ctx: &Context, m: &Manifest, publish: bool) -> Result<Refresh> {
    let mut current = BTreeMap::new();
    let mut report = Refresh::default();
    for (name, svc) in m.workloads().filter(|(_, s)| s.hosts.contains(&ctx.host)) {
        let h = history(ctx, name)?;
        if !h.stopped
            && let Some(active) = h.releases.first()
        {
            let result = probe(ctx, svc, active).await?;
            if m.services.contains_key(name) {
                if !result.unhealthy.is_empty() {
                    report.unhealthy.insert(name.clone(), result.unhealthy);
                }
                report.starting.extend(result.starting);
            }
            current.insert(name.clone(), result.targets);
        }
    }
    if publish {
        report.changed = wire::refresh(ctx, m, &current).await?;
    }
    let mut live = ctx.live.write().await;
    if *live != current {
        *live = current;
        report.changed = true;
    }
    Ok(report)
}

async fn restore_wire(ctx: &Context, name: &str) {
    let live = ctx.live.read().await;
    let previous = live.get(name).map(Vec::as_slice).unwrap_or_default();
    if let Err(restore) = wire::publish(ctx, name, previous).await {
        eprintln!("restore Wire: {restore:#}");
    }
}

async fn route(
    ctx: &Context,
    m: &Manifest,
    name: &str,
    targets: Vec<String>,
    h: &History,
) -> Result<()> {
    // Acknowledge the private cutover before changing ingress or committing
    // the Release. On an ambiguous disconnect, restore both views as well.
    if let Err(err) = wire::publish(ctx, name, &targets).await {
        restore_wire(ctx, name).await;
        return Err(err);
    }
    let previous = ctx.live.write().await.insert(name.to_owned(), targets);
    let result = async {
        ingress::reconcile(ctx, m).await?;
        store(ctx, name, h)
    }
    .await;
    if let Err(err) = result {
        let mut live = ctx.live.write().await;
        match previous {
            Some(targets) => live.insert(name.to_owned(), targets),
            None => live.remove(name),
        };
        drop(live);
        restore_wire(ctx, name).await;
        if let Err(restore) = ingress::reconcile(ctx, m).await {
            eprintln!("restore ingress: {restore:#}");
        }
        return Err(err);
    }
    Ok(())
}

async fn stop(ctx: &Context, m: &Manifest, release: &Release) -> Result<()> {
    for id in &release.containers {
        ctx.docker.stop(id, m.boot.stop_timeout).await?;
        logs::stop(ctx, id).await;
    }
    wire::members(ctx).await
}

// A stop-first operation can reuse the old IP before the new process is
// ready. Withdraw it explicitly rather than relying on a failed TCP dial.
async fn withdraw(ctx: &Context, name: &str) -> Result<()> {
    wire::publish(ctx, name, &[]).await?;
    ctx.live.write().await.remove(name);
    Ok(())
}

pub(crate) enum Rollout<'a> {
    Deploy { version: &'a str, local: bool },
    Rollback(Option<&'a str>),
}

async fn progress(out: Option<&Sender<String>>, message: String) {
    if let Some(out) = out {
        let _ = out.send(message).await;
    } else {
        eprintln!("health recovery: {message}");
    }
}

pub(crate) async fn roll(
    ctx: &Context,
    m: &Manifest,
    name: &str,
    action: Rollout<'_>,
    out: Option<&Sender<String>>,
) -> Result<()> {
    let svc = m.workload(name)?;
    ensure!(
        svc.hosts.contains(&ctx.host),
        "{name} is not placed on {}",
        ctx.host
    );
    let mut h = history(ctx, name)?;
    let accessory = m.accessories.contains_key(name);
    h.rolled_back = matches!(action, Rollout::Rollback(_));
    let (version, image) = match action {
        Rollout::Rollback(version) => {
            let old = h
                .releases
                .iter()
                .skip(1)
                .find(|r| version.is_none_or(|v| r.version == v))
                .context("no matching retained Release")?;
            (old.version.clone(), old.image.clone())
        }
        Rollout::Deploy { version, local } => {
            progress(
                out,
                format!(
                    "{name}: {} {}",
                    if local { "using" } else { "pulling" },
                    build::artifact(svc, version)?
                ),
            )
            .await;
            (
                version.into(),
                build::pull(ctx, m, svc, version, local).await?,
            )
        }
    };
    if accessory
        && !h.stopped
        && let Some(old) = h.releases.first()
    {
        withdraw(ctx, name).await?;
        stop(ctx, m, old).await?;
    }
    let mut next = Release {
        version,
        image,
        containers: vec![],
        volume: None,
    };
    let result = async {
        create(ctx, m, name, svc, &mut next).await?;
        progress(out, format!("{name}: checking {} replica(s)", svc.replicas)).await;
        let targets = wait_ready(ctx, svc, &next).await?;
        h.releases.insert(0, next.clone());
        h.stopped = false;
        route(ctx, m, name, targets, &h).await
    }
    .await;
    if let Err(err) = result {
        if let Err(cleanup) = discard(ctx, &next).await {
            eprintln!("failed to remove candidate: {cleanup:#}");
        }
        let original = history(ctx, name)?;
        if accessory
            && !original.stopped
            && let Some(active) = original.releases.first()
        {
            let targets = start_existing(ctx, name, svc, active).await?;
            wire::publish(ctx, name, &targets).await?;
            ctx.live.write().await.insert(name.to_owned(), targets);
        } else if let Err(refresh) = wire::members(ctx).await {
            eprintln!("refresh Wire membership: {refresh:#}");
        }
        return Err(err.context(format!("{name} candidate rejected")));
    }
    progress(out, format!("{name}: serving Release {}", next.version)).await;
    if !accessory && let Some(old) = h.releases.get(1) {
        sleep(Duration::from_secs(m.boot.drain)).await;
        stop(ctx, m, old).await?;
    }
    prune(ctx, name, m.boot.retain).await
}

async fn start_existing(
    ctx: &Context,
    name: &str,
    svc: &Service,
    release: &Release,
) -> Result<Vec<String>> {
    let since = otel::now();
    for id in &release.containers {
        ctx.docker.start(id).await?;
        logs::start(ctx, name, &release.version, id, since).await;
    }
    wire::members(ctx).await?;
    wait_ready(ctx, svc, release).await
}

pub async fn lifecycle(ctx: &Context, m: &Manifest, name: &str, action: &str) -> Result<()> {
    let svc = m.workload(name)?;
    let mut h = history(ctx, name)?;
    let active = h.releases.first().context("no deployed Release")?;
    match action {
        "stop" | "remove" => {
            h.stopped = true;
            route(ctx, m, name, vec![], &h).await?;
            sleep(Duration::from_secs(m.boot.drain)).await;
            stop(ctx, m, active).await?;
            if action == "remove" {
                prune(ctx, name, 0).await?;
            }
        }
        "start" | "restart" => {
            if action == "restart" {
                withdraw(ctx, name).await?;
                stop(ctx, m, active).await?;
            }
            let targets = start_existing(ctx, name, svc, active).await?;
            h.stopped = false;
            route(ctx, m, name, targets, &h).await?;
        }
        _ => bail!("unknown lifecycle operation"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_journal_failure_rolls_back_the_live_route() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let ctx = crate::agent::test_context(tmp.path())?;
        let m: Manifest = serde_json::from_value(json!({
            "base":ctx.base, "hosts":{"edge":{}},
            "services":{"api":{"hosts":["edge"], "artifact":"api", "port":3000}}
        }))?;
        let old = vec!["172.18.0.2:3000".to_string()];
        ctx.live.write().await.insert("api".into(), old.clone());
        // A file in the journal directory's place fails reliably even as root.
        fs::write(ctx.root.join("releases"), b"not a directory")?;
        let err = route(
            &ctx,
            &m,
            "api",
            vec!["172.18.0.3:3000".into()],
            &History::default(),
        )
        .await;
        assert!(err.is_err());
        assert_eq!(ctx.targets("api").await, old);
        Ok(())
    }

    #[tokio::test]
    async fn invalid_rollback_does_not_replace_or_clear_the_active_release() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let ctx = crate::agent::test_context(tmp.path())?;
        let m: Manifest = serde_json::from_value(json!({
            "base":ctx.base, "hosts":{"edge":{}},
            "services":{"api":{"hosts":["edge"], "artifact":"api"}}
        }))?;
        let release = Release {
            version: "current".into(),
            image: "api:current".into(),
            containers: vec!["active".into()],
            volume: None,
        };
        store(
            &ctx,
            "api",
            &History {
                releases: vec![release],
                ..History::default()
            },
        )?;
        let (tx, _rx) = tokio::sync::mpsc::channel(1);
        for tag in [None, Some("current"), Some("pruned")] {
            let err = roll(&ctx, &m, "api", Rollout::Rollback(tag), Some(&tx))
                .await
                .unwrap_err();
            assert!(err.to_string().contains("no matching retained Release"));
        }
        assert_eq!(history(&ctx, "api")?.releases[0].containers, ["active"]);
        Ok(())
    }
}
