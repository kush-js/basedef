//! Runs on the target Engine. In particular, the enrolled environment never
//! passes through the operator's CLI, a command line, or a line-based env file.

mod layout;

use crate::{agent::handoff::Action, docker::Docker, manifest, rpc::Request};
use anyhow::{Context as _, Result, bail, ensure};
use reqwest::{Method, StatusCode};
use serde_json::Value;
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
    board: String,
    stage: String,
    backup: String,
}

#[derive(PartialEq)]
enum Phase {
    Preparing,
    Pausing,
    Activating,
}

struct Handoff {
    old: String,
    new: String,
    // Never put an existing Switchboard here. Only a container created by
    // this transaction may be removed during migration rollback.
    migration: Option<String>,
    phase: Phase,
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

fn running(c: &Value) -> bool {
    let state = &c["State"];
    state["Running"] == true && state["Restarting"] != true && state["Paused"] != true
}

impl Agent<'_> {
    fn owns(&self, container: &Value, kind: &str) -> bool {
        let labels = &container["Config"]["Labels"];
        labels["basedef.base"] == self.base
            && labels["basedef.host"] == self.host
            && labels["basedef.component"] == kind
    }

    fn managed(&self, c: &Value, name: &str, kind: &str, command: &str) -> Result<()> {
        ensure!(
            c["Name"] == format!("/{name}")
                && self.owns(c, kind)
                && c["Path"] == "/basedef"
                && c["Args"]
                    .as_array()
                    .is_some_and(|a| a.len() == 1 && a[0] == command),
            "{name} is not the managed {kind} for Host {}",
            self.host
        );
        ensure!(
            c["Image"].as_str().is_some_and(image_id),
            "missing or invalid {kind} image ID"
        );
        ensure!(running(c), "{name} is not running");
        self.mounts(c)
    }

    async fn worker(&self, name: &str) -> Result<Value> {
        let c = self
            .docker
            .inspect(name)
            .await?
            .with_context(|| format!("missing Host agent {name}"))?;
        self.managed(&c, name, "agent", "agent")?;
        Ok(c)
    }

    async fn switchboard(&self) -> Result<Option<String>> {
        let Some(board) = self.docker.inspect(&self.board).await? else {
            return Ok(None);
        };
        self.managed(&board, &self.board, "switchboard", "internal-switchboard")?;
        layout::check_networks(&board, &self.prefix, true)?;
        Ok(Some(id(&board)?.to_owned()))
    }

    fn mounts(&self, old: &Value) -> Result<()> {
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

        Ok(())
    }

    // Identity can generate absent keys. Check existence without downloading
    // any enrollment or key material, even if the live agent still serves RPC.
    async fn require_file(&self, container: &str, file: &str) -> Result<()> {
        self.docker
            .request(Method::HEAD, &format!("/containers/{container}/archive"))
            .query(&[("path", file)])
            .send()
            .await?
            .error_for_status()
            .with_context(|| format!("missing or inaccessible agent state: {file}"))?;
        Ok(())
    }

