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
mod iroh_config;
mod laptop;
mod manifest;
mod otel;
mod output;
mod report;
mod rpc;
mod secrets;
mod state;
mod terminal;
#[cfg(target_os = "linux")]
mod tls;
mod upgrade;
mod wire;

#[cfg(target_os = "linux")]
use agent::Context;
use state::save;
use std::process::ExitCode;

#[tokio::main(worker_threads = 2)]
async fn main() -> ExitCode {
    let result = cli::run().await;
    let code = match result {
        Ok(()) => 0,
        Err(err) => {
            if let Some(parse) = err.downcast_ref::<clap::Error>() {
                let code = parse.exit_code() as u8;
                if !report::machine() {
                    let _ = parse.print();
                } else if code == 0 {
                    if parse.kind() == clap::error::ErrorKind::DisplayVersion {
                        report::emit(
                            serde_json::json!({"event":"version","version":env!("CARGO_PKG_VERSION")}),
                        );
                    } else {
                        report::emit(serde_json::json!({"event":"help","text":parse.to_string()}));
                    }
                } else {
                    report::finish(code, Some(parse.to_string().trim()));
                    return ExitCode::from(code);
                }
                code
            } else {
                if report::machine() {
                    report::finish(1, Some(&format!("{err:#}")));
                } else {
                    terminal::error(&err);
                }
                return ExitCode::FAILURE;
            }
        }
    };
    if report::machine() {
        report::finish(code, None);
    }
    ExitCode::from(code)
}
