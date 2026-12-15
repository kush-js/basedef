//! One persistent, independently paired Deadbolt device per Base and Host.
//! The daemon and all clients run in the same container. Only the agent holds
//! its unattended unlock key, on a different volume from the sealed store.

use std::io::ErrorKind;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::Mutex;
use tokio::time::{sleep, timeout};

use crate::Context;

// Anomaly's https://anoma.ly/release/deadbolt/cli/dev.json, source revision
// 65d57e5f84bf799c1d5aa1cfc95f91c20f48af3e. Upgrade the protocol with the pins.
const VERSION: &str = "0.0.0-dev-358";
const PROTOCOL: u32 = 48;
const RELEASE_LABEL: &str = "basedef.deadbolt.sha256";
pub(super) const KEY_FILE: &str = "deadbolt.key";
const DAEMON: &str = "/deadbolt";
const SOCKET: &str = "/run/deadbolt/daemon.sock";
static LIFECYCLE: Mutex<()> = Mutex::const_new(());
static PAIRING: Mutex<()> = Mutex::const_new(());

pub(super) fn validate_path(path: &str) -> Result<()> {
    const EXPECTED: &str =
        "expected deadbolt://[vault/]item/field, with / and % in names percent-encoded";
    ensure!(matches!(path.split('/').count(), 2 | 3), EXPECTED);
    for name in path.split('/') {
        ensure!(!name.trim().is_empty(), EXPECTED);
        if !name.contains('%') {
            continue;
        }
        let mut parts = name.split('%');
        let mut bytes = Vec::with_capacity(name.len());
        bytes.extend_from_slice(parts.next().unwrap_or_default().as_bytes());
        for escaped in parts {
            let (digits, rest) = escaped.split_at_checked(2).context(EXPECTED)?;
            ensure!(digits.bytes().all(|d| d.is_ascii_hexdigit()), EXPECTED);
            bytes.push(u8::from_str_radix(digits, 16)?);
            bytes.extend_from_slice(rest.as_bytes());
        }
        let decoded = std::str::from_utf8(&bytes).map_err(|_| anyhow!(EXPECTED))?;
        ensure!(
            !decoded.trim().is_empty() && !decoded.chars().any(char::is_control),
            EXPECTED
        );
    }
    Ok(())
}

struct Release {
    arch: &'static str,
    sha256: &'static str,
    size: usize,
}

impl Release {
    fn pinned() -> Result<Self> {
        Ok(match std::env::consts::ARCH {
            "x86_64" => Self {
                arch: "x64",
                sha256: "346828e8f4dff69d619a447497f44106fd683c91d4a946dabbb7d490d4101b09",
                size: 14_657_006,
            },
            "aarch64" => Self {
                arch: "arm64",
                sha256: "26672f33a49d88e8b4a2ef9969d948e05ec5a7319b618d3db14864c7abc2f103",
                size: 13_233_438,
            },
            _ => bail!("Deadbolt requires a Linux amd64 or arm64 Host"),
        })
    }

    fn verify(&self, archive: &[u8]) -> Result<()> {
        ensure!(
            archive.len() == self.size && hex::encode(Sha256::digest(archive)) == self.sha256,
            "Deadbolt archive failed size or SHA-256 verification"
        );
        Ok(())
    }

    async fn download(&self) -> Result<Vec<u8>> {
        let url = format!(
            "https://anoma.ly/release/deadbolt/files/{}/deadbolt-{VERSION}-linux-{}-musl.tar.gz",
            self.sha256, self.arch
        );
        let response = reqwest::Client::builder()
            .https_only(true)
            .timeout(Duration::from_secs(120))
            .build()?
            .get(url)
            .send()
            .await?
            .error_for_status()?;
        let archive = super::body(response, self.size).await?;
        self.verify(&archive)?;
        Ok(archive)
    }
}

async fn installed(ctx: &Context) -> Result<Option<Value>> {
    let name = ctx.component("deadbolt");
    let container = ctx.docker.inspect(&name).await?;
    if let Some(container) = &container {
        let labels = &container["Config"]["Labels"];
        ensure!(
            labels[RELEASE_LABEL].is_string()
                && ctx
                    .labels("deadbolt")
                    .as_object()
                    .is_some_and(|expected| expected.iter().all(|(k, v)| labels.get(k) == Some(v))),
            "container {name} is not a basedef Deadbolt sidecar"
        );
    }
    Ok(container)
}

