//! Operator-only Deploy output. An active command owns its sinks; agent tasks,
//! credentials, diagnostics and interactive commands never inherit the capture.

use crate::{
    manifest::Manifest,
    otel::{Exporter, KeyValue, LogRecord, Otel, attr, now, record},
    report,
    rpc::Request,
    state, terminal,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    env, fmt,
    fs::File,
    io::{self, BufWriter, Seek, Write},
    path::PathBuf,
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
    sync::mpsc,
    task::JoinHandle,
    time::{Instant, timeout, timeout_at},
};

const MAX_LINE: usize = 16 * 1024;
const OMITTED: &str = "[line omitted: more than 16 KiB]";

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Output {
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<FileOutput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    otel: Option<Otel>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileOutput {
    path: PathBuf,
}

impl Output {
    pub fn validate(&self) -> Result<()> {
        if let Some(file) = &self.file {
            let path = file.path.to_string_lossy();
            ensure!(
                !path.trim().is_empty() && !path.contains('\0'),
                "output.file.path must be a nonempty directory path"
            );
        }
        if let Some(otel) = &self.otel {
            otel.validate(true)?;
        }
        Ok(())
    }

    pub(crate) fn start(
        self,
        m: &Manifest,
        command: &'static str,
        destination: Option<&str>,
    ) -> Option<Session> {
        let file = self
            .file
            .and_then(|file| match LogFile::stage(file, command) {
                Ok(file) => Some(file),
                Err(err) => {
                    eprintln!("warning: output.file disabled: {err}");
                    None
                }
            });
        let remote = self
            .otel
            .as_ref()
            .and_then(|otel| match otel.operator(m, destination) {
                Ok(exporter) => {
                    let mut resource = vec![
                        attr("service.name", "basedef"),
                        attr("basedef.base", &m.base),
                        attr("basedef.command", command),
                    ];
                    if let Some(name) = destination {
                        resource.push(attr("basedef.destination", name));
                    }
                    Some(Remote::start(exporter, resource))
                }
                Err(err) => {
                    eprintln!("warning: output.otel disabled: {err}");
                    None
                }
            });
        if file.is_none() && remote.is_none() {
            return None;
        }
        let mut session = Session {
            file,
            remote,
            command,
            secrets: BTreeSet::new(),
            workload: Vec::new(),
        };
        for name in [
            "BASEDEF_DEPLOY_TOKEN",
            "ACTIONS_ID_TOKEN_REQUEST_TOKEN",
            "GITHUB_TOKEN",
            "CI_JOB_TOKEN",
        ] {
            session.protect_env(name);
        }
        if let Some(registry) = &m.registry
            && let Some(key) = registry.password.strip_prefix("env://")
        {
            session.protect_env(key);
        }
        // No exporter to perform header redaction if one of the bindings failed.
        if session.remote.is_none()
            && let Some(otel) = self.otel
        {
            for key in otel
                .headers
                .values()
                .filter_map(|v| v.strip_prefix("env://"))
            {
                session.protect_env(key);
            }
        }
        session.write(
            format!("basedef {command} started: {}", m.base),
            Event::Progress,
        );
        Some(session)
    }
}

// Do not put a growing log in the checkout while Git, hooks or Buildx are
// reading it, even when several Services select their versions in sequence.
struct LogFile {
    path: PathBuf,
    spool: BufWriter<File>,
}

impl LogFile {
    fn stage(config: FileOutput, command: &str) -> io::Result<Self> {
        let name = format!(
            "{}-{}-{:016x}.log",
            now(),
            command.replace(' ', "-"),
            rand::random::<u64>()
        );
        let file = state::spool(&env::temp_dir().join(&name))?;
        Ok(Self {
            path: config.path.join(name),
            spool: BufWriter::new(file),
        })
    }

    fn save(mut self) -> io::Result<()> {
        self.spool.flush()?;
        let src = self.spool.get_mut();
        src.rewind()?;
        let _directory = state::private_dir(self.path.parent().unwrap())?;
        let mut dest = state::private_file(&self.path)?;
        io::copy(src, &mut dest)?;
        Ok(())
    }
}

struct Remote {
    exporter: Exporter,
    tx: mpsc::Sender<LogRecord>,
    worker: JoinHandle<()>,
    warned: bool,
}

impl Remote {
    fn start(exporter: Exporter, resource: Vec<KeyValue>) -> Self {
        let (tx, mut rx) = mpsc::channel(256);
        let client = exporter.clone();
        let worker = tokio::spawn(async move {
            let mut warned = false;
            while let Some(first) = rx.recv().await {
                let mut batch = vec![first];
                let deadline = Instant::now() + Duration::from_millis(250);
                while batch.len() < 32 {
                    let Ok(Some(next)) = timeout_at(deadline, rx.recv()).await else {
                        break;
                    };
                    batch.push(next);
                }
                if let Err(err) = client.send(resource.clone(), batch).await
                    && !warned
                {
                    eprintln!("warning: output.otel export failed: {err}");
                    warned = true;
                }
            }
        });
        Self {
            exporter,
            tx,
            worker,
            warned: false,
        }
    }

    async fn finish(mut self) {
        drop(self.tx);
        match timeout(Duration::from_secs(4), &mut self.worker).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => eprintln!("warning: output.otel exporter stopped unexpectedly"),
            Err(_) => {
                self.worker.abort();
                eprintln!("warning: output.otel flush timed out; some records were lost");
            }
        }
    }
}

