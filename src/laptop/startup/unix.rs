use super::rollback;
use crate::state;
use anyhow::{Context as _, Result, bail, ensure};
use std::{
    fs::{self, File, Metadata},
    io::{ErrorKind, Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Copy, PartialEq)]
enum Manager {
    Systemd,
    OpenRc,
    Launchd,
}

pub(super) struct Job {
    manager: Manager,
    name: String,
    path: PathBuf,
    boot: Option<PathBuf>,
    contents: String,
}

pub(super) fn job(id: &str, binary: &str) -> Result<Option<Job>> {
    // These are fixed, root-owned installation paths. Do not admit systemd
    // specifiers, shell metacharacters (openrc-run evaluates command_args),
    // or XML markup even if the state layout changes later.
    ensure!(
        binary.starts_with('/')
            && binary.bytes().all(|b| {
                b.is_ascii_alphanumeric()
                    || b"/._-".contains(&b)
                    || (cfg!(target_os = "macos") && b == b' ')
            }),
        "unsafe Wire worker path"
    );
    if cfg!(target_os = "macos") {
        let name = format!("sh.basedef.wire.{id}");
        return Ok(Some(Job {
            manager: Manager::Launchd,
            path: Path::new("/Library/LaunchDaemons").join(format!("{name}.plist")),
            boot: None,
            contents: format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>{name}</string>
<key>ProgramArguments</key><array>
<string>{binary}</string><string>internal-wire-run</string><string>{id}</string>
</array>
<key>RunAtLoad</key><true/>
<key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
<key>Umask</key><integer>63</integer>
</dict></plist>
"#
            ),
            name,
        }));
    }
    let name = format!("basedef-wire-{id}");
    let systemd = Path::new("/etc/systemd/system");
    let unit = format!("{name}.service");
    let init = Path::new("/etc/init.d").join(&name);
    let systemd_running = cfg!(target_os = "linux") && Path::new("/run/systemd/system").is_dir();
    let openrc_running = cfg!(target_os = "linux") && Path::new("/run/openrc").is_dir();
    ensure!(
        systemd_running || state::inspect(&systemd.join(&unit))?.is_none(),
        "start systemd to manage this persistent Wire join"
    );
    ensure!(
        (openrc_running && !systemd_running) || state::inspect(&init)?.is_none(),
        "start OpenRC to manage this persistent Wire join"
    );
    if systemd_running {
        Ok(Some(Job {
            manager: Manager::Systemd,
            path: systemd.join(&unit),
            boot: Some(systemd.join("multi-user.target.wants").join(&unit)),
            name: unit,
            contents: format!(
                "[Unit]
Description=basedef Wire {id}
After=network.target

[Service]
Type=exec
ExecStart={binary} internal-wire-run {id}
UMask=0077
NoNewPrivileges=yes
Restart=on-failure
RestartSec=5

[Install]
WantedBy=multi-user.target
"
            ),
        }))
    } else if openrc_running {
        let interpreter = tool("openrc-run")?;
        Ok(Some(Job {
            manager: Manager::OpenRc,
            path: init,
            boot: Some(Path::new("/etc/runlevels/default").join(&name)),
            name,
            contents: format!(
                "#!{}
supervisor=supervise-daemon
command={binary}
command_args=\"internal-wire-run {id}\"
umask=0077
respawn_delay=5
depend() {{
    need localmount
    after net
}}
",
                interpreter.display()
            ),
        }))
    } else {
        Ok(None)
    }
}