fn container_id(container: &Value) -> Result<&str> {
    container["Id"]
        .as_str()
        .context("Docker did not return a container ID")
}

async fn start(ctx: &Context) -> Result<String> {
    let release = Release::pinned()?;
    let existing = installed(ctx).await?;
    if let Some(container) = &existing {
        // A `created` container may be left by an interrupted archive upload.
        // Never run it until the entire verified archive has been installed.
        if container["Config"]["Labels"][RELEASE_LABEL] == release.sha256
            && container["State"]["Status"] != "created"
        {
            let id = container_id(container)?;
            if container["State"]["Running"] != true {
                ctx.docker.start(id).await?;
            }
            return Ok(id.to_owned());
        }
    }
    // Fetch before stopping an older sidecar. The agent image provides the
    // private join helper, but none of its mounts or credentials are inherited.
    let archive = release
        .download()
        .await
        .context("provisioning pinned Deadbolt release")?;
    let agent = ctx
        .docker
        .inspect(&ctx.agent)
        .await?
        .context("agent container not found")?;
    let image = agent["Image"].as_str().context("agent image not found")?;
    if let Some(container) = existing {
        let id = container_id(&container)?;
        if container["State"]["Running"] == true {
            ctx.docker.stop(id, 10).await?;
        }
        ctx.docker.remove(id).await?;
    }
    let mut labels = ctx.labels("deadbolt");
    labels[RELEASE_LABEL] = release.sha256.into();
    let config = json!({
        "Image": image, "Labels": labels, "Entrypoint": [DAEMON], "Cmd": ["daemon"],
        "User": "0:0", "WorkingDir": "/",
        "Env": ["HOME=/vault", "XDG_RUNTIME_DIR=/run", "DEADBOLT_NO_UPDATE_CHECK=1", "DEADBOLT_NO_UI=1"],
        "HostConfig": {
            "NetworkMode": "bridge", "RestartPolicy": {"Name": "unless-stopped"},
            "Binds": [format!("{}:/vault", ctx.component("deadbolt-state"))],
            "Tmpfs": {"/run": "rw,nosuid,nodev,noexec,mode=0700", "/tmp": "rw,nosuid,nodev,noexec,mode=1777"},
            "LogConfig": {"Type": "none"}, "CapDrop": ["ALL"], "SecurityOpt": ["no-new-privileges"]
        }
    });
    let id = ctx
        .docker
        .create(&ctx.component("deadbolt"), config)
        .await?;
    // The pinned musl tarball contains just `deadbolt` (0755). Docker accepts
    // gzip tar archives directly, avoiding extraction on the agent filesystem.
    ctx.docker
        .request(
            reqwest::Method::PUT,
            &format!("/containers/{id}/archive?path=%2F"),
        )
        .header(reqwest::header::CONTENT_TYPE, "application/x-tar")
        .body(archive)
        .send()
        .await?
        .error_for_status()
        .context("installing Deadbolt in sidecar")?;
    ctx.docker.start(&id).await?;
    Ok(id)
}

#[derive(Deserialize)]
struct Status {
    protocol: u32,
    initialized: bool,
    unlocked: bool,
    unlock_timeout_secs: Option<u64>,
    peers_online: usize,
    peers: usize,
    vaults: Vec<Vault>,
}

#[derive(Deserialize)]
struct Vault {
    member: bool,
    error: Option<String>,
}

async fn daemon_status(ctx: &Context, id: &str) -> Result<Status> {
    // Docker's running bit precedes the control socket. Unlike `read`, this
    // diagnostic does not start a second daemon if PID 1 is still starting.
    let bytes = timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(out) = ctx
                .docker
                .exec(id, &[DAEMON, "debug", "daemon", "status", "--json"])
                .await
            {
                break out;
            }
            sleep(Duration::from_millis(150)).await;
        }
    })
    .await
    .context("Deadbolt daemon did not become ready")?;
    let status: Status =
        serde_json::from_slice(&bytes).map_err(|_| anyhow!("invalid Deadbolt daemon status"))?;
    ensure!(
        status.protocol == PROTOCOL,
        "incompatible Deadbolt daemon protocol"
    );
    Ok(status)
}

