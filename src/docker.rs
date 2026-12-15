//! Docker Engine HTTP API on the local Unix socket. No daemon TCP listener.

use anyhow::{Context as _, Result, bail, ensure};
use bytes::{Buf, Bytes, BytesMut};
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Clone)]
pub struct Docker(Client);

// Ignore error bodies for operations that can include user data or secret values.
async fn checked(req: RequestBuilder) -> Result<Response> {
    let response = req.send().await.context("connecting to Docker Engine")?;
    Ok(response.error_for_status()?)
}

pub fn append_file<W: std::io::Write>(
    builder: &mut tar::Builder<W>,
    name: &Path,
    data: &[u8],
    mode: u32,
    uid: u64,
) -> Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_size(data.len() as u64);
    header.set_mode(mode);
    header.set_uid(uid);
    header.set_cksum();
    builder.append_data(&mut header, name, data)?;
    Ok(())
}

fn frame_size(header: &[u8]) -> Result<usize> {
    ensure!(
        matches!(header[0], 1 | 2) && header[1..4] == [0; 3],
        "bad Docker multiplex header"
    );
    let n = u32::from_be_bytes(header[4..8].try_into()?) as usize;
    ensure!(n <= 16 * 1024 * 1024, "oversized Docker stream frame");
    Ok(n)
}

/// Docker multiplexing frames can straddle HTTP chunks or share a chunk.
pub(crate) struct LogStream {
    response: Response,
    pending: BytesMut,
}

impl LogStream {
    pub async fn next(&mut self) -> Result<Option<(u8, Bytes)>> {
        loop {
            if self.pending.len() >= 8 {
                let n = frame_size(&self.pending)?;
                if self.pending.len() >= 8 + n {
                    let stream = self.pending[0];
                    self.pending.advance(8);
                    return Ok(Some((stream, self.pending.split_to(n).freeze())));
                }
            }
            let Some(chunk) = self.response.chunk().await? else {
                ensure!(self.pending.is_empty(), "incomplete Docker log frame");
                return Ok(None);
            };
            self.pending.extend_from_slice(&chunk);
        }
    }
}