impl Job {
    pub(super) fn install(&self) -> Result<()> {
        let dir = self.path.parent().unwrap();
        trusted_dir(dir)?;
        ensure!(
            state::inspect(&self.path)?.is_none() && !self.registered()?,
            "startup service {} already exists; resolve the conflict before joining",
            self.name
        );
        if self.manager == Manager::OpenRc {
            tool("supervise-daemon")?;
        }
        if let Some(link) = &self.boot {
            let parent = link.parent().unwrap();
            if self.manager == Manager::Systemd && !parent.try_exists()? {
                fs::create_dir(parent)?;
            }
            trusted_dir(parent)?;
            ensure!(
                state::inspect(link)?.is_none(),
                "startup entry {} already exists",
                link.display()
            );
        }
        let mode = if self.manager == Manager::OpenRc {
            0o755
        } else {
            0o644
        };
        publish(&self.path, self.contents.as_bytes(), mode)
            .with_context(|| format!("creating {}", self.path.display()))?;
        if let Some(link) = &self.boot {
            // Manage only this one link. `systemctl disable` also unlinks
            // unrelated administrator-created aliases and dependencies.
            if let Err(err) = symlink(&self.path, link) {
                return Err(rollback(err.into(), self.unlink(false)))
                    .with_context(|| format!("enabling {}", link.display()));
            }
            let load = self.reload().and_then(|()| {
                ensure!(self.registered()?, "{} was not loaded", self.name);
                Ok(())
            });
            if let Err(err) = load {
                return Err(rollback(err, self.unlink(true)));
            }
        }
        let start = match self.manager {
            Manager::Systemd => run("systemctl", &["start", &self.name]),
            Manager::OpenRc => run("rc-service", &[&self.name, "start"]),
            Manager::Launchd => run("launchctl", &["bootstrap", "system", self.file()]),
        };
        if let Err(err) = start {
            return Err(rollback(err, self.remove()));
        }
        Ok(())
    }

    pub(super) fn installed(&self) -> Result<bool> {
        Ok(self.owned()? && self.enabled()? && self.registered()?)
    }

    pub(super) fn remove(&self) -> Result<()> {
        if !self.owned()? {
            return Ok(());
        }
        let enabled = self.enabled()?;
        if self.registered()? {
            match self.manager {
                Manager::Systemd => run("systemctl", &["stop", &self.name])?,
                Manager::OpenRc => run("rc-service", &["--ifstarted", &self.name, "stop"])?,
                Manager::Launchd => run("launchctl", &["bootout", "system", self.file()])?,
            }
        }
        self.unlink(enabled)
    }

    fn file(&self) -> &str {
        self.path.to_str().unwrap()
    }

    fn owned(&self) -> Result<bool> {
        let Some(meta) = state::inspect(&self.path)? else {
            return Ok(false);
        };
        trusted_dir(self.path.parent().unwrap())?;
        ensure!(meta.is_file(), "unexpected service file {}", self.file());
        let (file, meta) = state::open_regular(&self.path, File::options().read(true))?;
        let mut bytes = Vec::with_capacity(self.contents.len() + 1);
        file.take(self.contents.len() as u64 + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            protected(&meta) && bytes == self.contents.as_bytes(),
            "refusing to manage modified or untrusted {}",
            self.file()
        );
        Ok(true)
    }

    fn enabled(&self) -> Result<bool> {
        let Some(link) = &self.boot else {
            return Ok(true); // LaunchDaemons plists are themselves the boot registration.
        };
        let meta = match fs::symlink_metadata(link) {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(err.into()),
        };
        trusted_dir(link.parent().unwrap())?;
        ensure!(
            meta.is_symlink() && meta.uid() == 0 && fs::read_link(link)? == self.path,
            "refusing to manage conflicting startup link {}",
            link.display()
        );
        Ok(true)
    }

    // A matching filename is insufficient if the manager has already loaded
    // a different job with this name. Never start or stop such a job.
    fn registered(&self) -> Result<bool> {
        let path = match self.manager {
            Manager::Systemd => {
                let Some(out) = query(
                    "systemctl",
                    &[
                        "show",
                        "-p",
                        "LoadState,FragmentPath,DropInPaths",
                        &self.name,
                    ],
                    4,
                )?
                else {
                    return Ok(false);
                };
                if out.lines().any(|s| s == "LoadState=not-found") {
                    return Ok(false);
                }
                let overrides = format!("/{}.d/", self.name);
                ensure!(
                    out.lines().any(|s| s == "LoadState=loaded") && !out.contains(&overrides),
                    "{} has overrides or could not be loaded",
                    self.name
                );
                out.lines()
                    .any(|s| s.strip_prefix("FragmentPath=") == Some(self.file()))
            }
            Manager::OpenRc => {
                ensure!(
                    state::inspect(&Path::new("/etc/conf.d").join(&self.name))?.is_none(),
                    "refusing to load OpenRC overrides for {}",
                    self.name
                );
                let Some(out) = query("rc-service", &["--resolve", &self.name], 1)? else {
                    return Ok(false);
                };
                out.trim_end() == self.file()
            }
            Manager::Launchd => {
                let target = format!("system/{}", self.name);
                let Some(out) = query("launchctl", &["print", &target], 113)? else {
                    return Ok(false);
                };
                out.lines()
                    .any(|s| s.trim().strip_prefix("path = ") == Some(self.file()))
            }
        };
        ensure!(path, "conflicting startup registration for {}", self.name);
        Ok(true)
    }