pub(super) async fn status(ctx: &Context) -> Result<String> {
    let Some(container) = installed(ctx).await? else {
        return Ok("Deadbolt not provisioned".into());
    };
    if container["State"]["Running"] != true {
        return Ok("Deadbolt stopped".into());
    }
    let state = daemon_status(ctx, container_id(&container)?).await?;
    Ok(if !state.initialized {
        "Deadbolt running, unpaired".into()
    } else if !state.unlocked {
        "Deadbolt running, locked".into()
    } else {
        let available = state
            .vaults
            .iter()
            .filter(|v| v.member && v.error.is_none())
            .count();
        format!(
            "Deadbolt unlocked, {available}/{} vaults available, {}/{} peers online",
            state.vaults.len(),
            state.peers_online,
            state.peers
        )
    })
}

fn device_key(ctx: &Context, first_pair: bool) -> Result<String> {
    let path = ctx.root.join(KEY_FILE);
    match std::fs::read_to_string(&path) {
        Ok(key) => {
            ensure!(
                key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid agent Deadbolt key"
            );
            Ok(key)
        }
        Err(err) if first_pair && err.kind() == ErrorKind::NotFound => {
            let key = hex::encode(rand::random::<[u8; 32]>());
            // Commit before the invitation is spent, never replace an existing
            // device's key if the state volume has become unavailable.
            crate::save(&path, key.as_bytes())?;
            Ok(key)
        }
        Err(err) => Err(err).context("restore the Deadbolt key in the agent state volume"),
    }
}

async fn unlock(ctx: &Context, id: &str, mut key: String) -> Result<()> {
    key.push('\n');
    ctx.docker
        .exec_input(
            id,
            &[DAEMON, "--passphrase-stdin", "unlock", "--timeout", "never"],
            key.as_bytes(),
        )
        .await
        .map_err(|_| anyhow!("Deadbolt unlock failed; check the agent key and vault volumes"))?;
    Ok(())
}

/// A new, unpaired daemon is a normal bootstrap state: control must remain
/// available for the operator to explicitly pair it.
pub(super) async fn ready(ctx: &Context) -> Result<(String, bool)> {
    let _guard = LIFECYCLE.lock().await;
    let id = start(ctx).await?;
    let state = daemon_status(ctx, &id).await?;
    if state.initialized && (!state.unlocked || state.unlock_timeout_secs.is_some()) {
        unlock(ctx, &id, device_key(ctx, false)?).await?;
    }
    Ok((id, state.initialized))
}

pub(super) async fn read(ctx: &Context, reference: &str) -> Result<String> {
    let (id, paired) = ready(ctx).await?;
    ensure!(
        paired,
        "Deadbolt is unpaired; pair this Host with a vault device"
    );
    let canonical = reference
        .strip_prefix("secret://")
        .map(|path| format!("deadbolt://{path}"));
    let reference = canonical.as_deref().unwrap_or(reference);
    let value = ctx
        .docker
        .exec(&id, &[DAEMON, "read", "--no-newline", reference])
        .await
        .map_err(|_| {
            anyhow!("Deadbolt could not read the text field; check the reference and vault sync")
        })?;
    String::from_utf8(value).map_err(|_| anyhow!("Deadbolt field is not UTF-8"))
}

#[derive(Serialize, Deserialize)]
struct Invitation<'a> {
    code: &'a str,
    device_name: &'a str,
    passphrase: Option<&'a str>,
}

fn validate_code(code: &str) -> Result<()> {
    ensure!(
        code.len() <= 128
            && code
                .bytes()
                .all(|b| b.is_ascii_alphabetic() || matches!(b, b' ' | b'-'))
            && code.split([' ', '-']).filter(|s| !s.is_empty()).count() == 4,
        "expected the four-word code from `deadbolt devices add`"
    );
    Ok(())
}

pub(super) async fn pair(ctx: &Context, code: &str) -> Result<()> {
    let code = code.trim();
    validate_code(code)?;
    let _guard = PAIRING
        .try_lock()
        .context("Deadbolt pairing is already in progress")?;
    let (id, paired) = ready(ctx).await?;
    let key = if paired {
        None
    } else {
        Some(device_key(ctx, true)?)
    };
    let device_name = format!("{}-{}", ctx.prefix, ctx.host);
    let mut input = serde_json::to_vec(&Invitation {
        code,
        device_name: &device_name,
        passphrase: key.as_deref(),
    })?;
    input.push(b'\n');
    ctx.docker
        .exec_input(&id, &["/basedef", "deadbolt-join"], &input)
        .await
        .map_err(|_| {
            anyhow!("Deadbolt pairing failed; keep the inviting device online and use a fresh code")
        })?;
    if let Some(key) = key {
        // A first join starts a session with Deadbolt's default idle timeout.
        unlock(ctx, &id, key)
            .await
            .context("paired; failed to enable unattended sync")?;
    }
    Ok(())
}

