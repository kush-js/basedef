//! Runs on the target Engine. In particular, the enrolled environment never
//! passes through the operator's CLI, a command line, or a line-based env file.

use crate::{docker::Docker, manifest, rpc::Request};
use anyhow::{Context as _, Result, bail, ensure};
use reqwest::Method;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::{sleep, timeout};

struct Agent<'a> {
    docker: Docker,
    base: &'a str,
    host: &'a str,
    endpoint: &'a str,
    wire: &'a str,
    prefix: String,
    name: String,
}

fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn id(container: &Value) -> Result<&str> {
    container["Id"]
        .as_str()
        .filter(|s| digest(s))
        .context("missing or invalid Docker container ID")
}

fn image_id(image: &str) -> bool {
    image.strip_prefix("sha256:").is_some_and(digest)
}

// Replay create-time settings, not endpoint IDs, gateways, or dynamically
// assigned addresses. The Wire bridge must keep both its DNS IP and its MAC.
fn replacement(mut old: Value, prefix: &str, image: &str) -> Result<Value> {
    let mut networks = old["NetworkSettings"]["Networks"].take();
    ensure!(networks[prefix].is_object(), "agent missing Base bridge");
    let wire = &networks[format!("{prefix}-wire")];
    ensure!(
        wire["IPAddress"].as_str().is_some_and(|s| !s.is_empty())
            && wire["IPAMConfig"]["IPv4Address"] == wire["IPAddress"]
            && wire["MacAddress"].as_str().is_some_and(|s| !s.is_empty()),
        "agent missing fixed Wire bridge IP or MAC"
    );
    for settings in networks
        .as_object_mut()
        .context("missing agent networks")?
        .values_mut()
    {
        settings
            .as_object_mut()
            .context("invalid network endpoint")?
            .retain(|key, _| {
                matches!(
                    key.as_str(),
                    "IPAMConfig" | "MacAddress" | "Aliases" | "Links" | "DriverOpts"
                )
            });
    }
    let mut spec = json!({"Image":image, "Entrypoint":["/basedef"], "Cmd":["agent"]});
    for field in ["Env", "Labels", "ExposedPorts", "User"] {
        spec[field] = old["Config"][field].take();
    }
    // Includes the original binds, capabilities, restart policy and port bindings.
    spec["HostConfig"] = old["HostConfig"].take();
    spec["NetworkingConfig"]["EndpointsConfig"] = networks;
    Ok(spec)
}

