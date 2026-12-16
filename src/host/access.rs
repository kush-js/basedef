//! Optional OpenSSH access. Only the public handoff travels between machines.

use super::{ci_auth, provision};
use crate::{init::PROJECT_DIR, manifest::Manifest, output, report, state};
use anyhow::{Context as _, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use clap::Args;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const DEV: &str = include_str!("../../setup-ssh-dev.sh");
const HOST: &str = include_str!("../../setup-ssh-host.sh");

#[derive(Args)]
pub(crate) struct Options {
    /// Approve the operation, including issuer-wide login and any root-equivalent Docker setup.
    #[arg(long)]
    pub yes: bool,
    /// HTTPS issuer restricted to trusted operators.
    #[arg(long, help_heading = "opkssh + Pigeons")]
    issuer: Option<String>,
    /// Dedicated public OIDC client (default: opkssh).
    #[arg(long, help_heading = "opkssh + Pigeons")]
    client_id: Option<String>,
    /// Existing Linux account for every identity accepted by this OIDC client.
    #[arg(long, help_heading = "opkssh + Pigeons")]
    ssh_user: Option<String>,
}

#[derive(Args)]
pub(crate) struct Login {
    #[command(flatten)]
    pub options: Options,
    /// Use an existing opkssh key and its -cert.pub instead of a browser login.
    #[arg(long, help_heading = "opkssh + Pigeons")]
    identity: Option<PathBuf>,
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Policy {
    issuer: String,
    client_id: String,
    user: String,
}

#[derive(Serialize, Deserialize)]
struct Profile {
    #[serde(flatten)]
    policy: Policy,
    roost: String,
    host_key: String,
}

impl Profile {
    fn check_pins(&self) -> Result<()> {
        ensure!(
            self.roost.len() == 64 && self.roost.parse::<iroh::EndpointId>().is_ok(),
            "invalid Pigeons endpoint in SSH profile"
        );
        ensure!(
            STANDARD.decode(&self.host_key).is_ok_and(
                |key| key.len() == 51 && key.starts_with(b"\0\0\0\x0bssh-ed25519\0\0\0\x20")
            ),
            "expected a public Ed25519 Host key in the SSH profile"
        );
        Ok(())
    }
}

fn selected(hosts: &[String]) -> Result<&str> {
    ensure!(
        !ci_auth(),
        "CI Deploy credentials cannot configure SSH access"
    );
    let [name] = hosts else {
        bail!("select exactly one Host with --host for SSH access")
    };
    Ok(name)
}

fn interactive() -> bool {
    !report::unattended()
        && std::env::var_os("CI").is_none()
        && io::stdin().is_terminal()
        && io::stderr().is_terminal()
}

fn valid_issuer(issuer: &str) -> bool {
    let Some(rest) = issuer.strip_prefix("https://") else {
        return false;
    };
    let mut parts = rest.split('/');
    let authority = parts.next().unwrap();
    let hostname = match authority.split_once(':') {
        Some((host, port)) => {
            if port.starts_with('0')
                || !port.bytes().all(|b| b.is_ascii_digit())
                || port.parse::<u16>().is_err()
            {
                return false;
            }
            host
        }
        None => authority,
    };
    hostname.len() <= 253
        && hostname.split('.').all(crate::manifest::label)
        && parts.all(|s| {
            !matches!(s, "" | "." | "..")
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._~-".contains(&c))
        })
}

fn prompt(question: &str) -> Result<String> {
    eprint!("{question}: ");
    io::stderr().flush()?;
    let mut value = String::new();
    io::stdin().read_line(&mut value)?;
    Ok(value.trim().to_owned())
}

impl Options {
    fn policy(&self, saved: Option<&Profile>) -> Result<Policy> {
        let field =
            |value: &Option<String>, known: Option<&String>, flag: &str| match (value, known) {
                (Some(v), Some(k)) if v != k => {
                    bail!("{flag} conflicts with the trusted SSH profile")
                }
                (Some(v), _) | (None, Some(v)) => Ok(v.clone()),
                _ if flag == "--client-id" => Ok("opkssh".into()),
                _ if interactive() => prompt(if flag == "--issuer" {
                    "OIDC issuer (--issuer), e.g. https://auth.example.org"
                } else {
                    "Existing Linux account (--ssh-user)"
                }),
                _ => bail!("first SSH setup requires {flag}"),
            };
        let p = saved.map(|p| &p.policy);
        let issuer = field(&self.issuer, p.map(|p| &p.issuer), "--issuer")?;
        let user = field(&self.ssh_user, p.map(|p| &p.user), "--ssh-user")?;
        let client_id = field(&self.client_id, p.map(|p| &p.client_id), "--client-id")?;
        // SSH joins arguments into a remote shell command. Only interpolate
        // these restricted fields, never arbitrary URLs or credentials.
        let safe = |s: &str, punctuation: &[u8]| {
            !s.is_empty()
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || punctuation.contains(&c))
        };
        ensure!(
            valid_issuer(&issuer),
            "--issuer must be an HTTPS issuer without credentials, query, fragment or trailing slash"
        );
        ensure!(
            safe(&client_id, b"._-") && !client_id.starts_with('-'),
            "invalid --client-id"
        );
        ensure!(
            user.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
                && safe(&user, b"_-")
                && !user.bytes().any(|c| c.is_ascii_uppercase()),
            "invalid --ssh-user"
        );
        Ok(Policy {
            issuer,
            client_id,
            user,
        })
    }

    fn approve(&self, policy: &Policy, name: &str, action: &str, destination: &str) -> Result<()> {
        if self.yes {
            return Ok(());
        }
        ensure!(
            interactive(),
            "host {action} requires --yes to configure opkssh and Pigeons without a terminal"
        );
        eprintln!(
            "{name}: {destination}. Every identity accepted by {} for {} can sign in as {}.",
            policy.issuer, policy.client_id, policy.user
        );
        match action {
            "setup" => eprintln!(
                "Install/enable Docker if needed, grant root-equivalent Docker access and enroll the agent."
            ),
            "bootstrap" => eprintln!("Enroll the agent through the existing Docker Engine."),
            _ => (),
        }
        ensure!(
            prompt("Type yes to approve")? == "yes",
            "SSH setup cancelled"
        );
        Ok(())
    }

    pub fn cloud_init(self, m: &Manifest, hosts: &[String]) -> Result<()> {
        let name = selected(hosts)?;
        let policy = self.policy(None)?;
        let path = Path::new(PROJECT_DIR).join(format!("{}.{name}.cloud-init.sh", m.base));
        self.approve(
            &policy,
            name,
            "cloud-init",
            "Write Linux SSH user data (includes outbound HTTP ports for sshd_t on SELinux)",
        )?;
        let (header, rest) = HOST
            .split_once("cloud_issuer=")
            .context("missing cloud-init options")?;
        let (_, installer) = rest
            .split_once("\n\n")
            .context("missing cloud-init installer")?;
        state::private_dir(Path::new(PROJECT_DIR))?;
        let mut file = state::private_file(&path)
            .with_context(|| format!("create {} (will not overwrite)", path.display()))?;
        write!(
            file,
            "{header}cloud_issuer='{}'\ncloud_client='{}'\ncloud_user='{}'\n\n{installer}",
            policy.issuer, policy.client_id, policy.user
        )?;
        if report::machine() {
            report::emit(serde_json::json!({"event":"cloud_init", "host":name,"path":path}));
        } else {
            output::progress(format_args!(
                "[{name}] first-boot user data saved to {}",
                path.display()
            ));
        }
        Ok(())
    }
}

fn install_host(uri: &str, policy: &Policy, path: &Path) -> Result<Profile> {
    let args = format!(
        "--issuer {} --client-id {} --ssh-user {}",
        policy.issuer, policy.client_id, policy.user
    );
    let remote = format!(
        "if [ \"$(id -u)\" = 0 ]; then set --; \
         elif command -v sudo >/dev/null && sudo -n true; then set -- sudo -n; \
         elif command -v doas >/dev/null && doas -n true; then set -- doas -n; \
         else exit 77; fi; exec \"$@\" sh -s -- {args} --yes --non-interactive"
    );
    let mut child = provision::ssh(uri)
        .arg(remote)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("starting OpenSSH; install the SSH client on the operator")?;
    let sent = child.stdin.take().unwrap().write_all(HOST.as_bytes());
    let result = child.wait_with_output()?;
    if matches!(result.status.code(), Some(77 | 255)) {
        bail!(
            "{uri}: trusted SSH or non-interactive sudo/doas unavailable. Verify the initial SSH host key and access, or ask a VPS administrator to run `sh setup-ssh-host.sh {args}` as root from the trusted checkout. Save its public JSON line as {} and retry",
            path.display()
        );
    }
    ensure!(
        result.status.success(),
        "{uri}: SSH access installation failed ({}); resolve the Host diagnostic on stderr and retry",
        result.status
    );
    sent.context("sending the Host SSH installer")?;
    let profile: Profile = serde_json::from_slice(&result.stdout)
        .context("expected only the public SSH profile from the Host")?;
    ensure!(
        profile.policy == *policy,
        "Host returned a different SSH access policy"
    );
    Ok(profile)
}

impl Login {
    pub fn require_plain(&self) -> Result<()> {
        ensure!(
            self.options.issuer.is_none()
                && self.options.client_id.is_none()
                && self.options.ssh_user.is_none()
                && self.identity.is_none(),
            "SSH access options require --opkssh or host access"
        );
        Ok(())
    }

    fn developer(
        &self,
        policy: &Policy,
        route: Option<(&str, &Profile)>,
        login: bool,
    ) -> Result<()> {
        ensure!(
            cfg!(unix),
            "automatic SSH access setup requires a macOS or Linux operator"
        );
        let mut cmd = Command::new("bash");
        output::child(&mut cmd);
        cmd.args([
            "-c",
            DEV,
            "setup-ssh-dev.sh",
            "--yes",
            "--issuer",
            &policy.issuer,
            "--client-id",
            &policy.client_id,
        ]);
        if !login || !interactive() {
            cmd.arg("--non-interactive");
        }
        if let Some(key) = &self.identity {
            cmd.arg("--identity").arg(key);
        }
        if let Some((alias, p)) = route {
            cmd.args([
                "--alias",
                alias,
                "--ssh-user",
                &policy.user,
                "--roost",
                &p.roost,
                "--host-key",
                &p.host_key,
            ]);
        } else {
            cmd.arg("--prepare");
        }
        let status = cmd
            .status()
            .context("starting developer setup; install Bash and OpenSSH on the operator")?;
        ensure!(
            status.success(),
            "developer SSH setup failed ({status}); check stderr. For browser login rerun interactively or provide a valid opkssh --identity and matching -cert.pub"
        );
        Ok(())
    }

    /// A verified handoff means cloud-init or a previous operator already
    /// prepared this machine. Never retry through another address on failure.
    pub fn connect(self, m: &mut Manifest, hosts: &[String], action: &str) -> Result<()> {
        let name = selected(hosts)?;
        let address = m.hosts[name].address.as_deref();
        ensure!(
            address != Some("local"),
            "SSH access requires a remote Host, not address: local"
        );
        let dir = Path::new(PROJECT_DIR);
        let path = dir.join(format!("{}.{name}.ssh.json", m.base));
        state::inspect(dir)?;
        let exists = state::inspect(&path)?;
        let profile = if let Some(meta) = &exists {
            ensure!(meta.is_file(), "{} must be a regular file", path.display());
            Some(
                serde_json::from_slice(&fs::read(&path)?)
                    .with_context(|| format!("reading {}", path.display()))?,
            )
        } else if address.is_none() {
            ensure!(
                interactive(),
                "save the trusted public profile from the VPS console (/root/basedef-ssh.json) as {} or set an initial SSH address",
                path.display()
            );
            let json = prompt(
                "Paste the public JSON from /root/basedef-ssh.json via the trusted provider console",
            )?;
            Some(
                serde_json::from_str(json.trim_start_matches("basedef SSH public profile: "))
                    .context("invalid SSH profile")?,
            )
        } else {
            None
        };
        let policy = self.options.policy(profile.as_ref())?;
        let alias = format!("bd-{}-{name}", m.base);
        let login = profile.is_some();
        let profile = if let Some(p) = profile {
            p.check_pins()?;
            self.options.approve(
                &policy,
                name,
                action,
                "Install developer tools and use the saved SSH route",
            )?;
            p
        } else {
            let uri = provision::ssh_uri(address.unwrap())?;
            self.options.approve(
                &policy,
                name,
                action,
                &format!(
                    "Install developer tools, missing utilities and private SSH via {uri} \
                     (includes outbound HTTP ports for sshd_t on SELinux)"
                ),
            )?;
            output::progress(format_args!("[{name}] preparing developer login"));
            self.developer(&policy, None, true)?;
            output::progress(format_args!("[{name}] installing private SSH access"));
            let installed = install_host(&uri, &policy, &path)?;
            installed.check_pins()?;
            installed
        };
        if exists.is_none() {
            state::save(&path, &serde_json::to_vec_pretty(&profile)?)?;
        }
        self.developer(&policy, Some((&alias, &profile)), login)?;
        if report::machine() {
            report::emit(
                serde_json::json!({"event":"access", "host":name,"user":policy.user,"alias":alias,"profile":path}),
            );
        } else {
            output::progress(format_args!(
                "[{name}] verified SSH access as {} via {alias}",
                policy.user
            ));
        }
        // Only override this operation, never the Manifest sent to Hosts.
        m.hosts.get_mut(name).unwrap().address = Some(alias);
        Ok(())
    }
}
