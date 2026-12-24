//! Manage the optional, Host-local Alderson scorer and its private proxy socket.

mod bridge;
pub(crate) use bridge::run;

use super::{provision, remove_component};
use crate::{Context, manifest::ingress::Alderson};
use anyhow::{Context as _, Result, ensure};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use std::{fs::File, path::Path, time::Duration};
use tokio::time::{sleep, timeout};

const COMPONENT: &str = "alderson";
const SOCKET_DIR: &str = "/basedef-inspect";
pub(super) const SOCKET: &str = "/basedef-inspect/check.sock";
const BRIDGE_DIR: &str = "/basedef-runtime";
const BRIDGE: &str = "/basedef-runtime/bridge";
pub(super) const LUA_PATH: &str = "/var/lib/haproxy/alderson.lua";
pub(super) const LUA: &[u8] = include_bytes!("alderson.lua");

fn volume_name(ctx: &Context) -> String {
    ctx.component("alderson-check")
}

pub(super) fn mount(ctx: &Context, read_only: bool) -> Value {
    json!({
        "Type":"volume", "Source":volume_name(ctx), "Target":SOCKET_DIR,
        "ReadOnly":read_only, "VolumeOptions":{"NoCopy":true}
    })
}

async fn volume(ctx: &Context) -> Result<Option<Value>> {
    let response = ctx
        .docker
        .request(Method::GET, &format!("/volumes/{}", volume_name(ctx)))
        .send()
        .await?;
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    Ok(Some(response.error_for_status()?.json().await?))
}

async fn ensure_volume(ctx: &Context) -> Result<()> {
    let labels = ctx.labels(COMPONENT);
    let volume = match volume(ctx).await? {
        Some(volume) => volume,
        None => {
            ctx.docker
                .request(Method::POST, "/volumes/create")
                .json(&json!({"Name":volume_name(ctx), "Labels":labels}))
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?
        }
    };
    ensure!(
        volume["Labels"] == labels,
        "Alderson socket volume belongs to another deployment"
    );
    Ok(())
}

async fn stage_bridge(ctx: &Context, id: &str) -> Result<()> {
    // Use the exact enrolled agent binary. The private runtime volume belongs
    // to this candidate, so staging never writes into a running or retained bridge.
    let archive = tokio::task::spawn_blocking(|| -> Result<Vec<u8>> {
        let file = File::open(std::env::current_exe()?)?;
        let size = file.metadata()?.len();
        let mut archive = tar::Builder::new(Vec::with_capacity(size as usize + 2048));
        let mut header = tar::Header::new_gnu();
        header.set_size(size);
        header.set_mode(0o555);
        archive.append_data(&mut header, "bridge", file)?;
        Ok(archive.into_inner()?)
    })
    .await??;
    ctx.docker
        .put_archive(id, Path::new(BRIDGE_DIR), archive, 0)
        .await
}

pub(super) async fn reconcile(ctx: &Context, settings: &Alderson) -> Result<()> {
    ensure_volume(ctx).await?;
    let agent = ctx
        .docker
        .inspect(&ctx.agent)
        .await?
        .context("missing enrolled agent container")?;
    let revision = agent["Image"]
        .as_str()
        .context("missing enrolled agent image ID")?;
    let spec = json!({
        "Image":settings.image, "Labels":ctx.labels(COMPONENT),
        "Entrypoint":[BRIDGE], "Cmd":["_alderson"], "User":"0:0",
        "Env":["TOKIO_WORKER_THREADS=2"],
        "HostConfig":{
            "NetworkMode":"none", "ReadonlyRootfs":true,
            "CapDrop":["ALL"], "SecurityOpt":["no-new-privileges=true"],
            "RestartPolicy":{"Name":"unless-stopped"}, "PidsLimit":128,
            "Memory":768 * 1024 * 1024,
            "Mounts":[mount(ctx, false), {
                "Type":"volume", "Target":BRIDGE_DIR, "VolumeOptions":{"NoCopy":true}
            }],
            "LogConfig":{"Type":"local", "Config":{"max-size":"10m", "max-file":"3", "mode":"non-blocking"}}
        }
    });
    provision(
        ctx,
        COMPONENT,
        spec,
        revision.as_bytes(),
        async |id| stage_bridge(ctx, id).await,
        async |id| {
            timeout(Duration::from_secs(30), async {
                loop {
                    if ctx
                        .docker
                        .exec(id, &[BRIDGE, "_alderson", "--ready"])
                        .await
                        .is_ok()
                    {
                        break;
                    }
                    sleep(Duration::from_millis(250)).await;
                }
            })
            .await
            .context("Alderson did not load its model; check the pinned image and sidecar logs")
        },
    )
    .await
}

pub(crate) async fn has_socket_volume(ctx: &Context) -> Result<bool> {
    Ok(volume(ctx)
        .await?
        .is_some_and(|volume| volume["Labels"] == ctx.labels(COMPONENT)))
}

pub(super) async fn remove(ctx: &Context) -> Result<()> {
    if has_socket_volume(ctx).await? {
        remove_component(ctx, COMPONENT).await?;
        ctx.docker.remove_volume(&volume_name(ctx)).await?;
    }
    Ok(())
}