impl Agent<'_> {
    fn owns(&self, container: &Value, kind: &str) -> bool {
        let labels = &container["Config"]["Labels"];
        labels["basedef.base"] == self.base
            && labels["basedef.host"] == self.host
            && labels["basedef.component"] == kind
    }

    async fn current(&self) -> Result<Value> {
        let c = self
            .docker
            .inspect(&self.name)
            .await?
            .context("missing enrolled Host agent")?;
        ensure!(
            c["Name"] == format!("/{}", self.name) && self.owns(&c, "agent"),
            "{} is not the managed agent for Host {}",
            self.name,
            self.host
        );
        let state = &c["State"];
        ensure!(
            state["Running"] == true && state["Restarting"] != true && state["Paused"] != true,
            "Host agent is not running"
        );
        Ok(c)
    }

    async fn check_state(&self, old: &Value) -> Result<()> {
        ensure!(
            old["HostConfig"]["AutoRemove"] != true,
            "cannot back up an auto-removed agent"
        );
        let mounts = old["Mounts"].as_array().context("agent missing mounts")?;
        let volume = format!("{}-state", self.prefix);
        ensure!(
            mounts.iter().any(|m| m["Type"] == "volume"
                && m["Name"] == volume
                && m["Destination"] == "/state"
                && m["RW"] == true),
            "agent missing writable {volume} volume at /state"
        );
        const SOCKET: &str = "/var/run/docker.sock";
        ensure!(
            mounts.iter().any(|m| m["Type"] == "bind"
                && m["Source"] == SOCKET
                && m["Destination"] == SOCKET
                && m["RW"] == true),
            "agent missing Docker socket bind"
        );

        // Identity can generate absent keys. Check existence without downloading
        // any enrollment or key material, even if the live agent still serves RPC.
        let path = format!("/containers/{}/archive", id(old)?);
        for file in ["/state/host.json", "/state/control.key", "/state/wire.key"] {
            self.docker
                .request(Method::HEAD, &path)
                .query(&[("path", file)])
                .send()
                .await?
                .error_for_status()
                .with_context(|| format!("missing or inaccessible agent state: {file}"))?;
        }
        Ok(())
    }

    async fn identity(&self, container: &str, starting: bool) -> Result<()> {
        let request = serde_json::to_vec(&Request::Identity)?;
        let reply = timeout(Duration::from_secs(60), async {
            loop {
                let result = self
                    .docker
                    .exec_input(container, &["/basedef", "internal-rpc"], &request)
                    .await;
                if !starting || result.is_ok() {
                    return result;
                }
                // Docker start returns before the local control socket is bound.
                ensure!(
                    self.current().await?["Id"] == container,
                    "agent changed during startup"
                );
                sleep(Duration::from_millis(200)).await;
            }
        })
        .await
        .context("timed out waiting for Host agent identity")??;
        let mut fields = std::str::from_utf8(&reply)?.split_whitespace();
        ensure!(
            fields.next() == Some(self.host),
            "unexpected enrolled Host name"
        );
        ensure!(
            fields.next() == Some(self.endpoint),
            "pinned control key changed"
        );
        ensure!(fields.next() == Some(self.wire), "pinned Wire key changed");
        ensure!(fields.next().is_none(), "unexpected Host identity response");
        Ok(())
    }

    async fn rename(&self, container: &str, to: &str) -> Result<()> {
        self.docker
            .request(Method::POST, &format!("/containers/{container}/rename"))
            .query(&[("name", to)])
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    // Never ask Docker to remove volumes, even on rollback.
    async fn remove(&self, container: &str, force: bool) -> Result<()> {
        self.docker
            .request(Method::DELETE, &format!("/containers/{container}"))
            .query(&[("force", force)])
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    // Only userspace Tailscale joins the agent's namespace. Leave independent
    // transports (including WireGuard) and every other namespace alone.
    async fn check_helper(&self, container: &str, retire: bool) -> Result<()> {
        let transport = format!("{}-wire-transport", self.prefix);
        if let Some(helper) = self.docker.inspect(&transport).await?
            && helper["HostConfig"]["NetworkMode"] == format!("container:{container}")
        {
            ensure!(
                self.owns(&helper, "wire")
                    && helper["Config"]["Labels"]["basedef.wire"] == self.prefix,
                "refusing to remove unrelated container {transport}"
            );
            let helper = id(&helper)?;
            if retire {
                self.remove(helper, true).await?;
            }
        }
        Ok(())
    }

    async fn stop(&self, container: &str) -> Result<()> {
        self.docker.stop(container, 4).await?;
        // Re-inspect once the supervisor cannot race us by recreating it.
        self.check_helper(container, true).await
    }

    async fn start(&self, container: &str) -> Result<()> {
        self.docker.start(container).await?;
        self.identity(container, true).await?;
        ensure!(
            self.current().await?["Id"] == container,
            "agent changed during startup"
        );
        Ok(())
    }

    async fn restore(&self, old: &str, new: &str, backup: &str) -> Result<()> {
        self.stop(new).await?;
        self.remove(new, false).await?;
        // A failed stop or rename may still have left the original name in place.
        let original = self
            .docker
            .inspect(old)
            .await?
            .context("original agent is missing")?;
        if original["Name"] == format!("/{backup}") {
            self.rename(old, &self.name).await?;
        } else {
            ensure!(
                original["Name"] == format!("/{}", self.name),
                "original agent was renamed externally"
            );
            if original["State"]["Running"] != true {
                // A lost stop response can leave the old namespace pinned too.
                self.check_helper(old, true).await?;
            }
        }
        self.start(old).await
    }
}

pub(crate) async fn replace(
    base: &str,
    name: &str,
    endpoint: &str,
    wire: &str,
    image: &str,
) -> Result<()> {
    ensure!(
        !super::ci_auth(),
        "CI Deploy credentials cannot use host upgrade"
    );
    ensure!(
        manifest::label(base) && base.len() <= 50 && manifest::label(name),
        "invalid Base or Host name"
    );
    ensure!(
        endpoint.parse::<iroh::EndpointId>().is_ok()
            && wire.parse::<iroh::EndpointId>().is_ok()
            && endpoint != wire,
        "Host upgrade requires distinct pinned control and Wire keys"
    );
    ensure!(image_id(image), "expected immutable Docker image ID");
    let agent = Agent {
        docker: Docker::new()?,
        base,
        host: name,
        endpoint,
        wire,
        prefix: format!("bd-{base}"),
        name: format!("bd-{base}-agent"),
    };
    let backup = format!("{}-previous", agent.name);
    let stage = format!("{}-next", agent.name);
    for reserved in [&stage, &backup] {
        ensure!(
            agent.docker.inspect(reserved).await?.is_none(),
            "upgrade in progress or interrupted: {reserved} already exists"
        );
    }
    let current = agent.current().await?;
    let old = id(&current)?.to_owned();
    ensure!(
        current["Image"].as_str().is_some_and(image_id),
        "missing or invalid current agent image ID"
    );
    agent.check_state(&current).await?;
    agent
        .identity(&old, false)
        .await
        .context("verify enrolled Host identity")?;
    if current["Image"] == image {
        println!(
            "agent already running basedef {}",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    }

    // Docker atomically reserves the staging name. Recheck our snapshot after
    // acquiring it: another upgrade could have advanced to the backup name.
    let new = agent
        .docker
        .create(&stage, replacement(current, &agent.prefix, image)?)
        .await?;
    ensure!(digest(&new) && new != old, "invalid staged agent ID");
    let mut switching = false;
    let result = async {
        ensure!(
            agent.docker.inspect(&backup).await?.is_none() && agent.current().await?["Id"] == old,
            "another upgrade changed the agent during staging"
        );
        agent.check_helper(&old, false).await?;
        switching = true;
        agent.stop(&old).await?;
        agent.rename(&old, &backup).await?;
        agent.rename(&new, &agent.name).await?;
        agent.start(&new).await
    }
    .await;
    if let Err(err) = result {
        if !switching {
            agent
                .remove(&new, false)
                .await
                .with_context(|| format!("{err:#}; failed to remove staged agent {stage}"))?;
            return Err(err);
        }
        agent.restore(&old, &new, &backup).await.with_context(|| {
            format!("agent upgrade failed: {err:#}; rollback failed for original agent {old}")
        })?;
        bail!("agent upgrade failed: {err:#}; previous agent restored");
    }
    agent
        .remove(&old, false)
        .await
        .with_context(|| format!("new agent verified but failed to remove backup {backup}"))?;
    println!("agent upgraded to basedef {}", env!("CARGO_PKG_VERSION"));
    Ok(())
}
