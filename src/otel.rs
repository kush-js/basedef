//! Shared OTLP/HTTP log transport for the operator and the Host agent.

#[cfg(target_os = "linux")]
use crate::Context;
use crate::{manifest::Manifest, secrets};
use anyhow::{Context as _, Result, anyhow, ensure};
use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, header};
use opentelemetry_proto::tonic::{
    collector::logs::v1::{ExportLogsServiceRequest, ExportLogsServiceResponse},
    common::v1::{AnyValue, InstrumentationScope, any_value::Value},
    logs::v1::{ResourceLogs, ScopeLogs, SeverityNumber},
    resource::v1::Resource,
};
pub(crate) use opentelemetry_proto::tonic::{common::v1::KeyValue, logs::v1::LogRecord};
use prost::Message;
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Otel {
    pub endpoint: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

impl Otel {
    fn url(&self) -> Result<Url> {
        let mut url = Url::parse(&self.endpoint).context("invalid OTLP endpoint")?;
        ensure!(
            matches!(url.scheme(), "http" | "https")
                && url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
                && !self.endpoint.chars().any(char::is_whitespace),
            "OTLP endpoint must be an HTTP(S) URL without credentials, query or fragment"
        );
        let path = url.path().trim_end_matches('/');
        if !path.ends_with("/v1/logs") {
            url.set_path(&format!("{path}/v1/logs"));
        }
        Ok(url)
    }

    pub fn validate(&self, operator: bool) -> Result<()> {
        self.url()?;
        let mut seen = HashSet::new();
        for (key, reference) in &self.headers {
            let name =
                HeaderName::from_bytes(key.as_bytes()).context("invalid OTLP header name")?;
            ensure!(
                !matches!(
                    name.as_str(),
                    "host"
                        | "content-type"
                        | "content-length"
                        | "content-encoding"
                        | "transfer-encoding"
                        | "connection"
                        | "upgrade"
                        | "trailer"
                        | "proxy-authorization"
                ) && seen.insert(name),
                "reserved or duplicate OTLP header name"
            );
            if operator {
                ensure!(
                    reference.starts_with("env://") || reference.starts_with("dotenv://"),
                    "output.otel headers require env:// or dotenv:// references"
                );
                secrets::validate_ref(reference)?;
            }
        }
        Ok(())
    }

    pub fn operator(&self, m: &Manifest, destination: Option<&str>) -> Result<Exporter> {
        let dotenv = if self.headers.values().any(|v| v.starts_with("dotenv://")) {
            secrets::dotenv::load(m, destination)?
        } else {
            BTreeMap::new()
        };
        let mut headers = HeaderMap::new();
        for (key, reference) in &self.headers {
            let value = if let Some(name) = reference.strip_prefix("env://") {
                std::env::var(name)
                    .map_err(|_| anyhow!("missing OTLP environment variable {name}"))?
            } else {
                let name = reference
                    .strip_prefix("dotenv://")
                    .context("invalid operator OTLP reference")?;
                secrets::dotenv::required(&dotenv, name)?.to_owned()
            };
            insert_header(&mut headers, key, &value)?;
        }
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()?;
        Ok(Exporter::new(client, self.url()?, headers))
    }

    #[cfg(target_os = "linux")]
    pub async fn agent(&self, ctx: &Context, m: &Manifest) -> Result<Exporter> {
        let mut headers = HeaderMap::new();
        for (key, reference) in &self.headers {
            let value = secrets::resolve(ctx, m, reference).await?;
            insert_header(&mut headers, key, &value)?;
        }
        Ok(Exporter::new(ctx.http.clone(), self.url()?, headers))
    }
}

fn insert_header(headers: &mut HeaderMap, key: &str, value: &str) -> Result<()> {
    let value = value.trim_end_matches(['\r', '\n']);
    ensure!(
        !value.trim().is_empty() && value.len() <= 16 * 1024,
        "empty or oversized OTLP header"
    );
    let mut value = HeaderValue::from_str(value).context("invalid OTLP header value")?;
    value.set_sensitive(true);
    headers.insert(HeaderName::from_bytes(key.as_bytes())?, value);
    Ok(())
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64
}

fn text(value: String) -> AnyValue {
    AnyValue {
        value: Some(Value::StringValue(value)),
    }
}

pub(crate) fn attr(key: &str, value: impl Into<String>) -> KeyValue {
    KeyValue {
        key: key.to_owned(),
        value: Some(text(value.into())),
        ..Default::default()
    }
}

pub(crate) fn record(timestamp: u64, message: String, error: bool) -> LogRecord {
    LogRecord {
        time_unix_nano: timestamp,
        observed_time_unix_nano: now(),
        severity_number: (if error {
            SeverityNumber::Error
        } else {
            SeverityNumber::Info
        }) as i32,
        severity_text: if error { "ERROR" } else { "INFO" }.into(),
        body: Some(text(message)),
        ..Default::default()
    }
}

struct Target {
    client: Client,
    url: Url,
    headers: HeaderMap,
}

#[derive(Clone)]
pub(crate) struct Exporter(Arc<Target>);

impl Exporter {
    fn new(client: Client, url: Url, headers: HeaderMap) -> Self {
        Self(Arc::new(Target {
            client,
            url,
            headers,
        }))
    }

    #[cfg(target_os = "linux")]
    pub fn same_target(&self, other: &Self) -> bool {
        self.0.url == other.0.url && self.0.headers == other.0.headers
    }

    pub fn redact(&self, line: &mut String) {
        for value in self.0.headers.values().filter_map(|v| v.to_str().ok()) {
            if line.contains(value) {
                *line = line.replace(value, "[REDACTED]");
            }
            if let Some(token) = value
                .strip_prefix("Bearer ")
                .or_else(|| value.strip_prefix("Basic "))
                .or_else(|| value.strip_prefix("sentry sentry_key="))
                && !token.is_empty()
                && line.contains(token)
            {
                *line = line.replace(token, "[REDACTED]");
            }
        }
    }

    pub async fn send(&self, resource: Vec<KeyValue>, records: Vec<LogRecord>) -> Result<()> {
        let request = ExportLogsServiceRequest {
            resource_logs: vec![ResourceLogs {
                resource: Some(Resource {
                    attributes: resource,
                    ..Default::default()
                }),
                scope_logs: vec![ScopeLogs {
                    scope: Some(InstrumentationScope {
                        name: "basedef".into(),
                        version: env!("CARGO_PKG_VERSION").into(),
                        ..Default::default()
                    }),
                    log_records: records,
                    ..Default::default()
                }],
                ..Default::default()
            }],
        };
        ensure!(
            request.encoded_len() <= 4 * 1024 * 1024,
            "OTLP batch exceeds 4 MiB"
        );
        let bytes = Bytes::from(request.encode_to_vec());
        drop(request);
        let post = || {
            self.0
                .client
                .post(self.0.url.clone())
                .headers(self.0.headers.clone())
                .header(header::CONTENT_TYPE, "application/x-protobuf")
                .body(bytes.clone())
                .send()
        };
        // Don't attach the URL, headers, request body or provider text to diagnostics.
        let mut response = post().await.map_err(|_| anyhow!("OTLP request failed"))?;
        if matches!(response.status().as_u16(), 429 | 502 | 503 | 504)
            && !response.headers().contains_key(header::RETRY_AFTER)
        {
            drop(response);
            tokio::time::sleep(Duration::from_millis(250)).await;
            response = post().await.map_err(|_| anyhow!("OTLP retry failed"))?;
        }
        ensure!(
            response.status().is_success(),
            "OTLP returned HTTP {}",
            response.status().as_u16()
        );
        let body = secrets::body(response, 64 * 1024).await?;
        Self::acknowledge(&body)
    }

    fn acknowledge(body: &[u8]) -> Result<()> {
        let ack = ExportLogsServiceResponse::decode(body)
            .map_err(|_| anyhow!("invalid OTLP response"))?;
        if let Some(partial) = ack.partial_success {
            ensure!(
                partial.rejected_log_records == 0,
                "OTLP rejected {} log record(s)",
                partial.rejected_log_records
            );
            if !partial.error_message.is_empty() {
                eprintln!("warning: OTLP receiver accepted logs with a warning");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentelemetry_proto::tonic::collector::logs::v1::ExportLogsPartialSuccess;
    use serde_json::json;

    #[test]
    fn resolves_gateway_prefixes_without_doubling_signal_paths() -> Result<()> {
        for (endpoint, expected) in [
            ("http://collector:4318", "http://collector:4318/v1/logs"),
            (
                "https://grafana.test/otlp/",
                "https://grafana.test/otlp/v1/logs",
            ),
            (
                "https://ingest.test/api/1/integration/otlp/v1/logs",
                "https://ingest.test/api/1/integration/otlp/v1/logs",
            ),
        ] {
            let cfg = Otel {
                endpoint: endpoint.into(),
                headers: BTreeMap::new(),
            };
            assert_eq!(cfg.url()?.as_str(), expected);
        }
        Ok(())
    }

    #[test]
    fn invalid_log_settings_fail_preflight_without_disclosing_values() {
        for invalid in [
            json!({"options":{"max-size":"10m"}}),
            json!({"driver":"none","otel":{"endpoint":"https://logs.test"}}),
            json!({"otel":{"endpoint":"ftp://logs.test"}}),
            json!({"otel":{"endpoint":"https://user:sentinel@logs.test"}}),
            json!({"otel":{"endpoint":"https://logs.test?key=sentinel"}}),
            json!({"otel":{"endpoint":"https://logs.test","headers":{"authorization":"sentinel"}}}),
            json!({"otel":{"endpoint":"https://logs.test","headers":{"Host":"env://AUTH"}}}),
            json!({"otel":{"endpoint":"https://logs.test","headers":{"Authorization":"env://A","authorization":"env://B"}}}),
            json!({"otel":{"endpoint":"https://logs.test","headers":{"api-key":"secret://no/provider"}}}),
        ] {
            let m: Manifest = serde_json::from_value(json!({
                "base":"example","hosts":{"edge":{}},
                "services":{"api":{"artifact":"nginx","hosts":["edge"],"logging":invalid}}
            }))
            .unwrap();
            let err = m.validate().unwrap_err();
            assert!(!format!("{err:#}").contains("sentinel"));
        }
    }

    #[test]
    fn rejected_batches_report_counts_not_server_messages() {
        let body = ExportLogsServiceResponse {
            partial_success: Some(ExportLogsPartialSuccess {
                rejected_log_records: 12,
                error_message: "private collector response".into(),
            }),
        }
        .encode_to_vec();
        let err = Exporter::acknowledge(&body).unwrap_err().to_string();
        assert!(err.contains("12"));
        assert!(!err.contains("private"));
        assert!(Exporter::acknowledge(b"invalid protobuf").is_err());
    }
}
