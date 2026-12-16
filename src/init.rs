//! Project scaffolding runs on the operator and never contacts a Host.

use crate::state;
use anyhow::{Context as _, Result, bail, ensure};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::{
    fs::File,
    io::{self, ErrorKind, Write},
    path::Path,
};

// Project files stay together even when --manifest points elsewhere.
pub(crate) const PROJECT_DIR: &str = "basedef";
pub(crate) const DEFAULT_MANIFEST: &str = "basedef/basedef.yml";
pub(crate) const HOOKS_DIR: &str = "basedef/hooks";
pub(crate) const SECRETS_PATH: &str = "basedef/secrets";

const SECRETS: &str = "\
# Keep this file private. Only keys requested in the Manifest are sent to Hosts.
# Default: env.secret lists read dotenv values here. No vault or pairing needed.
# For -d prod, use basedef/secrets.prod instead. Shared keys go in basedef/secrets-common.
# DATABASE_URL=postgres://user:password@db.internal/app
# API_KEY=replace-with-a-real-api-key
";
const HOOKS: [&str; 3] = ["pre-build", "pre-deploy", "post-deploy"];
// Public Manifests, hooks and <base>.pins.yml files belong in version control.
const IGNORED: [&str; 8] = [
    ".env",
    ".env.*",
    "basedef/secrets*",
    "basedef/logs/",
    "basedef/*.ssh.json",
    "basedef/*.cloud-init.sh",
    "*.token",
    "*.key",
];

pub(crate) fn init(manifest: &Path, starter: &str) -> Result<()> {
    if state::inspect(manifest)?.is_some() {
        bail!("File exists: {}; refusing to overwrite", manifest.display());
    }

    // -c changes only the Manifest location. Check each project path (parents
    // first) before writing so symlinks cannot redirect the scaffold.
    let directories = [PROJECT_DIR, HOOKS_DIR];
    let ignores = [".gitignore", ".dockerignore"];
    let extension = if cfg!(windows) { ".ps1" } else { "" };
    let samples = HOOKS.map(|name| format!("{HOOKS_DIR}/{name}{extension}.sample"));
    for path in directories
        .into_iter()
        .chain(ignores)
        .chain([SECRETS_PATH])
        .chain(samples.iter().map(String::as_str))
    {
        if let Some(meta) = state::inspect(Path::new(path))? {
            if directories.contains(&path) {
                ensure!(meta.is_dir(), "{path} is not a directory");
            } else {
                ensure!(meta.is_file(), "{path} is not a regular file");
            }
        }
    }

    #[cfg(windows)]
    let _manifest_dirs = manifest
        .parent()
        .filter(|path| !path.as_os_str().is_empty() && *path != Path::new(PROJECT_DIR))
        .map(state::private_dir)
        .transpose()?;
    let _project_dirs = state::private_dir(Path::new(HOOKS_DIR))?;
    #[cfg(unix)]
    if let Some(parent) = manifest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    for path in ignores {
        add_exclusions(path).with_context(|| format!("updating {path}"))?;
    }
    let secrets = Path::new(SECRETS_PATH);
    if !secrets.try_exists()? {
        state::private_file(secrets)
            .and_then(|mut file| file.write_all(SECRETS.as_bytes()))
            .with_context(|| format!("creating {SECRETS_PATH}"))?;
    }
    for (name, path) in HOOKS.into_iter().zip(samples) {
        if Path::new(&path).try_exists()? {
            continue;
        }
        #[cfg(windows)]
        let script = format!(
            "$ErrorActionPreference = 'Stop'\r\n\r\n\
             # Rename this file to {name}.ps1 (without .sample) to activate it.\r\n\
             Write-Output \"{name}: $env:BASEDEF_BASE $env:BASEDEF_SERVICE $env:BASEDEF_RELEASE\"\r\n"
        );
        #[cfg(unix)]
        let script = format!(
            "#!/bin/sh\nset -eu\n\n# Rename this file to {name} (without .sample) to activate it.\n\
             printf '{name}: %s %s %s\\n' \"$BASEDEF_BASE\" \"$BASEDEF_SERVICE\" \"$BASEDEF_RELEASE\"\n"
        );
        let mut options = File::options();
        #[cfg(unix)]
        options.mode(0o755);
        options
            .create_new(true)
            .write(true)
            .open(&path)
            .and_then(|mut file| file.write_all(script.as_bytes()))
            .with_context(|| format!("creating {path}"))?;
    }
    File::create_new(manifest)
        .and_then(|mut file| file.write_all(starter.as_bytes()))
        .with_context(|| format!("creating {}", manifest.display()))
}

fn add_exclusions(path: &str) -> Result<()> {
    let path = Path::new(path);
    let existing = match state::open_regular(path, File::options().read(true)) {
        Ok((file, _)) => io::read_to_string(file)?,
        Err(err) if err.kind() == ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err.into()),
    };
    let mut missing = IGNORED
        .into_iter()
        .filter(|pattern| !existing.lines().any(|line| line.trim() == *pattern))
        .peekable();
    if missing.peek().is_none() {
        return Ok(());
    }
    let (mut file, _) = state::open_regular(path, File::options().create(true).append(true))?;
    if !existing.is_empty() && !existing.ends_with('\n') {
        writeln!(file)?;
    }
    for pattern in missing {
        writeln!(file, "{pattern}")?;
    }
    Ok(())
}
