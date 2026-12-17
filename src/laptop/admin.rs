//! Privileged workstation operations. A session owns only its generated directory,
//! loopback addresses, resolver block and optional startup registration.

use super::{
    Profile, Request, View, names, session, session_dir, session_id, startup, validate_names,
};
use crate::{report, state};
use anyhow::{Context as _, Result, bail, ensure};
use std::{
    env,
    fs::{self, File, TryLockError},
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    sync::oneshot,
    time::{sleep, timeout},
};

#[cfg(target_os = "linux")]
pub(super) fn root() -> &'static Path {
    Path::new("/var/lib/basedef-wire")
}
#[cfg(target_os = "macos")]
pub(super) fn root() -> &'static Path {
    Path::new("/Library/Application Support/basedef-wire")
}
#[cfg(windows)]
static ROOT: std::sync::LazyLock<Result<PathBuf>> = std::sync::LazyLock::new(windows_root);
#[cfg(windows)]
pub(super) fn root() -> &'static Path {
    ROOT.as_deref().expect("initialized Wire directory")
}

#[cfg(windows)]
fn windows_root() -> Result<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, ptr::null_mut};
    use windows_sys::Win32::UI::Shell::{CSIDL_PROGRAM_FILES, SHGetFolderPathW};
    let mut path = [0; 260];
    let hr = unsafe {
        SHGetFolderPathW(
            null_mut(),
            CSIDL_PROGRAM_FILES as i32,
            null_mut(),
            0,
            path.as_mut_ptr(),
        )
    };
    ensure!(hr == 0, "cannot locate Program Files");
    let end = path
        .iter()
        .position(|&x| x == 0)
        .context("invalid Program Files path")?;
    let dir = PathBuf::from(OsString::from_wide(&path[..end]));
    ensure!(dir.is_absolute(), "invalid Program Files path");
    Ok(dir.join("basedef-wire"))
}

fn elevated() -> bool {
    #[cfg(unix)]
    unsafe {
        libc::geteuid() == 0
    }
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0
    }
}

fn private(dir: &Path) -> Result<()> {
    let _handles = state::private_dir(dir)?;
    #[cfg(windows)]
    state::windows::require_private(_handles.last().context("invalid Wire directory")?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = _handles.metadata()?;
        ensure!(
            meta.uid() == 0 && meta.mode() & 0o077 == 0,
            "insecure Wire directory {}",
            dir.display()
        );
    }
    Ok(())
}

fn init() -> Result<()> {
    ensure!(
        elevated(),
        "local administrator access required for Wire networking"
    );
    #[cfg(windows)]
    ensure!(
        ROOT.is_ok(),
        "cannot locate the protected Wire directory in Program Files"
    );
    private(root())
}

fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn try_lock(path: &Path) -> Result<Option<File>> {
    if let Some(meta) = state::inspect(path)? {
        ensure!(meta.is_file(), "invalid Wire lock");
    }
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(err)) => Err(err.into()),
    }
}

fn run_lock(dir: &Path) -> Result<Option<File>> {
    try_lock(&dir.join("running.lock"))
}

fn status(dir: &Path) -> Result<Option<View>> {
    let path = dir.join("status.json");
    let Some(_) = state::inspect(&path)? else {
        return Ok(None);
    };
    let mut view: View = serde_json::from_slice(&fs::read(path)?)?;
    if run_lock(dir)?.is_some() {
        view.state = "stale".into();
        view.reason = Some("worker stopped; use wire leave to remove local mappings".into());
    }
    Ok(Some(view))
}

pub(super) fn save_view(dir: &Path, view: &View) -> Result<()> {
    state::save(&dir.join("status.json"), &serde_json::to_vec(view)?)
}

fn forget(dir: &Path, file: &str) -> Result<()> {
    let path = dir.join(file);
    if state::inspect(&path)?.is_some() {
        fs::remove_file(path)?;
    }
    Ok(())
}

fn executable(dir: &Path) -> PathBuf {
    dir.join(if cfg!(windows) {
        "basedef.exe"
    } else {
        "basedef"
    })
}