    fn unlink(&self, enabled: bool) -> Result<()> {
        if enabled && let Some(link) = &self.boot {
            fs::remove_file(link)?;
        }
        fs::remove_file(&self.path)?;
        self.reload()
    }

    fn reload(&self) -> Result<()> {
        if self.manager == Manager::Systemd {
            run("systemctl", &["daemon-reload"])?;
        }
        Ok(())
    }
}

fn protected(meta: &Metadata) -> bool {
    meta.uid() == 0 && meta.mode() & 0o022 == 0
}

fn trusted_dir(dir: &Path) -> Result<()> {
    for path in dir.ancestors() {
        let meta = fs::symlink_metadata(path)?;
        ensure!(
            meta.is_dir() && protected(&meta),
            "untrusted service directory {}",
            path.display()
        );
    }
    Ok(())
}

// Publish a complete file without replacing even a dangling symlink.
fn publish(path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    let temp = path.with_file_name(format!(".basedef-{:016x}", rand::random::<u64>()));
    let mut file = state::private_file(&temp)?;
    let result = (|| -> Result<()> {
        file.write_all(bytes)?;
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.sync_all()?;
        fs::hard_link(&temp, path)?;
        Ok(())
    })();
    let cleanup = fs::remove_file(temp);
    if let Err(err) = result {
        return Err(rollback(err, cleanup.map_err(Into::into)));
    }
    if let Err(err) = cleanup {
        return Err(rollback(
            err.into(),
            fs::remove_file(path).map_err(Into::into),
        ));
    }
    Ok(())
}

const PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin";

fn tool(name: &str) -> Result<PathBuf> {
    std::env::split_paths(PATH)
        .map(|dir| dir.join(name))
        .find(|path| {
            path.metadata()
                .is_ok_and(|meta| meta.is_file() && protected(&meta) && meta.mode() & 0o111 != 0)
        })
        .with_context(|| format!("install a trusted {name} or join without --persist"))
}

fn run(program: &str, args: &[&str]) -> Result<()> {
    invoke(program, args, None).map(drop)
}

fn query(program: &str, args: &[&str], missing: i32) -> Result<Option<String>> {
    Ok(invoke(program, args, Some(missing))?
        .map(String::from_utf8)
        .transpose()?)
}

fn invoke(program: &str, args: &[&str], missing: Option<i32>) -> Result<Option<Vec<u8>>> {
    let mut cmd = Command::new(tool(program)?);
    cmd.env_clear()
        .env("PATH", PATH)
        .env("LC_ALL", "C")
        .current_dir("/");
    if program == "systemctl" {
        cmd.args(["--system", "--no-pager", "--no-ask-password"]);
    }
    let output = cmd
        .args(args)
        .output()
        .with_context(|| format!("running {program}"))?;
    if output.status.success() {
        return Ok(Some(output.stdout));
    }
    if missing.is_some() && output.status.code() == missing {
        return Ok(None);
    }
    bail!(
        "{program} {} ({}): {}",
        args.join(" "),
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishing_cannot_replace_or_follow_an_existing_service() {
        let dir = tempfile::tempdir().unwrap();
        let entry = dir.path().join("service");
        let other = dir.path().join("another-service");
        symlink(&other, &entry).unwrap();
        assert!(publish(&entry, b"managed", 0o644).is_err());
        assert_eq!(fs::read_link(&entry).unwrap(), other);
        assert!(!other.exists());
        fs::write(&other, b"administrator").unwrap();
        assert!(publish(&other, b"managed", 0o644).is_err());
        assert_eq!(fs::read(&other).unwrap(), b"administrator");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
