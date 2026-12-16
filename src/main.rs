//! One basedef executable: native operator CLI and, on Linux, the Docker Host agent.

#[cfg(target_os = "linux")]
mod agent;
mod build;
mod cli;
mod control;
#[cfg(target_os = "linux")]
mod deploy;
#[cfg(target_os = "linux")]
mod docker;
mod host;
#[cfg(target_os = "linux")]
mod ingress;
mod init;
mod manifest;
mod otel;
mod output;
mod rpc;
mod secrets;
mod state;
#[cfg(target_os = "linux")]
mod tls;
mod wire;

#[cfg(target_os = "linux")]
use agent::Context;
use anyhow::Result;
use state::save;

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<()> {
    cli::run().await
}
