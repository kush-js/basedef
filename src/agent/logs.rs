//! One independent Docker log reader per opted-in container. No collector work
//! runs on the routing or deployment path, and the agent never tails itself.

use super::Context;
use crate::{
    deploy,
    docker::{Docker, LogStream},
    manifest::Manifest,
    otel::{self, Exporter, KeyValue, LogRecord, attr},
};
use anyhow::{Context as _, Result};
use std::{collections::BTreeMap, time::Duration};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{
    sync::oneshot,
    task::JoinHandle,
    time::{Instant, sleep, sleep_until, timeout},
};

const BATCH_BYTES: usize = 256 * 1024;
const BATCH_RECORDS: usize = 128;
const FLUSH_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(crate) struct Forwarders {
    targets: BTreeMap<String, Exporter>,
    readers: BTreeMap<String, Reader>,
}

struct Reader {
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

/// Stage all credentials before changing any subscriptions. Reapplying the same
/// settings keeps the current stream; a new recipient never gets old history.
pub(super) async fn configure(ctx: &Context, m: &Manifest) -> Result<()> {
    let since = otel::now();
    let mut next = Forwarders::default();
    let mut current = Vec::new();
    for (name, svc) in m.workloads().filter(|(_, s)| s.hosts.contains(&ctx.host)) {
        let Some(otel) = m.logging_for(name, svc).and_then(|log| log.otel.as_ref()) else {
            continue;
        };
        let target = otel
            .agent(ctx, m)
            .await
            .with_context(|| format!("{name}: configuring logging.otel"))?;
        next.targets.insert(name.clone(), target);
        let h = deploy::history(ctx, name)?;
        if !h.stopped
            && let Some(release) = h.releases.into_iter().next()
        {
            current.push((name, release));
        }
    }
    let mut old = ctx.logs.lock().await;
    for (name, release) in current {
        let unchanged = old
            .targets
            .get(name)
            .is_some_and(|t| t.same_target(&next.targets[name]));
        for id in &release.containers {
            if unchanged
                && let Some(reader) = old.readers.remove(id)
                && !reader.task.is_finished()
            {
                next.readers.insert(id.clone(), reader);
            } else {
                next.start(ctx, name, &release.version, id, since);
            }
        }
    }
    // An opt-out or credential change revokes the old destination immediately.
    for reader in old.readers.values() {
        reader.task.abort();
    }
    *old = next;
    Ok(())
}

impl Forwarders {
    fn start(&mut self, ctx: &Context, name: &str, version: &str, id: &str, since: u64) {
        let Some(target) = self.targets.get(name) else {
            return;
        };
        if self.readers.contains_key(id) {
            return;
        }
        let resource = vec![
            attr("service.name", name),
            attr("service.version", version),
            attr("service.namespace", &ctx.base),
            attr("service.instance.id", id),
            attr("container.id", id),
            attr("host.name", &ctx.host),
            attr("basedef.base", &ctx.base),
        ];
        let tail = Tail {
            docker: ctx.docker.clone(),
            target: target.clone(),
            resource,
            id: id.into(),
            since,
            records: Vec::new(),
            bytes: 0,
            next_warning: Instant::now(),
        };
        let (stop, rx) = oneshot::channel();
        let task = tokio::spawn(tail.run(rx));
        self.readers.insert(id.into(), Reader { stop, task });
    }
}

pub(crate) async fn start(ctx: &Context, name: &str, version: &str, id: &str, since: u64) {
    ctx.logs.lock().await.start(ctx, name, version, id, since);
}

pub(crate) async fn stop(ctx: &Context, id: &str) {
    if let Some(reader) = ctx.logs.lock().await.readers.remove(id) {
        // The reader flushes its bounded final batch independently of the Deploy.
        let _ = reader.stop.send(());
    }
}

pub(super) async fn shutdown(ctx: &Context) {
    let readers = std::mem::take(&mut ctx.logs.lock().await.readers);
    let tasks = readers.into_values().map(|r| {
        let _ = r.stop.send(());
        r.task
    });
    if timeout(
        Duration::from_secs(3),
        futures_util::future::join_all(tasks),
    )
    .await
    .is_err()
    {
        eprintln!("warning: timed out flushing application logs");
    }
}

struct Tail {
    docker: Docker,
    target: Exporter,
    resource: Vec<KeyValue>,
    id: String,
    since: u64,
    records: Vec<LogRecord>,
    bytes: usize,
    next_warning: Instant,
}

fn parse_frame(frame: &[u8]) -> Option<(u64, &[u8])> {
    let space = frame.iter().position(|b| *b == b' ')?;
    let stamp = std::str::from_utf8(&frame[..space]).ok()?;
    let nanos = OffsetDateTime::parse(stamp, &Rfc3339)
        .ok()?
        .unix_timestamp_nanos();
    let line = &frame[space + 1..];
    Some((
        nanos.try_into().ok()?,
        line.strip_suffix(b"\n").unwrap_or(line),
    ))
}

impl Tail {
    fn warn(&mut self, msg: impl std::fmt::Display) {
        let now = Instant::now();
        if now >= self.next_warning {
            eprintln!("warning: Docker log forwarding for {}: {msg}", self.id);
            self.next_warning = now + Duration::from_secs(30);
        }
    }