impl Docker {
    pub fn new() -> Result<Self> {
        let client = Client::builder()
            .no_proxy()
            .unix_socket("/var/run/docker.sock")
            .connect_timeout(Duration::from_secs(5))
            .build()?;
        Ok(Self(client))
    }
    pub fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.0
            .request(method, format!("http://localhost/v1.44{path}"))
    }
    pub async fn inspect(&self, name: &str) -> Result<Option<Value>> {
        let r = self
            .request(Method::GET, &format!("/containers/{name}/json"))
            .send()
            .await?;
        if r.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        Ok(Some(r.error_for_status()?.json().await?))
    }
    pub async fn image_id(&self, image: &str) -> Result<Option<String>> {
        let r = self
            .request(Method::GET, &format!("/images/{image}/json"))
            .send()
            .await?;
        if r.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let v: Value = r.error_for_status()?.json().await?;
        Ok(Some(v["Id"].as_str().context("missing image ID")?.into()))
    }
    pub async fn image(&self, image: &str) -> Result<()> {
        if self.image_id(image).await?.is_none() {
            self.pull(image, None).await?;
        }
        Ok(())
    }
    pub async fn pull(&self, image: &str, auth: Option<String>) -> Result<()> {
        let (repo, tag) = image
            .split_once('@')
            .or_else(|| image.rsplit_once(':').filter(|(_, v)| !v.contains('/')))
            .unwrap_or((image, "latest"));
        let mut req = self
            .request(Method::POST, "/images/create")
            .query(&[("fromImage", repo), ("tag", tag)]);
        if let Some(auth) = auth {
            req = req.header("X-Registry-Auth", auth);
        }
        let mut response = checked(req)
            .await
            .with_context(|| format!("pull {image}"))?;
        // Engine returns HTTP 200 even when the subsequent stream reports a failed pull.
        let mut pending = BytesMut::new();
        while let Some(chunk) = response.chunk().await? {
            pending.extend_from_slice(&chunk);
            while let Some(end) = pending.iter().position(|&c| c == b'\n') {
                let line = pending.split_to(end + 1);
                if !line.iter().all(u8::is_ascii_whitespace) {
                    check_pull(image, &line)?;
                }
            }
        }
        if !pending.is_empty() {
            check_pull(image, &pending)?;
        }
        Ok(())
    }
    pub async fn create(&self, name: &str, config: Value) -> Result<String> {
        let v: Value = checked(
            self.request(Method::POST, "/containers/create")
                .query(&[("name", name)])
                .json(&config),
        )
        .await
        .with_context(|| format!("create container {name}"))?
        .json()
        .await?;
        Ok(v["Id"].as_str().context("missing container ID")?.into())
    }
    pub async fn start(&self, name: &str) -> Result<()> {
        checked(self.request(Method::POST, &format!("/containers/{name}/start")))
            .await
            .with_context(|| format!("start {name}"))?;
        Ok(())
    }
    pub async fn restart(&self, id: &str, seconds: u64) -> Result<()> {
        checked(self.request(
            Method::POST,
            &format!("/containers/{id}/restart?t={seconds}"),
        ))
        .await
        .with_context(|| format!("restart container {id}"))?;
        Ok(())
    }
    pub async fn stop(&self, name: &str, seconds: u64) -> Result<()> {
        let r = self
            .request(
                Method::POST,
                &format!("/containers/{name}/stop?t={seconds}"),
            )
            .send()
            .await?;
        if r.status() != StatusCode::NOT_FOUND {
            r.error_for_status()?;
        }
        Ok(())
    }
    async fn delete(&self, path: &str) -> Result<()> {
        let r = self.request(Method::DELETE, path).send().await?;
        if r.status() != StatusCode::NOT_FOUND {
            r.error_for_status()?;
        }
        Ok(())
    }
    pub async fn remove(&self, name: &str) -> Result<()> {
        self.delete(&format!("/containers/{name}?force=true&v=true"))
            .await
    }
    pub async fn remove_volume(&self, name: &str) -> Result<()> {
        self.delete(&format!("/volumes/{name}")).await
    }
    pub async fn signal(&self, name: &str, signal: &str) -> Result<()> {
        checked(
            self.request(Method::POST, &format!("/containers/{name}/kill"))
                .query(&[("signal", signal)]),
        )
        .await?;
        Ok(())
    }
    pub async fn put(&self, name: &str, path: &str, contents: &[u8], mode: u32) -> Result<()> {
        self.put_owned(name, path, contents, mode, 0).await
    }
    pub async fn put_owned(
        &self,
        name: &str,
        path: &str,
        contents: &[u8],
        mode: u32,
        uid: u64,
    ) -> Result<()> {
        let path = Path::new(path);
        let mut archive = tar::Builder::new(Vec::new());
        append_file(
            &mut archive,
            Path::new(path.file_name().context("missing filename")?),
            contents,
            mode,
            uid,
        )?;
        let dir = path.parent().context("missing directory")?;
        // copyUIDGID asks the daemon to use the container's configured user.
        // An explicit non-root file owner on the scratch writer must come from the tar.
        let ownership = if uid == 0 { "true" } else { "false" };
        checked(
            self.request(Method::PUT, &format!("/containers/{name}/archive"))
                .query(&[
                    ("path", dir.to_string_lossy().as_ref()),
                    ("copyUIDGID", ownership),
                ])
                .header("Content-Type", "application/x-tar")
                .body(archive.into_inner()?),
        )
        .await?;
        Ok(())
    }
    pub async fn exec(&self, name: &str, argv: &[&str]) -> Result<Vec<u8>> {
        self.exec_input(name, argv, &[]).await
    }
    pub async fn exec_input(&self, name: &str, argv: &[&str], input: &[u8]) -> Result<Vec<u8>> {
        let config = json!({"AttachStdin":!input.is_empty(),"AttachStdout":true,"AttachStderr":true,"Cmd":argv});
        let v: Value = checked(
            self.request(Method::POST, &format!("/containers/{name}/exec"))
                .json(&config),
        )
        .await?
        .json()
        .await?;
        let id = v["Id"].as_str().context("missing exec ID")?;
        let r = checked(
            self.request(Method::POST, &format!("/exec/{id}/start"))
                .header("Connection", "Upgrade")
                .header("Upgrade", "tcp")
                .json(&json!({"Detach":false,"Tty":false})),
        )
        .await?;
        let mut pipe = r.upgrade().await?;
        if !input.is_empty() {
            pipe.write_all(input).await?;
            pipe.shutdown().await?;
        }
        let mut stdout = Vec::new();
        let mut header = [0u8; 8];
        while pipe.read(&mut header[..1]).await? != 0 {
            pipe.read_exact(&mut header[1..]).await?;
            let n = frame_size(&header)?;
            if header[0] == 1 {
                let start = stdout.len();
                ensure!(
                    start + n <= 64 * 1024 * 1024,
                    "Docker exec output exceeds 64 MiB"
                );
                stdout.resize(start + n, 0);
                pipe.read_exact(&mut stdout[start..]).await?;
            } else {
                tokio::io::copy(&mut (&mut pipe).take(n as u64), &mut tokio::io::sink()).await?;
            }
        }
        let v: Value = checked(self.request(Method::GET, &format!("/exec/{id}/json")))
            .await?
            .json()
            .await?;
        ensure!(
            v["Running"] == false && v["ExitCode"] == 0,
            "exec in {name} failed (status {})",
            v["ExitCode"]
        );
        Ok(stdout)
    }
    pub(crate) async fn log_stream(
        &self,
        name: &str,
        follow: bool,
        timestamps: bool,
        tail: Option<usize>,
        since: Option<&str>,
    ) -> Result<LogStream> {
        let req = self
            .request(
                Method::GET,
                &format!("/containers/{name}/logs?stdout=1&stderr=1"),
            )
            .query(&[("follow", follow), ("timestamps", timestamps)])
            .query(&[("tail", tail)])
            .query(&[("since", since)]);
        Ok(LogStream {
            response: checked(req).await?,
            pending: BytesMut::new(),
        })
    }

    pub async fn logs(
        &self,
        name: &str,
        opts: &crate::rpc::Logs,
        output: &tokio::sync::mpsc::Sender<String>,
    ) -> Result<()> {
        let since = opts.since.map(|s| s.to_string());
        let mut stream = self
            .log_stream(
                name,
                opts.follow,
                opts.timestamps,
                Some(opts.lines),
                since.as_deref(),
            )
            .await?;
        loop {
            let frame = tokio::select! {
                _ = output.closed() => return Ok(()),
                frame = stream.next() => frame?,
            };
            let Some((_, bytes)) = frame else {
                return Ok(());
            };
            for line in String::from_utf8_lossy(&bytes).lines() {
                if opts.grep.as_ref().is_none_or(|q| line.contains(q))
                    && output.send(format!("[{name}] {line}")).await.is_err()
                {
                    return Ok(());
                }
            }
        }
    }
}

fn check_pull(image: &str, line: &[u8]) -> Result<()> {
    let v: Value = serde_json::from_slice(line)?;
    if v.get("error").is_some() || v.get("errorDetail").is_some() {
        bail!("failed to pull {image}; check registry credentials, tag and platform");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_registry_stream_does_not_expose_credentials() {
        let err = check_pull("app", br#"{"errorDetail":{"message":"token abc123"}}"#).unwrap_err();
        assert!(!err.to_string().contains("abc123"));
    }
}
