//! basedef operator CLI and Linux Host agent.

mod agent;
mod build;
mod cli;
mod control;
mod deploy;
mod docker;
mod host;
mod ingress;
mod init;
mod manifest;
mod otel;
mod output;
mod rpc;
mod secrets;
mod tls;
mod wire;

use agent::{Context, save};
use anyhow::Result;

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<()> {
    cli::run().await
}