    async fn flush(&mut self) {
        if self.records.is_empty() {
            return;
        }
        let records = std::mem::take(&mut self.records);
        let count = records.len();
        self.bytes = 0;
        if let Err(err) = self.target.send(self.resource.clone(), records).await {
            self.warn(format_args!("{err} (batch of {count} records)"));
        }
    }

    async fn run(mut self, mut stop: oneshot::Receiver<()>) {
        let mut delay = Duration::from_secs(1);
        loop {
            let since = format!(
                "{}.{:09}",
                self.since / 1_000_000_000,
                self.since % 1_000_000_000
            );
            let stream = tokio::select! {
                _ = &mut stop => return,
                result = self.docker.log_stream(&self.id, true, true, None, Some(&since)) => result,
            };
            let cursor = self.since;
            match stream {
                Ok(mut stream) => {
                    let result = self.read(&mut stream, &mut stop).await;
                    self.flush().await;
                    match result {
                        Ok(true) => return,
                        Ok(false) => {} // EOF on Docker restart: reattach to the same ID.
                        Err(err) => self.warn(err),
                    }
                }
                Err(err) => self.warn(err),
            }
            if cursor != self.since {
                delay = Duration::from_secs(1);
            }
            tokio::select! {
                _ = &mut stop => return,
                _ = sleep(delay) => {}
            }
            delay = (delay * 2).min(Duration::from_secs(30));
        }
    }

    /// True means intentional shutdown, false means the stream needs reconnecting.
    async fn read(
        &mut self,
        stream: &mut LogStream,
        stop: &mut oneshot::Receiver<()>,
    ) -> Result<bool> {
        let from = self.since;
        let mut deadline = Instant::now();
        loop {
            let frame = tokio::select! {
                _ = &mut *stop => return Ok(true),
                _ = sleep_until(deadline), if !self.records.is_empty() => {
                    self.flush().await;
                    continue;
                }
                result = stream.next() => result?,
            };
            let Some((stream, frame)) = frame else {
                return Ok(false);
            };
            let Some((timestamp, line)) = parse_frame(&frame) else {
                self.warn("skipping an invalid timestamped frame");
                continue;
            };
            if timestamp < from {
                continue;
            }
            self.since = self.since.max(timestamp.saturating_add(1));
            if line.len() > BATCH_BYTES {
                self.warn("dropping a log record larger than 256 KiB");
                continue;
            }
            if self.bytes + line.len() > BATCH_BYTES {
                self.flush().await;
            }
            if self.records.is_empty() {
                deadline = Instant::now() + FLUSH_INTERVAL;
            }
            self.bytes += line.len();
            let mut message = String::from_utf8_lossy(line).into_owned();
            self.target.redact(&mut message);
            let stderr = stream == 2;
            let mut record = otel::record(timestamp, message, stderr);
            record.attributes.push(attr(
                "log.iostream",
                if stderr { "stderr" } else { "stdout" },
            ));
            self.records.push(record);
            if self.records.len() == BATCH_RECORDS {
                self.flush().await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docker_timestamp_preserves_subsecond_order_and_unmodified_message() {
        let (time, body) = parse_frame(b"1970-01-01T00:00:01.000000012Z   hello world \n").unwrap();
        assert_eq!(time, 1_000_000_012);
        assert_eq!(body, b"  hello world ");
        assert_eq!(parse_frame(b"missing time\n"), None);
    }
}