async fn stop(id: &str, dir: &Path, persistent: bool) -> Result<()> {
    // A stop marker targets this particular session, not a reusable OS PID.
    state::save(&dir.join("stop"), b"leave\n")?;
    let _guard = timeout(Duration::from_secs(15), async {
        loop {
            if let Some(lock) = run_lock(dir)? {
                return Ok::<_, anyhow::Error>(lock);
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .context("Wire session is still shutting down; retry wire leave")??;
    if persistent {
        startup::remove(id)?;
        let binary = executable(dir);
        if state::inspect(&binary)?.is_some() {
            fs::remove_file(binary)?;
        }
        forget(dir, "profile.json")?;
    }
    // A busy resolver must not retain credentials. Keep the status and
    // stop marker until the operator can finish withdrawing stale names.
    names::remove(id)?;
    forget(dir, "status.json")?;
    forget(dir, "stop")
}

async fn persist_session(id: &str, dir: &Path, profile: &Profile) -> Result<View> {
    let binary = executable(dir);
    // Never register a privileged job pointing into a user's writable bin dir.
    let mut copy = state::private_file(&binary)?;
    #[cfg(target_os = "linux")]
    let source = File::open("/proc/self/exe")?;
    #[cfg(not(target_os = "linux"))]
    let source = File::open(env::current_exe()?)?;
    io::copy(&mut &source, &mut copy)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        copy.set_permissions(fs::Permissions::from_mode(0o700))?;
    }
    copy.sync_all()?;
    drop(copy);
    state::save(&dir.join("profile.json"), &serde_json::to_vec(profile)?)?;
    startup::install(id)?;
    timeout(Duration::from_secs(75), async {
        loop {
            if let Some(view) = status(dir)? {
                match view.state.as_str() {
                    "connected" => return Ok(view),
                    "offline" | "stale" => bail!(
                        "{}",
                        view.reason
                            .unwrap_or_else(|| "Wire connection failed".into())
                    ),
                    _ => {}
                }
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .context("persistent Wire did not become ready")?
}

pub(crate) async fn daemon(id: &str) -> Result<()> {
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::System::Console::FreeConsole();
    }
    init()?;
    ensure!(valid_id(id), "invalid Wire session ID");
    let dir = session_dir(id);
    private(&dir)?;
    let _guard = run_lock(&dir)?.context("Wire worker already running")?;
    if dir.join("stop").try_exists()? {
        return Ok(());
    }
    let profile: Profile = serde_json::from_slice(&fs::read(dir.join("profile.json"))?)
        .map_err(|_| anyhow::anyhow!("invalid persisted Wire credential"))?;
    profile.validate()?;
    ensure!(
        session_id(&profile.base, &profile.wire) == id,
        "wrong persisted Wire identity"
    );
    session::run(&profile, true, |_| Ok(()), None).await
}

type Display = fn(&View) -> Result<()>;

async fn handle(
    request: Request,
    show: Display,
    parent: Option<oneshot::Receiver<()>>,
) -> Result<()> {
    init()?;
    let (base, wire) = match &request {
        Request::Status { base, wire } => {
            let mut found = false;
            for entry in fs::read_dir(root())? {
                let entry = entry?;
                if !entry.file_type()?.is_dir() || !valid_id(&entry.file_name().to_string_lossy()) {
                    continue;
                }
                let dir = entry.path();
                private(&dir)?;
                if let Some(view) = status(&dir)?
                    && base.as_ref().is_none_or(|b| b == &view.base)
                    && wire.as_ref().is_none_or(|w| w == &view.wire)
                {
                    show(&view)?;
                    found = true;
                }
            }
            if !found && parent.is_none() && !report::machine() {
                println!("No matching Wire sessions.");
            }
            return Ok(());
        }
        Request::Join { profile, .. } => {
            profile.validate()?;
            (&profile.base, &profile.wire)
        }
        Request::Leave { base, wire } => {
            validate_names(base, wire)?;
            (base, wire)
        }
    };
    let id = session_id(base, wire);
    let dir = session_dir(&id);
    let guard = try_lock(&root().join(format!("{id}.lock")))?
        .context("Wire setup or removal already in progress")?;
    if matches!(request, Request::Leave { .. }) {
        ensure!(dir.try_exists()?, "{base}/{wire} is not joined");
    }
    private(&dir)?;
    let persistent = dir.join("profile.json").try_exists()?;
    if let Request::Join { profile, persist } = request {
        ensure!(
            !persistent,
            "Wire already persisted; run basedef wire status or wire leave"
        );
        let running = run_lock(&dir)?.context("Wire already joined on this computer")?;
        forget(&dir, "status.json")?;
        forget(&dir, "stop")?;
        if persist {
            ensure!(
                !startup::installed(&id)?,
                "persistent Wire already installed; use wire leave first"
            );
            ensure!(
                state::inspect(&executable(&dir))?.is_none(),
                "existing Wire worker; inspect the previous session before joining"
            );
            drop(running);
            let connected = match persist_session(&id, &dir, &profile).await {
                Ok(view) => view,
                Err(error) => {
                    stop(&id, &dir, true)
                        .await
                        .with_context(|| format!("{error:#}; cleanup failed"))?;
                    return Err(error);
                }
            };
            show(&connected)
        } else {
            drop(guard);
            let result = session::run(&profile, false, show, parent).await;
            forget(&dir, "status.json")?;
            result?;
            show(&View::new(&profile.base, &profile.wire, false, "left"))
        }
    } else {
        stop(&id, &dir, persistent).await?;
        show(&View::new(base, wire, persistent, "left"))
    }
}

// Elevate only after signing a Wire-specific session as the developer. No
// secret appears in argv, environment variables or the machine output stream.
fn send(event: Result<&View, String>) -> Result<()> {
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, &event)?;
    out.write_all(b"\n")?;
    out.flush()?;
    Ok(())
}

pub(crate) async fn admin() -> Result<()> {
    ensure!(
        elevated(),
        "Wire helper requires local administrator access"
    );
    let mut data = Vec::new();
    io::stdin()
        .lock()
        .take(1024 * 1024)
        .read_until(b'\n', &mut data)?;
    let request: Request = serde_json::from_slice(&data)
        .map_err(|_| anyhow::anyhow!("invalid Wire helper request"))?;
    drop(data);
    let (closed, rx) = oneshot::channel();
    std::thread::spawn(move || {
        let _ = io::stdin().read(&mut [0]);
        let _ = closed.send(());
    });
    if let Err(e) = handle(request, |v| send(Ok(v)), Some(rx)).await {
        send(Err(format!("{e:#}")))?;
    }
    Ok(())
}

pub(super) async fn execute(request: Request) -> Result<()> {
    if elevated() {
        return handle(
            request,
            |v| {
                v.display();
                Ok(())
            },
            None,
        )
        .await;
    }
    #[cfg(windows)]
    bail!("Run basedef wire from an Administrator terminal under your developer account");
    #[cfg(unix)]
    {
        use std::io::IsTerminal;
        use tokio::{
            io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
            process::Command,
        };
        let program = ["/usr/bin/sudo", "/usr/bin/doas", "/usr/local/bin/doas"]
            .into_iter()
            .find(|p| Path::new(p).is_file())
            .context("install sudo or doas to set up workstation networking")?;
        let mut command = Command::new(program);
        if report::unattended()
            || !io::stdin().is_terminal()
            || !io::stderr().is_terminal()
            || env::var_os("CI").is_some()
        {
            command.arg("-n");
        }
        let mut child = command
            .arg(env::current_exe()?)
            .arg("internal-wire-admin")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()?;
        let mut input = child.stdin.take().unwrap();
        let mut bytes = serde_json::to_vec(&request)?;
        bytes.push(b'\n');
        let sent = input.write_all(&bytes).await;
        drop(bytes);
        let mut out = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut error = None;
        let mut empty = matches!(request, Request::Status { .. });
        let mut pipe = Some(input);
        let interrupted = session::interrupt();
        tokio::pin!(interrupted);
        loop {
            let line = tokio::select! {
                line = out.next_line() => line?,
                _ = &mut interrupted, if pipe.is_some() => {
                    pipe.take();
                    continue;
                }
            };
            let Some(line) = line else { break };
            match serde_json::from_str::<Result<View, String>>(&line)
                .context("invalid local Wire response")?
            {
                Ok(view) => {
                    empty = false;
                    view.display();
                }
                Err(reason) => error = Some(reason),
            }
        }
        let status = child.wait().await?;
        ensure!(
            status.success(),
            "Wire administrator helper failed ({status}); authorize sudo or doas as your normal developer user"
        );
        sent?;
        if let Some(error) = error {
            bail!(error)
        }
        if empty && !report::machine() {
            println!("No matching Wire sessions.");
        }
        Ok(())
    }
}