    async fn command(&self, container: &str, command: Action) -> Result<()> {
        let request = serde_json::to_vec(&command)?;
        timeout(
            Duration::from_secs(60),
            self.docker
                .exec_input(container, &["/basedef", "internal-rpc"], &request),
        )
        .await
        .with_context(|| format!("timed out waiting for {command:?}"))?
        .with_context(|| format!("Host agent rejected {command:?}"))?;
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
                // A standby is not yet the canonical agent. Follow its immutable
                // ID while Docker start races the local control socket bind.
                ensure!(
                    self.docker
                        .inspect(container)
                        .await?
                        .as_ref()
                        .is_some_and(running),
                    "agent exited during startup"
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
        let response = self
            .docker
            .request(Method::DELETE, &format!("/containers/{container}"))
            .query(&[("force", force)])
            .send()
            .await?;
        if response.status() != StatusCode::NOT_FOUND {
            response.error_for_status()?;
        }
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

    async fn stop_network_owner(&self, container: &str) -> Result<()> {
        self.docker.stop(container, 4).await?;
        // Re-inspect once the supervisor cannot race us by recreating it.
        self.check_helper(container, true).await
    }

    async fn staged(&self, name: &str, expected: &str, image: &str) -> Result<()> {
        let created = self
            .docker
            .inspect(name)
            .await?
            .with_context(|| format!("missing staged container {name}"))?;
        ensure!(
            id(&created)? == expected
                && created["Image"] == image
                && created["State"]["Status"] == "created",
            "unexpected staged container or image for {name}"
        );
        Ok(())
    }

    async fn candidate(&self, name: &str, expected: &str, image: &str) -> Result<()> {
        let worker = self.worker(name).await?;
        ensure!(
            id(&worker)? == expected && worker["Image"] == image,
            "replacement agent or image changed during upgrade"
        );
        layout::check_networks(&worker, &self.prefix, false)
    }

    async fn cutover(
        &self,
        swap: &mut Handoff,
        image: &str,
        live: Option<&str>,
        migration_spec: Option<Value>,
    ) -> Result<()> {
        // Docker atomically reserved the staging name. Another upgrade might
        // have reached its backup name between our initial check and create.
        ensure!(
            self.docker.inspect(&self.backup).await?.is_none()
                && id(&self.worker(&self.name).await?)? == swap.old
                && self.switchboard().await?.as_deref() == live,
            "another upgrade changed the Host during staging"
        );
        self.staged(&self.stage, &swap.new, image).await?;
        self.docker
            .put(&swap.new, "/.basedef-standby", &[], 0o600)
            .await?;

        if let Some(spec) = migration_spec {
            // Reserve both new containers before interrupting the legacy
            // namespace. No new Wire listener can start until it is released.
            self.check_helper(&swap.old, false).await?;
            let board = self.docker.create(&self.board, spec).await?;
            ensure!(
                digest(&board) && board != swap.old && board != swap.new,
                "invalid Switchboard ID"
            );
            let board = swap.migration.insert(board);
            self.staged(&self.board, board, image).await?;
            swap.phase = Phase::Pausing;
            self.stop_network_owner(&swap.old).await?;
            self.docker.start(board).await?;
        }

        self.docker.start(&swap.new).await?;
        self.identity(&swap.new, true).await?;
        self.command(&swap.new, Action::Standby).await?;
        self.candidate(&self.stage, &swap.new, image).await?;
        let board = live
            .or(swap.migration.as_deref())
            .context("missing Switchboard")?;
        ensure!(
            self.switchboard().await?.as_deref() == Some(board),
            "Switchboard changed during preflight"
        );

        if live.is_some() {
            ensure!(
                id(&self.worker(&self.name).await?)? == swap.old,
                "enrolled agent changed during preflight"
            );
            self.command(&swap.old, Action::Active).await?;
            // A lost response can leave the original quiesced. Resume it on
            // any error from here on, but never on a failed standby preflight.
            swap.phase = Phase::Pausing;
            self.command(&swap.old, Action::Quiesce)
                .await
                .context("could not pause Host agent; check for an active Deploy")?;
        }
        self.rename(&swap.old, &self.backup).await?;
        self.rename(&swap.new, &self.name).await?;
        swap.phase = Phase::Activating;
        self.command(&swap.new, Action::Activate).await?;
        self.command(&swap.new, Action::Active).await?;
        self.identity(&swap.new, false).await?;
        self.candidate(&self.name, &swap.new, image).await?;
        ensure!(
            self.switchboard().await?.as_deref() == Some(board),
            "Switchboard changed during activation"
        );
        Ok(())
    }

    async fn restore(&self, swap: &Handoff) -> Result<()> {
        if swap.phase == Phase::Preparing {
            if let Some(board) = &swap.migration {
                self.remove(board, false).await?;
            }
            return self.remove(&swap.new, true).await;
        }
        // An activation reply may be lost after control started serving. Drain
        // accepted writes and fence the replacement before resuming the original.
        if swap.phase == Phase::Activating {
            if self.command(&swap.new, Action::Active).await.is_ok() {
                self.command(&swap.new, Action::Quiesce).await?;
            }
            self.docker.stop(&swap.new, 4).await?;
        }
        self.remove(&swap.new, swap.phase != Phase::Activating)
            .await?;
        if let Some(board) = &swap.migration {
            self.stop_network_owner(board).await?;
            self.remove(board, false).await?;
        }

        let original = self
            .docker
            .inspect(&swap.old)
            .await?
            .context("original agent is missing")?;
        ensure!(
            id(&original)? == swap.old && self.owns(&original, "agent"),
            "original agent ownership changed"
        );
        if original["Name"] == format!("/{}", self.backup) {
            self.rename(&swap.old, &self.name).await?;
        } else {
            ensure!(
                original["Name"] == format!("/{}", self.name),
                "original agent was renamed externally"
            );
        }
        let restart = !running(&original);
        if restart {
            if swap.migration.is_some() {
                // A lost stop response can leave a legacy namespace pinned.
                self.check_helper(&swap.old, true).await?;
            }
            self.docker.start(&swap.old).await?;
        }
        self.identity(&swap.old, restart).await?;
        if swap.migration.is_none() {
            self.command(&swap.old, Action::Activate).await?;
            self.command(&swap.old, Action::Active).await?;
        }
        ensure!(
            id(&self.worker(&self.name).await?)? == swap.old,
            "original agent changed during rollback"
        );
        Ok(())
    }

    async fn upgrade(&self, image: &str) -> Result<()> {
        for reserved in [&self.stage, &self.backup] {
            ensure!(
                self.docker.inspect(reserved).await?.is_none(),
                "upgrade in progress or interrupted: {reserved} already exists"
            );
        }
        let current = self.worker(&self.name).await?;
        let old = id(&current)?.to_owned();
        let live = self.switchboard().await?;
        layout::check_networks(&current, &self.prefix, live.is_none())?;
        for file in ["/state/host.json", "/state/control.key", "/state/wire.key"] {
            self.require_file(&old, file).await?;
        }
        if live.is_none() {
            // A missing Switchboard alone is never permission to stop a
            // modern worker. Only the legacy owner has both Wire and this socket.
            self.require_file(&old, "/state/control.sock").await?;
        } else {
            self.command(&old, Action::Active).await?;
        }
        self.identity(&old, false)
            .await
            .context("verify enrolled Host identity")?;
        if live.is_some() && current["Image"] == image {
            println!(
                "agent already running basedef {}",
                env!("CARGO_PKG_VERSION")
            );
            return Ok(());
        }

        let (spec, migration) = layout::replacement(current, &self.prefix, image, live.is_none())?;
        let new = self.docker.create(&self.stage, spec).await?;
        ensure!(digest(&new) && new != old, "invalid staged agent ID");
        let mut swap = Handoff {
            old,
            new,
            migration: None,
            phase: Phase::Preparing,
        };
        if let Err(err) = self
            .cutover(&mut swap, image, live.as_deref(), migration)
            .await
        {
            self.restore(&swap).await.with_context(|| {
                format!(
                    "agent upgrade failed: {err:#}; rollback failed for original agent {}",
                    swap.old
                )
            })?;
            if swap.phase == Phase::Preparing {
                return Err(err.context("agent preflight failed; original agent untouched"));
            }
            bail!("agent upgrade failed: {err:#}; previous agent restored");
        }

        // Commit only after the active worker and both live pins have been
        // verified. An interrupted cleanup leaves an inactive backup, not a
        // second writer, and its reserved name blocks another replacement.
        if live.is_some() {
            self.docker.stop(&swap.old, 4).await.with_context(|| {
                format!(
                    "new agent verified but failed to stop backup {}",
                    self.backup
                )
            })?;
        }
        self.remove(&swap.old, false).await.with_context(|| {
            format!(
                "new agent verified but failed to remove backup {}",
                self.backup
            )
        })?;
        if live.is_none() {
            println!("legacy Wire migrated to a stable Switchboard");
        }
        println!("agent upgraded to basedef {}", env!("CARGO_PKG_VERSION"));
        Ok(())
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
        board: format!("bd-{base}-switchboard"),
        stage: format!("bd-{base}-agent-next"),
        backup: format!("bd-{base}-agent-previous"),
    };
    agent.upgrade(image).await
}