enum Event {
    Progress,
    Stream(&'static str),
    Succeeded,
    Failed,
}

pub(crate) struct Session {
    file: Option<LogFile>,
    remote: Option<Remote>,
    command: &'static str,
    secrets: BTreeSet<String>,
    workload: Vec<KeyValue>,
}

tokio::task_local! { static CURRENT: RefCell<Session>; }

impl Session {
    pub(crate) async fn run(self, operation: impl Future<Output = Result<()>>) -> Result<()> {
        let command = self.command;
        CURRENT
            .scope(RefCell::new(self), async {
                let result = operation.await;
                let remote = CURRENT.with(|session| {
                    let mut log = session.borrow_mut();
                    match &result {
                        Ok(()) => {
                            log.write(format!("basedef {command} succeeded"), Event::Succeeded)
                        }
                        Err(err) => {
                            log.write(format!("basedef {command} failed: {err:#}"), Event::Failed)
                        }
                    }
                    if let Some(file) = log.file.take()
                        && let Err(err) = file.save()
                    {
                        eprintln!("warning: output.file could not save Deploy log: {err}");
                    }
                    log.remote.take()
                });
                if let Some(remote) = remote {
                    remote.finish().await;
                }
                result
            })
            .await
    }

    fn protect_env(&mut self, name: &str) {
        if let Ok(value) = env::var(name) {
            self.protect(&value);
        }
    }

    fn protect(&mut self, value: &str) {
        for line in value
            .lines()
            .filter(|v| !v.is_empty() && v.len() <= MAX_LINE)
        {
            if !self.secrets.contains(line) {
                self.secrets.insert(line.to_owned());
            }
        }
    }

    fn scrub(&self, mut text: String) -> String {
        if text.len() > MAX_LINE {
            return OMITTED.to_owned();
        }
        if let Some(remote) = &self.remote {
            remote.exporter.redact(&mut text);
            if text.len() > MAX_LINE {
                return OMITTED.to_owned();
            }
        }
        for secret in &self.secrets {
            if text.contains(secret) {
                text = text.replace(secret, "[REDACTED]");
                if text.len() > MAX_LINE {
                    return OMITTED.to_owned();
                }
            }
        }
        text
    }

    fn write(&mut self, text: String, event: Event) {
        let timestamp = now();
        let mut text = self.scrub(text);
        if matches!(event, Event::Failed) && text == OMITTED {
            text = format!("basedef {} failed: {OMITTED}", self.command);
        }
        if let Some(file) = &mut self.file
            && let Err(err) = writeln!(file.spool, "{timestamp} {text}")
        {
            self.file = None;
            eprintln!("warning: output.file write failed: {err}");
        }
        let Some(remote) = &mut self.remote else {
            return;
        };
        // Preserve room for the terminal result even when a verbose build
        // outpaces the collector. A slow collector must never block a pipe.
        if remote.tx.capacity() <= 1 && !matches!(event, Event::Succeeded | Event::Failed) {
            if !remote.warned {
                eprintln!("warning: output.otel queue full; dropping records");
                remote.warned = true;
            }
            return;
        }
        let mut item = record(timestamp, text, matches!(event, Event::Failed));
        item.attributes.extend_from_slice(&self.workload);
        if let Event::Stream(name) = event {
            item.attributes.push(attr("log.iostream", name));
        }
        let _ = remote.tx.try_send(item);
    }
}

fn capture(f: impl FnOnce(&mut Session)) {
    let _ = CURRENT.try_with(|session| f(&mut session.borrow_mut()));
}

pub(crate) fn active() -> bool {
    CURRENT.try_with(|_| ()).is_ok()
}

pub(crate) fn protect_env(name: &str) {
    capture(|session| session.protect_env(name));
}

pub(crate) fn protect<'a>(values: impl Iterator<Item = &'a String>) {
    capture(|session| values.for_each(|value| session.protect(value)));
}

pub(crate) fn service(name: &str) {
    capture(|s| {
        if s.remote.is_some() {
            s.workload.clear();
            s.workload
                .push(attr("basedef.service", s.scrub(name.into())));
        }
    });
}

