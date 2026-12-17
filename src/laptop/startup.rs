//! Only the protected per-session executable and the opaque session ID cross
//! the service-manager boundary. The worker owns connection and retry policy.

use anyhow::{Context as _, Result, ensure};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as platform;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;

pub(super) fn install(id: &str) -> Result<()> {
    job(id)?
        .context("persistent Wire joins require systemd, OpenRC, launchd or Task Scheduler; omit --persist to run in the foreground")?
        .install()
}

pub(super) fn installed(id: &str) -> Result<bool> {
    match job(id)? {
        Some(job) => job.installed(),
        None => Ok(false),
    }
}

pub(super) fn remove(id: &str) -> Result<()> {
    if let Some(job) = job(id)? {
        job.remove()?;
    }
    Ok(())
}

fn job(id: &str) -> Result<Option<platform::Job>> {
    ensure!(
        id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "invalid Wire startup ID"
    );
    let binary = super::session_dir(id).join(if cfg!(windows) {
        "basedef.exe"
    } else {
        "basedef"
    });
    let binary = binary.to_str().context("invalid Wire worker path")?;
    platform::job(id, binary)
}

fn rollback(error: anyhow::Error, cleanup: Result<()>) -> anyhow::Error {
    match cleanup {
        Ok(()) => error,
        Err(other) => error.context(format!(
            "could not undo Wire startup registration: {other:#}"
        )),
    }
}
