//! Host-local Release journal, health checks and traffic cutover.

use crate::{
    Context, build, ingress,
    manifest::{Manifest, Service},
    save, secrets,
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
    if let Some(log) = &svc.logging {
        config["HostConfig"]["LogConfig"] = json!({"Type":log.driver,"Config":log.options});
    }
    for i in 1..=svc.replicas {
        let spec = if i == svc.replicas {
            config.take()
        } else {
            config.clone()
        };
        let id = ctx.docker.create(&format!("{instance}-{i}"), spec).await?;
        release.containers.push(id);
        ctx.docker.start(release.containers.last().unwrap()).await?;
    }
    ctx.wire.access.refresh().await
}

fn address(v: &Value, network: &str, port: u16) -> Option<String> {
    let ip = v["NetworkSettings"]["Networks"][network]["IPAddress"].as_str()?;
    (!ip.is_empty()).then(|| format!("{ip}:{port}"))
}

async fn healthy(ctx: &Context, svc: &Service, id: &str) -> Result<(bool, Option<String>)> {
    let Some(v) = ctx.docker.inspect(id).await? else {
        return Ok((false, None));
    };
    if v["State"]["Running"] != true
        || v["State"]["Restarting"] == true
        || v["State"]["Health"]["Status"]
            .as_str()
            .is_some_and(|s| s != "healthy")
    {
        return Ok((false, None));
    }
    let Some(port) = svc.port else {
        return Ok((true, None));
    };
    let Some(addr) = address(&v, &ctx.network, port) else {
        return Ok((false, None));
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
    Ok((ok, Some(addr)))
}

pub(crate) async fn probe(
    ctx: &Context,
    svc: &Service,
    release: &Release,
) -> Result<(usize, Vec<String>)> {
    let mut targets = Vec::new();
    let mut ready = 0;
    for id in &release.containers {
        let (ok, addr) = healthy(ctx, svc, id).await?;
        if ok {
            ready += 1;
            targets.extend(addr);
        }
    }
    Ok((ready, targets))
}

async fn wait_ready(ctx: &Context, svc: &Service, release: &Release) -> Result<Vec<String>> {
    let health = svc.health.clone().unwrap_or_default();
    timeout(Duration::from_secs(health.timeout), async {
        loop {
            let (ready, targets) = probe(ctx, svc, release).await?;
            if ready == release.containers.len() {
                return Ok(targets);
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

pub async fn refresh(ctx: &Context, m: &Manifest) -> Result<bool> {
    ctx.wire.access.refresh().await?;
    let mut current = BTreeMap::new();
    for (name, svc) in m.workloads().filter(|(_, s)| s.hosts.contains(&ctx.host)) {
        let h = history(ctx, name)?;
        if !h.stopped
            && let Some(active) = h.releases.first()
        {
            current.insert(name.clone(), probe(ctx, svc, active).await?.1);
        }
    }
    let mut live = ctx.live.write().await;
    let changed = *live != current;
    if changed {
        *live = current;
    }
    Ok(changed)
}

async fn route(
    ctx: &Context,
    m: &Manifest,
    name: &str,
    targets: Vec<String>,
    h: &History,
) -> Result<()> {
    let previous = ctx.live.write().await.insert(name.to_owned(), targets);
    let result = async {
        ingress::reconcile(ctx, m).await?;
        store(ctx, name, h)
    }
    .await;
    if let Err(err) = result {
        ctx.live
            .write()
            .await
            .insert(name.to_owned(), previous.unwrap_or_default());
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
    }
    ctx.wire.access.refresh().await
}

pub async fn roll(
    ctx: &Context,
    m: &Manifest,
    name: &str,
    version: Option<&str>,
    rollback: bool,
    local: bool,
    out: &Sender<String>,
) -> Result<()> {
    let svc = m.workload(name)?;
    ensure!(
        svc.hosts.contains(&ctx.host),
        "{name} is not placed on {}",
        ctx.host
    );
    let mut h = history(ctx, name)?;
    let accessory = m.accessories.contains_key(name);
    let (version, image) = if rollback {
        let old = h
            .releases
            .iter()
            .skip(1)
            .find(|r| version.is_none_or(|v| r.version == v))
            .context("no matching retained Release")?;
        (old.version.clone(), old.image.clone())
    } else {
        let version = version.context("expected a Release")?;
        let _ = out
            .send(format!(
                "{name}: {} {}",
                if local { "using" } else { "pulling" },
                build::artifact(svc, version)?
            ))
            .await;
        (
            version.into(),
            build::pull(ctx, m, svc, version, local).await?,
        )
    };
    if accessory
        && !h.stopped
        && let Some(old) = h.releases.first()
    {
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
        let _ = out
            .send(format!("{name}: checking {} replica(s)", svc.replicas))
            .await;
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
            for id in &active.containers {
                ctx.docker.start(id).await?;
            }
        }
        return Err(err.context(format!("{name} candidate rejected")));
    }
    let _ = out
        .send(format!("{name}: serving Release {}", next.version))
        .await;
    if !accessory && let Some(old) = h.releases.get(1) {
        sleep(Duration::from_secs(m.boot.drain)).await;
        stop(ctx, m, old).await?;
    }
    prune(ctx, name, m.boot.retain).await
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
                stop(ctx, m, active).await?;
            }
            for id in &active.containers {
                ctx.docker.start(id).await?;
            }
            ctx.wire.access.refresh().await?;
            let targets = wait_ready(ctx, svc, active).await?;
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
                stopped: false,
            },
        )?;
        let (tx, _rx) = tokio::sync::mpsc::channel(1);
        for tag in [None, Some("current"), Some("pruned")] {
            let err = roll(&ctx, &m, "api", tag, true, false, &tx)
                .await
                .unwrap_err();
            assert!(err.to_string().contains("no matching retained Release"));
        }
        assert_eq!(history(&ctx, "api")?.releases[0].containers, ["active"]);
        Ok(())
    }
}
