//! Upgrade only the running operator executable, using the installer release layout.

use std::{
    env,
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::Path,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use flate2::read::GzDecoder;
use reqwest::{Client, Url};
use semver::Version;
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use tokio::{process::Command, time::timeout};

use crate::{report, terminal};

const RELEASES: &str = "https://github.com/kush-js/basedef/releases";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const MAX_ARCHIVE: u64 = 256 * 1024 * 1024;
const MAX_BINARY: u64 = 512 * 1024 * 1024;

struct Releases {
    base: Url,
    client: Client,
}

impl Releases {
    fn new() -> Result<Self> {
        let root = env::var("BASEDEF_DOWNLOAD_BASE").unwrap_or_default();
        let root = if root.is_empty() { RELEASES } else { &root };
        let base = Url::parse(&format!("{}/", root.trim_end_matches('/')))
            .context("invalid BASEDEF_DOWNLOAD_BASE")?;
        let local =
            base.scheme() == "file" && base.host().is_none() && !base.path().starts_with("//");
        ensure!(
            (base.scheme() == "https" || local)
                && base.query().is_none()
                && base.fragment().is_none()
                && base.username().is_empty()
                && base.password().is_none(),
            "BASEDEF_DOWNLOAD_BASE must be an HTTPS or local file:/// release mirror"
        );
        let client = Client::builder()
            .https_only(true)
            .timeout(Duration::from_secs(180))
            .user_agent(concat!("basedef/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self { base, client })
    }

    async fn download(&self, name: &str, limit: u64, mut file: impl Write) -> Result<()> {
        let url = self.base.join(name)?;
        if url.scheme() == "file" {
            let path = url
                .to_file_path()
                .ok()
                .context("invalid local release path")?;
            let source =
                File::open(&path).with_context(|| format!("reading {}", path.display()))?;
            let size = io::copy(&mut source.take(limit + 1), &mut file)?;
            ensure!(size <= limit, "{name} exceeds size limit");
        } else {
            let mut response = self.client.get(url).send().await?.error_for_status()?;
            let mut size = 0;
            while let Some(chunk) = response.chunk().await? {
                size += chunk.len() as u64;
                ensure!(size <= limit, "{name} exceeds size limit");
                file.write_all(&chunk)?;
            }
        }
        Ok(())
    }

    async fn text(&self, name: &str) -> Result<String> {
        let mut bytes = Vec::new();
        self.download(name, 4096, &mut bytes).await?;
        String::from_utf8(bytes).context("invalid release metadata")
    }

    async fn install(&self, path: &Path, version: &Version) -> Result<()> {
        let platform = match env::consts::OS {
            "linux" => "unknown-linux-musl",
            "macos" => "apple-darwin",
            "windows" => "pc-windows-msvc",
            os => bail!("no basedef release for {os}"),
        };
        let arch = env::consts::ARCH;
        ensure!(
            matches!(arch, "x86_64" | "aarch64"),
            "no basedef release for {arch}"
        );
        let asset = format!("download/v{version}/basedef-{arch}-{platform}.gz");
        let checksum = self.text(&format!("{asset}.sha256")).await?;
        let expected = checksum.split_ascii_whitespace().next().unwrap_or_default();
        ensure!(
            expected.len() == 64 && expected.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid SHA-256 checksum"
        );

        let dir = path.parent().context("missing executable directory")?;
        let mut staging = tempfile::Builder::new();
        #[cfg(unix)]
        staging.permissions(fs::Permissions::from_mode(0o700));
        let stage = staging
            .prefix(".basedef-upgrade-")
            .tempdir_in(dir)
            .with_context(|| {
                format!(
                    "cannot stage the upgrade in {}; use the installation owner or package manager",
                    dir.display()
                )
            })?;
        let mut archive = tempfile::tempfile_in(stage.path())?;
        self.download(&asset, MAX_ARCHIVE, &mut archive).await?;
        archive.rewind()?;
        let mut digest = Sha256::new();
        io::copy(&mut archive, &mut digest)?;
        ensure!(
            hex::encode(digest.finalize()).eq_ignore_ascii_case(expected),
            "SHA-256 checksum mismatch for {asset}"
        );

        archive.rewind()?;
        let candidate = stage
            .path()
            .join(format!("basedef{}", env::consts::EXE_SUFFIX));
        let mut binary = File::create_new(&candidate)?;
        let size = io::copy(
            &mut GzDecoder::new(archive).take(MAX_BINARY + 1),
            &mut binary,
        )
        .context("invalid gzip archive or error writing executable")?;
        ensure!(
            size <= MAX_BINARY,
            "uncompressed executable exceeds size limit"
        );
        #[cfg(unix)]
        {
            let mode = fs::metadata(path)?.permissions().mode() & 0o777;
            binary.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        binary.sync_all()?;
        drop(binary);

        let output = timeout(
            Duration::from_secs(15),
            Command::new(&candidate)
                .arg("--version")
                .kill_on_drop(true)
                .output(),
        )
        .await
        .context("timed out verifying downloaded executable")?
        .context("cannot run downloaded executable")?;
        ensure!(
            output.status.success()
                && std::str::from_utf8(&output.stdout)?.trim_end() == format!("basedef {version}"),
            "downloaded executable did not report basedef {version}"
        );
        replace(&candidate, path).with_context(|| format!("replacing {}", path.display()))
    }
}

#[cfg(not(windows))]
fn replace(candidate: &Path, path: &Path) -> io::Result<()> {
    fs::rename(candidate, path)
}

#[cfg(windows)]
fn replace(candidate: &Path, path: &Path) -> io::Result<()> {
    // Windows allows renaming a mapped image, but may not allow overwriting it.
    // Keep the fallback outside the staging directory so cleanup can't remove it.
    let previous = candidate.parent().unwrap().with_extension("previous.exe");
    fs::rename(path, &previous)?;
    if let Err(err) = fs::rename(candidate, path) {
        fs::rename(&previous, path).map_err(|restore| {
            io::Error::other(format!(
                "{err}; restore {} manually: {restore}",
                previous.display()
            ))
        })?;
        return Err(err);
    }
    if let Err(err) = self_replace::self_delete_at(&previous) {
        eprintln!(
            "Updated the CLI, but could not schedule cleanup of {}: {err}",
            previous.display()
        );
    }
    Ok(())
}

pub(crate) async fn run(check: bool, version: Option<&str>) -> Result<()> {
    let activity = terminal::Activity::new("CLI upgrade", None);
    activity.detail(format_args!("Checking releases"));
    let releases = Releases::new()?;
    let latest;
    let tag = if let Some(tag) = version {
        tag
    } else {
        latest = releases
            .text("latest/download/VERSION")
            .await
            .context("looking up latest basedef release")?;
        latest.trim_end_matches(['\r', '\n'])
    };
    let target = tag
        .strip_prefix('v')
        .and_then(|v| Version::parse(v).ok())
        .context("invalid release tag; expected v1.2.3 or v1.2.3-rc.1")?;
    let order = target.cmp_precedence(&Version::parse(CURRENT)?);
    ensure!(
        version.is_none() || !order.is_lt(),
        "refusing to downgrade from v{CURRENT} to {tag}; use the installer for a rollback"
    );
    let available = order.is_gt();
    let updated = available && !check;
    let path = env::current_exe()?.canonicalize()?;
    if updated {
        activity.detail(format_args!("Downloading and verifying {tag}"));
        releases.install(&path, &target).await?;
    }
    drop(activity);
    if report::machine() {
        report::emit(serde_json::json!({
            "event":"upgrade", "current":CURRENT, "target":target.to_string(),
            "available":available, "updated":updated, "path":path
        }));
    } else if updated {
        terminal::progress(format_args!(
            "Updated basedef v{CURRENT} → {tag} at {}",
            path.display()
        ));
    } else if available {
        terminal::progress(format_args!(
            "basedef {tag} available (installed v{CURRENT})"
        ));
    } else {
        terminal::progress(format_args!(
            "basedef v{CURRENT} is up to date (target {tag})"
        ));
    }
    Ok(())
}