/// Hidden sidecar command. The upstream `join` CLI takes the one-time code in
/// argv. Use its pinned, newline-delimited daemon protocol instead, and never
/// print the invitation, the joined event, or daemon-supplied error text.
pub async fn deadbolt_join() -> Result<()> {
    let mut input = Vec::new();
    BufReader::new(tokio::io::stdin().take(2048))
        .read_until(b'\n', &mut input)
        .await?;
    let invitation: Invitation<'_> =
        serde_json::from_slice(&input).map_err(|_| anyhow!("invalid pairing request"))?;
    validate_code(invitation.code)?;
    #[derive(Serialize)]
    struct Join<'a> {
        v: u32,
        cmd: &'static str,
        #[serde(flatten)]
        invitation: Invitation<'a>,
    }
    let mut command = serde_json::to_vec(&Join {
        v: PROTOCOL,
        cmd: "join",
        invitation,
    })?;
    command.push(b'\n');
    let mut socket = UnixStream::connect(SOCKET).await?;
    socket.write_all(&command).await?;
    // An EOF from the client cancels pairing, so keep both halves of the
    // connection open through the intermediate `joined` notification.
    timeout(Duration::from_secs(310), joined(socket))
        .await
        .context("Deadbolt pairing timed out")?
}

async fn joined(socket: impl tokio::io::AsyncRead + Unpin) -> Result<()> {
    let mut lines = BufReader::new(socket.take(64 * 1024)).lines();
    while let Some(line) = lines.next_line().await? {
        let msg: Value =
            serde_json::from_str(&line).map_err(|_| anyhow!("invalid Deadbolt reply"))?;
        match msg["type"].as_str() {
            Some("event") if msg["event"]["passphrase"] != true => continue,
            Some("ok") if msg["reply"]["reply"] == "vault" => return Ok(()),
            _ => bail!("Deadbolt refused pairing"),
        }
    }
    bail!("Deadbolt closed the pairing connection")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_corrupt_or_truncated_archives() {
        let build = Release {
            arch: "x64",
            size: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        };
        assert!(build.verify(b"abc").is_ok());
        assert!(build.verify(b"abd").is_err());
        assert!(build.verify(b"ab").is_err());
    }

    #[test]
    fn pairing_reuses_the_device_key_and_never_replaces_corrupt_state() -> Result<()> {
        use std::{fs, os::unix::fs::PermissionsExt};

        let tmp = tempfile::tempdir()?;
        let ctx = crate::agent::test_context(tmp.path())?;
        let path = ctx.root.join(KEY_FILE);
        let key = device_key(&ctx, true)?;
        assert_eq!(hex::decode(&key)?.len(), 32);
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o077, 0);
        assert_eq!(device_key(&ctx, true)?, key);
        assert_eq!(device_key(&ctx, false)?, key);

        let corrupt = "sentinel".repeat(8);
        fs::write(&path, &corrupt)?;
        for first_pair in [false, true] {
            let error = device_key(&ctx, first_pair).unwrap_err();
            assert!(!format!("{error:#}").contains("sentinel"));
        }
        assert_eq!(fs::read_to_string(&path)?, corrupt);

        fs::remove_file(&path)?;
        let error = device_key(&ctx, false).unwrap_err();
        assert!(error.to_string().contains("restore"), "{error}");
        assert!(!path.try_exists()?);
        Ok(())
    }

    #[tokio::test]
    async fn admission_is_not_success_until_the_daemon_saves_the_vault() {
        let admitted = "{\"type\":\"event\",\"event\":{\"passphrase\":false}}\n";
        assert!(joined(admitted.as_bytes()).await.is_err());
        let rejected = format!("{admitted}{{\"type\":\"error\",\"message\":\"sentinel\"}}\n");
        let error = joined(rejected.as_bytes()).await.unwrap_err();
        assert!(!format!("{error:#}").contains("sentinel"));
        let saved = format!("{admitted}{{\"type\":\"ok\",\"reply\":{{\"reply\":\"vault\"}}}}\n");
        joined(saved.as_bytes()).await.unwrap();
    }
}
