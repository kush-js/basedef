//! Workstation Wire membership. Only delegated session credentials cross the
//! local privilege boundary, never a Manifest, vault or controller private key.

mod admin;
mod names;
mod session;
mod startup;

use crate::{
    host,
    iroh_config::PrivateIroh,
    manifest::{Manifest, label},
    report, terminal,
    wire::join::{Credential, Route},
};
use anyhow::{Context as _, Result, ensure};
use clap::Subcommand;
use console::style;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    env,
    io::{self, IsTerminal, Write},
    net::Ipv4Addr,
    path::PathBuf,
    sync::Arc,
};

pub(crate) use admin::{admin, daemon};

#[derive(Subcommand)]
pub(crate) enum Wire {
    /// Connect to private TCP Callsigns. Stays in the foreground until Ctrl-C.
    Join {
        /// Wire membership to request. Use --host to choose the Switchboard.
        #[arg(long, default_value = "default")]
        wire: String,
        /// Reconnect in the background and after restart, until wire leave.
        #[arg(long)]
        persist: bool,
        /// Approve machine-wide name mappings, listeners and optional startup.
        #[arg(long)]
        yes: bool,
    },
    /// List this computer's Wire sessions, including their exact TCP routes.
    Status {
        /// Show only this Base. No Manifest or remote connection required.
        #[arg(long)]
        base: Option<String>,
        /// Show only this Wire.
        #[arg(long)]
        wire: Option<String>,
    },
    /// Disconnect and remove local names, listeners and persistent startup.
    Leave {
        /// Select the Base explicitly instead of reading the current Manifest.
        #[arg(long)]
        base: Option<String>,
        #[arg(long, default_value = "default")]
        wire: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Gateway {
    host: String,
    credential: Credential,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    base: String,
    wire: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    iroh: Option<Arc<PrivateIroh>>,
    gateways: Vec<Gateway>,
}

impl Profile {
    fn validate(&self) -> Result<()> {
        validate_names(&self.base, &self.wire)?;
        if let Some(private) = &self.iroh {
            private.validate()?;
        }
        ensure!(
            !self.gateways.is_empty(),
            "no pinned Switchboard for this Wire"
        );
        for gateway in &self.gateways {
            ensure!(label(&gateway.host), "invalid Wire gateway");
            gateway.credential.validate(&self.base, &self.wire)?;
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Request {
    Join {
        profile: Profile,
        persist: bool,
    },
    Leave {
        base: String,
        wire: String,
    },
    Status {
        base: Option<String>,
        wire: Option<String>,
    },
}

#[derive(Serialize, Deserialize)]
struct Address {
    name: String,
    port: u16,
    ip: Ipv4Addr,
}

#[derive(Serialize, Deserialize)]
struct View {
    base: String,
    wire: String,
    persistent: bool,
    state: String,
    host: Option<String>,
    routes: Vec<Address>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

impl View {
    fn new(base: &str, wire: &str, persistent: bool, state: &str) -> Self {
        Self {
            base: base.into(),
            wire: wire.into(),
            persistent,
            state: state.into(),
            host: None,
            routes: Vec::new(),
            reason: None,
        }
    }

    fn display(&self) {
        if report::machine() {
            #[derive(Serialize)]
            struct Event<'a> {
                event: &'static str,
                #[serde(flatten)]
                view: &'a View,
            }
            report::emit(Event {
                event: "wire",
                view: self,
            });
            return;
        }
        let mode = if self.persistent {
            "persistent"
        } else {
            "temporary"
        };
        let color = terminal::enabled();
        let state = style(&self.state).force_styling(color);
        let state = match self.state.as_str() {
            "connected" => state.green().bold(),
            "offline" | "stale" => state.yellow(),
            _ => state,
        };
        print!("{}/{}  {state}  {mode}", self.base, self.wire);
        if let Some(host) = &self.host {
            print!("  via {host}");
        }
        if let Some(reason) = &self.reason {
            print!(": {reason}");
        }
        println!();
        for route in &self.routes {
            println!(
                "  {}:{}  →  {}:{}",
                style(&route.name).cyan().force_styling(color),
                route.port,
                route.ip,
                route.port
            );
        }
    }
}

fn validate_names(base: &str, wire: &str) -> Result<()> {
    ensure!(label(base) && base.len() <= 50, "invalid Base name");
    ensure!(label(wire), "invalid Wire name");
    Ok(())
}

fn session_id(base: &str, wire: &str) -> String {
    let hash = Sha256::new()
        .chain_update(base)
        .chain_update([0])
        .chain_update(wire)
        .finalize();
    hex::encode(&hash[..16])
}

fn session_dir(id: &str) -> PathBuf {
    admin::root().join(id)
}

impl Wire {
    pub(crate) fn local(&self) -> bool {
        matches!(
            self,
            Self::Status { .. } | Self::Leave { base: Some(_), .. }
        )
    }

    pub(crate) async fn run(&self, manifest: Option<&Manifest>, hosts: &[String]) -> Result<()> {
        let request = match self {
            Self::Join { wire, persist, yes } => {
                let m = manifest.context("wire join requires a Manifest")?;
                ensure!(
                    !host::ci_auth() && !env::var_os("GITHUB_ACTIONS").is_some_and(|v| v == "true"),
                    "CI Deploy credentials cannot join a Wire"
                );
                ensure!(
                    *persist || !report::machine() || report::streaming(),
                    "use --jsonl for a foreground Wire join, or --persist with --json"
                );
                ensure!(
                    wire == "default" || m.wires.contains_key(wire),
                    "unknown Wire {wire}"
                );
                let pinned: Vec<_> = hosts
                    .iter()
                    .filter_map(|host| m.wire.peers.get(host).map(|key| (host, key)))
                    .collect();
                ensure!(
                    !pinned.is_empty(),
                    "no selected Host has a Wire pin; obtain the verified Base pins before joining"
                );
                if !yes {
                    ensure!(
                        !report::unattended()
                            && io::stdin().is_terminal()
                            && io::stderr().is_terminal()
                            && env::var_os("CI").is_none(),
                        "wire join requires --yes to install machine-wide Wire names and TCP listeners without a prompt"
                    );
                    let duration = if *persist {
                        "across restarts until wire leave"
                    } else {
                        "until Ctrl-C"
                    };
                    eprint!(
                        "Join {}/{} {duration}? All local users can reach granted TCP routes. This changes OS host mappings{} and needs administrator access. Type yes: ",
                        m.base,
                        wire,
                        if *persist {
                            " and installs a startup service"
                        } else {
                            ""
                        }
                    );
                    io::stderr().flush()?;
                    let mut response = String::new();
                    io::stdin().read_line(&mut response)?;
                    ensure!(response.trim() == "yes", "Wire join cancelled");
                }
                if !persist && terminal::enabled() {
                    terminal::progress(format_args!(
                        "Connecting to {}/{} — press Ctrl-C to leave",
                        m.base, wire
                    ));
                }
                let gateways = pinned
                    .into_iter()
                    .map(|(host, key)| {
                        Ok(Gateway {
                            host: host.clone(),
                            credential: Credential::issue(&m.base, wire, key)?,
                        })
                    })
                    .collect::<Result<_>>()?;
                Request::Join {
                    profile: Profile {
                        base: m.base.clone(),
                        wire: wire.clone(),
                        iroh: m.iroh.clone(),
                        gateways,
                    },
                    persist: *persist,
                }
            }
            Self::Leave { base, wire } => {
                let base = base
                    .as_deref()
                    .or_else(|| manifest.map(|m| m.base.as_str()))
                    .context("specify --base or use the project Manifest")?;
                validate_names(base, wire)?;
                Request::Leave {
                    base: base.into(),
                    wire: wire.clone(),
                }
            }
            Self::Status { base, wire } => {
                validate_names(
                    base.as_deref().unwrap_or("all"),
                    wire.as_deref().unwrap_or("default"),
                )?;
                Request::Status {
                    base: base.clone(),
                    wire: wire.clone(),
                }
            }
        };
        admin::execute(request).await
    }
}