pub(crate) fn release(version: &str) {
    capture(|s| {
        if s.remote.is_some() {
            s.workload
                .push(attr("basedef.release", s.scrub(version.into())));
        }
    });
}

pub(crate) fn note(message: fmt::Arguments<'_>) {
    capture(|s| s.write(message.to_string(), Event::Progress));
}

// Describe long-running local steps without inserting new lines into plain
// transcripts. Docker/Buildx can manage its own live display while it runs.
pub(crate) fn stage(message: fmt::Arguments<'_>) {
    if report::streaming() || terminal::enabled() {
        progress(message);
    } else {
        note(message);
    }
}

pub(crate) fn progress(message: fmt::Arguments<'_>) {
    if report::machine() {
        report::emit(serde_json::json!({"event":"progress","message":message.to_string()}));
    } else {
        terminal::progress(message);
    }
    note(message);
}

pub(crate) fn host(name: &str, req: &Request, line: &str) {
    if report::machine() {
        report::host(name, req, line);
    } else {
        terminal::host(name, req, line);
    }
    // A Host control frame can be much larger than a Deploy log record.
    let line = if line.len() > MAX_LINE { OMITTED } else { line };
    note(format_args!("[{name}] {line}"));
}

// Only the CLI writes to machine stdout. Set before any intentional stdin
// pipes (Docker RPC, login and the SSH setup script).
pub(crate) fn child(cmd: &mut std::process::Command) {
    if report::unattended() {
        cmd.stdin(Stdio::null())
            .env("NO_COLOR", "1")
            .env("BUILDKIT_PROGRESS", "plain")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env("SSH_ASKPASS", "");
    }
    if report::machine() {
        cmd.stdout(io::stderr());
    }
}

pub(crate) async fn status(cmd: &mut Command) -> io::Result<ExitStatus> {
    // A lost Deploy lease cancels the command even without a capture sink.
    cmd.kill_on_drop(true);
    child(cmd.as_std_mut());
    if !active() {
        return cmd.status().await;
    }
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let stdout = child.stdout.take().unwrap();
    wait(&mut child, async {
        if report::machine() {
            tee(stdout, io::stderr(), "stdout").await;
        } else {
            tee(stdout, io::stdout(), "stdout").await;
        }
        Ok(())
    })
    .await
}

// Both pipes must drain while the child runs. A background descendant can
// keep either descriptor open indefinitely after the direct child exits.
pub(crate) async fn wait(
    child: &mut Child,
    exchange: impl Future<Output = io::Result<()>>,
) -> io::Result<ExitStatus> {
    let Some(stderr) = child.stderr.take() else {
        exchange.await?;
        return child.wait().await;
    };
    let pipes = async {
        tokio::try_join!(exchange, async {
            tee(stderr, io::stderr(), "stderr").await;
            Ok(())
        })?;
        Ok::<_, io::Error>(())
    };
    tokio::pin!(pipes);
    tokio::select! {
        done = &mut pipes => {
            done?;
            child.wait().await
        }
        status = child.wait() => {
            match timeout(Duration::from_millis(500), pipes).await {
                Ok(result) => result?,
                Err(_) => note(format_args!("child exited; closing inherited output pipes")),
            }
            status
        }
    }
}

async fn tee(mut src: impl AsyncRead + Unpin, mut dest: impl Write, stream: &'static str) {
    let mut buf = vec![0u8; 8192];
    let mut line = Vec::new();
    let mut oversized = false;
    let emit = |bytes: &[u8]| {
        capture(|s| {
            s.write(
                String::from_utf8_lossy(bytes).into_owned(),
                Event::Stream(stream),
            );
        })
    };
    loop {
        let n = match src.read(&mut buf).await {
            Ok(0) => {
                if !line.is_empty() {
                    emit(&line);
                }
                return;
            }
            Ok(n) => n,
            Err(err) => {
                eprintln!("warning: reading {stream}: {err}");
                return;
            }
        };
        let _ = dest.write_all(&buf[..n]).and_then(|_| dest.flush());
        // Reassemble split credentials and UTF-8 before redacting. Never
        // export fragments of an oversized line, even across read boundaries.
        for part in buf[..n].split_inclusive(|&b| b == b'\n') {
            let content = part.strip_suffix(b"\n");
            let bytes = content.unwrap_or(part);
            if !oversized {
                if line.len() + bytes.len() > MAX_LINE {
                    emit(OMITTED.as_bytes());
                    line.clear();
                    oversized = true;
                } else if content.is_none() || !line.is_empty() {
                    line.extend_from_slice(bytes);
                }
            }
            if content.is_some() {
                if !oversized {
                    let whole = if line.is_empty() { bytes } else { &line };
                    emit(whole.strip_suffix(b"\r").unwrap_or(whole));
                }
                line.clear();
                oversized = false;
            }
        }
    }
}
