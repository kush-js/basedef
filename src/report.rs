//! CLI-only rendering. The Host protocol still carries the original text lines.

use crate::{manifest::label, rpc::Request};
use serde::{Serialize, Serializer};
use std::{
    io::{self, StdoutLock, Write},
    sync::{LazyLock, Mutex, MutexGuard},
};

#[derive(Default)]
struct Report {
    machine: bool,
    streaming: bool,
    unattended: bool,
    started: bool,
    closed: bool,
}

fn report() -> MutexGuard<'static, Report> {
    static REPORT: LazyLock<Mutex<Report>> = LazyLock::new(Default::default);
    REPORT.lock().unwrap()
}

pub(crate) fn configure(json: bool, jsonl: bool, non_interactive: bool) {
    *report() = Report {
        machine: json || jsonl,
        streaming: jsonl,
        unattended: json || jsonl || non_interactive,
        ..Report::default()
    };
}

pub(crate) fn machine() -> bool {
    report().machine
}

pub(crate) fn streaming() -> bool {
    report().streaming
}

pub(crate) fn unattended() -> bool {
    report().unattended
}

// Hold the lock through the entire record, including its delimiter. A lost
// stdout closes only this sink: the caller must still drain pending Host work.
fn write(end: bool, body: impl FnOnce(&mut StdoutLock<'_>, bool) -> io::Result<()>) {
    let mut report = report();
    if report.closed {
        return;
    }
    let result = (|| -> io::Result<()> {
        let mut out = io::stdout().lock();
        if !report.streaming {
            if !report.started {
                out.write_all(br#"{"results":["#)?;
            } else if !end {
                out.write_all(b",")?;
            }
        }
        body(&mut out, report.streaming)?;
        if report.streaming || end {
            out.write_all(b"\n")?;
            out.flush()?;
        }
        Ok(())
    })();
    report.started = true;
    report.closed = end || result.is_err();
}

pub(crate) fn emit(event: impl Serialize) {
    write(false, |out, _| Ok(serde_json::to_writer(out, &event)?));
}

pub(crate) fn finish(code: u8, error: Option<&str>) {
    write(true, |out, lines| {
        if lines {
            out.write_all(br#"{"event":"result","#)?;
        } else {
            out.write_all(b"],")?;
        }
        write!(out, r#""ok":{},"exit_code":{code},"error":"#, code == 0)?;
        serde_json::to_writer(&mut *out, &error)?;
        out.write_all(b"}")
    });
}

#[derive(Serialize)]
#[serde(tag = "event", rename_all = "lowercase")]
pub(crate) enum Row<'a> {
    #[serde(rename = "host")]
    Online {
        base: &'a str,
    },
    Status {
        service: &'a str,
        state: &'a str,
        ready: Option<u64>,
        replicas: Option<u64>,
        release: Option<&'a str>,
    },
    Route {
        address: &'a str,
        target: &'a str,
    },
    Release {
        state: &'a str,
        version: &'a str,
        image: &'a str,
        #[serde(serialize_with = "serialize_containers")]
        containers: &'a str,
    },
    #[serde(skip)]
    Other,
}

fn serialize_containers<S: Serializer>(ids: &str, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(ids.split_ascii_whitespace())
}

fn token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic())
}

fn status(line: &str) -> Option<Row<'_>> {
    let (service, rest) = line.split_once(' ')?;
    if service == "Host" {
        let (host, base) = rest.split_once(" online; Base ")?;
        return (label(host) && label(base)).then_some(Row::Online { base });
    }
    if !label(service) {
        return None;
    }
    if rest == "not deployed" {
        return Some(Row::Status {
            service,
            state: rest,
            ready: None,
            replicas: None,
            release: None,
        });
    }
    let (state, rest) = rest.split_once(' ')?;
    let (counts, release) = rest.split_once(" Release ")?;
    let (ready, replicas) = counts.split_once('/')?;
    if !matches!(state, "healthy" | "degraded" | "stopped") || !token(release) {
        return None;
    }
    Some(Row::Status {
        service,
        state,
        ready: Some(ready.parse().ok()?),
        replicas: Some(replicas.parse().ok()?),
        release: Some(release),
    })
}

fn route(line: &str) -> Option<Row<'_>> {
    let (address, target) = line.split_once(" -> ")?;
    let (name, port) = address.rsplit_once(':')?;
    (name.split('.').all(label) && port.parse::<u16>().is_ok() && !target.is_empty())
        .then_some(Row::Route { address, target })
}

fn release(line: &str) -> Option<Row<'_>> {
    let mut fields = line.splitn(4, ' ');
    let state = fields.next()?;
    let version = fields.next()?;
    let image = fields.next()?;
    let containers = fields.next()?;
    (matches!(state, "current" | "retained")
        && token(version)
        && token(image)
        && containers.split(' ').all(token))
    .then_some(Row::Release {
        state,
        version,
        image,
        containers,
    })
}

pub(crate) fn row<'a>(req: &Request, line: &'a str) -> Row<'a> {
    match req {
        Request::Status(_) => status(line),
        Request::Routes => route(line),
        Request::History(_) => release(line),
        _ => None,
    }
    .unwrap_or(Row::Other)
}

#[derive(Serialize)]
struct Host<'a, T> {
    host: &'a str,
    #[serde(flatten)]
    data: T,
}

#[derive(Serialize)]
#[serde(tag = "event", rename_all = "lowercase")]
enum Text<'a> {
    Log { line: &'a str },
    Exec { line: &'a str },
    Audit { line: &'a str },
    Message { message: &'a str },
}

pub(crate) fn host(name: &str, req: &Request, line: &str) {
    let data = match row(req, line) {
        Row::Other => match req {
            Request::Logs { .. } => Text::Log { line },
            Request::Exec { .. } => Text::Exec { line },
            Request::Audit => Text::Audit { line },
            _ => Text::Message { message: line },
        },
        data => return emit(Host { host: name, data }),
    };
    emit(Host { host: name, data });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_is_request_specific_and_does_not_discard_unknown_fields() {
        let line = "api degraded 1/2 Release sha256:abc";
        let req = Request::Status(None);
        assert!(matches!(
            row(&req, line),
            Row::Status {
                service: "api",
                state: "degraded",
                ready: Some(1),
                replicas: Some(2),
                release: Some("sha256:abc"),
            }
        ));
        let exec = Request::Exec {
            service: "api".into(),
            argv: vec![],
        };
        assert!(matches!(row(&exec, line), Row::Other));
        for unknown in [
            "api draining 1/2 Release v1",
            "api stopped 0/? Release v1",
            "api healthy 1/1 Release v1 extra",
            "api not deployed yet",
        ] {
            assert!(matches!(row(&req, unknown), Row::Other));
        }
    }

    #[test]
    fn multi_target_routes_are_not_split_like_container_ids() {
        let targets = "10.0.0.1:3000, Wire peer west";
        assert!(matches!(
            row(&Request::Routes, "api.wire:80 -> 10.0.0.1:3000, Wire peer west"),
            Row::Route { address: "api.wire:80", target } if target == targets
        ));
        let data = row(
            &Request::History("api".into()),
            "retained v1 sha256:abc c1 c2",
        );
        let event = serde_json::to_value(Host { host: "edge", data }).unwrap();
        assert_eq!(event["containers"], serde_json::json!(["c1", "c2"]));
    }
}
