//! Project scaffolding runs on the operator and never contacts a Host.

use anyhow::{Context as _, Result, bail, ensure};
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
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
const IGNORED: [&str; 6] = [
    ".env",
    ".env.*",
    "basedef/secrets*",
    "basedef/logs/",
    "*.token",
    "*.key",
];

pub(crate) fn init(manifest: &Path, starter: &str) -> Result<()> {
    if manifest.try_exists()? || manifest.is_symlink() {
        bail!("File exists: {}; refusing to overwrite", manifest.display());
    }

    // -c changes only the Manifest location. Check each project path (parents
    // first) before writing so symlinks cannot redirect the scaffold.
    let directories = [PROJECT_DIR, HOOKS_DIR];
    let ignores = [".gitignore", ".dockerignore"];
    let samples = HOOKS.map(|name| format!("{HOOKS_DIR}/{name}.sample"));
    for path in directories
        .into_iter()
        .chain(ignores)
        .chain([SECRETS_PATH])
        .chain(samples.iter().map(String::as_str))
    {
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                ensure!(!meta.is_symlink(), "refusing to follow symlink {path}");
                if directories.contains(&path) {
                    ensure!(meta.is_dir(), "{path} is not a directory");
                } else {
                    ensure!(meta.is_file(), "{path} is not a regular file");
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(err).with_context(|| format!("checking {path}")),
        }
    }

    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(HOOKS_DIR)?;
    if let Some(parent) = manifest.parent() {
        fs::create_dir_all(parent)?;
    }
    for path in ignores {
        add_exclusions(path).with_context(|| format!("updating {path}"))?;
    }
    create_sample(SECRETS_PATH, SECRETS, 0o600)?;
    for (name, path) in HOOKS.into_iter().zip(samples) {
        let script = format!(
            "#!/bin/sh\nset -eu\n\n# Rename this file to {name} (without .sample) to activate it.\n\
             printf '{name}: %s %s %s\\n' \"$BASEDEF_BASE\" \"$BASEDEF_SERVICE\" \"$BASEDEF_RELEASE\"\n"
        );
        create_sample(&path, &script, 0o755)?;
    }
    fs::File::create_new(manifest)
        .and_then(|mut file| file.write_all(starter.as_bytes()))
        .with_context(|| format!("creating {}", manifest.display()))
}

fn create_sample(path: &str, contents: &str, mode: u32) -> Result<()> {
    if Path::new(path).try_exists()? {
        return Ok(());
    }
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(mode)
        .open(path)
        .with_context(|| format!("creating {path}"))?;
    file.set_permissions(fs::Permissions::from_mode(mode))?;
    file.write_all(contents.as_bytes())?;
    Ok(())
}

fn add_exclusions(path: &str) -> Result<()> {
    let existing = match fs::read_to_string(path) {
        Ok(text) => text,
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
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    if !existing.is_empty() && !existing.ends_with('\n') {
        writeln!(file)?;
    }
    for pattern in missing {
        writeln!(file, "{pattern}")?;
    }
    Ok(())
}
