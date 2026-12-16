# Export Deploy and application logs

[Docs](README.md) · [Read Docker logs](logging.md) · [Manifest fields](manifest.md) · [Credential sources](secrets.md)

Use `logging.otel` to send your application's **stdout and stderr** to a log backend. Use `output` for the **Deploy command itself**. Both are optional. Neither requires a collector on the Host, a Docker logging plugin, a new inbound port or changes to the application. `basedef logs api` still reads Docker directly.

| Configure | What it does |
| --- | --- |
| `output.file.path` | Saves one local file per Deploy command on your laptop or CI runner. |
| `output.otel` | Sends Deploy progress and failures from the CLI to your backend. |
| `logging.otel` | Forwards container logs from each Host agent after CI exits. |
| `logging.driver` and `logging.options` | Controls Docker's local logging and rotation, independent of export. |

## Start with one application

For an existing project, add `logging` under the Service you want to observe. This complete example sends nginx logs to a Collector running on a private network:

```yaml
base: shop
hosts:
  edge: {address: deploy@edge.example.org}
services:
  api:
    hosts: [edge]
    artifact: nginx:alpine
    port: 80
    logging:
      otel:
        endpoint: http://collector.internal:4318
```

Replace the example addresses. The agent must be able to resolve and reach the **collector**. `localhost` inside the agent means the agent container itself, not your laptop or the Host. Use HTTPS for hosted backends and any untrusted network. Plain HTTP does not encrypt logs or authentication headers.

On an already enrolled and deployed Base:

```sh
basedef manifest check
basedef --host edge manifest apply
basedef --host edge secrets check
basedef --host edge service logs api -n 20 -t
basedef --host edge host logs -n 50 --grep 'log forwarding'
```

For a new Base, follow [enrollment and first Deploy](getting-started.md) instead. Applying a change to `logging.otel` starts, changes or stops forwarding on the selected Hosts, including current containers. It doesn't create a new Release or replay an existing container's old history. An operator `deploy` applies these changes before rollout unless you pass `--skip-apply`. Upgrade pre-v0.4 agents before applying these fields.

Send a recognizable request to your app, then search the backend for the same request ID, `service.name=api` and `basedef.base=shop`. A successful `secrets check` means the references resolve, not that the remote provider accepted a record. Don't use `service exec api echo ...` as a probe: Docker captures the output of exec separately from the main container process.

## One destination for a Base

To configure all Services, put `logging` at the top level. A workload's own `logging` block **replaces** this default, including the driver and options. Use `logging: {}` on a Service to opt out and use the Docker Engine default. Accessories don't inherit global logging. To include Redis or PostgreSQL, put `logging.otel` on that accessory explicitly.

This example shares one destination between the CLI, Services and a Redis accessory. YAML anchors keep the header settings in one place. Both senders must be allowed to reach the supplied URL.

```yaml
base: shop
hosts:
  edge: {address: deploy@edge.example.org}
x-logs: &logs
  endpoint: https://logs.example.org/otlp
  headers:
    Authorization: dotenv://LOGS_AUTH
output:
  file: {path: basedef/logs/}
  otel: *logs
logging:
  driver: json-file
  options: {max-size: "10m", max-file: "3"}
  otel: *logs
services:
  api: {hosts: [edge], artifact: nginx:alpine, port: 80}
  private: {hosts: [edge], artifact: nginx:alpine, logging: {}}
accessories:
  redis:
    hosts: [edge]
    artifact: redis:7-alpine
    port: 6379
    logging: {otel: *logs}
```

The API uses rotated Docker files plus remote export. Redis uses its Engine's default driver plus export. The `private` Service has neither the explicit rotation policy nor remote export. A configured `driver: none` can't be used with `otel`. If a remote driver doesn't support reads, enable Docker's [dual logging cache](https://docs.docker.com/engine/logging/dual-logging/) or use a readable driver. Changing a Docker driver or its string options takes a new container, unlike changing only the exporter. Don't replace a live database just to enable forwarding.

## Keep Deploy output on the operator

[Machine output](commands.md#result-and-event-formats) is independent of these sinks. `--json` and `--jsonl` change stdout, not the records captured in files or sent to OTLP. basedef's terminal animations are never recorded. `deploy --dry-run` opens neither sink.

For files only, no backend or credentials are required:

```yaml
output:
  file:
    path: basedef/logs/
```

`path` is a **directory**, not a filename. It is relative to the working directory unless absolute. Each logged command gets a separate `<timestamp>-<command>-<random>.log` file (`0600`, new directories `0700`). The CLI stages output outside the build and saves the file when the command finishes, including on ordinary command failure. Killing the CLI can lose a pending file. Normal console output remains available. On CI, collect files as restricted artifacts before the runner expires. Set retention on that machine. This setting doesn't rotate Docker logs or replace `basedef audit`.

Both `output` sinks cover `setup`, `deploy`, `redeploy`, `rollback`, all `build` commands, `manifest apply` and Service or accessory `boot` and `reboot`. Aliases use the command they expand to. Records include deployment progress, Host responses, Buildx and hook output, and the final result. Log files prefix records with Unix nanoseconds. CLI parsing and Manifest validation happen before capture. Reading logs, inspecting a Manifest, `exec`, registry login, token generation and other diagnostics don't create files or OTLP Deploy events.

Deployment lines over 16 KiB are replaced with an omission notice in the sinks, not on the terminal. The OTLP queue is bounded. A slow backend can cause dropped events, and the CLI allows up to four seconds at exit to flush remote output. File or export errors warn without changing the Deploy's exit status.

Keep the directory out of source control and Docker build contexts. `basedef init` includes `basedef/logs/` in both ignore files. Add the rule yourself to existing projects and cover custom paths or Dockerfile-specific ignore files. A log in the build context can be copied into your image. A new unignored log can also make Git consider the checkout dirty.

The CLI uses the `output` settings in the selected local Manifest. They are not installed on Hosts. An operator can send just the Deploy stream to another destination:

```yaml
output:
  otel:
    endpoint: https://deploy-logs.example.org/v1/logs
    headers:
      Authorization: env://CI_LOGS_AUTH
```

Use an **ingest-only** credential. `env://CI_LOGS_AUTH` here means the runner's environment. For `logging.otel`, `env://` instead means the **agent's** environment. The two places need not share credentials. A CI runner that only deploys prebuilt images doesn't need the application log credential installed on the Host.

## Configure a provider

basedef sends [OTLP/HTTP binary protobuf](https://opentelemetry.io/docs/specs/otlp/) log requests, not gRPC, a vendor's proprietary logs API, traces or metrics. Use the provider's OTLP **logs** URL or its base URL. A base like `https://gateway.example.org/otlp` becomes `https://gateway.example.org/otlp/v1/logs`; a URL already ending in `/v1/logs` isn't extended again. Use the final destination: redirects aren't followed. Don't put credentials, query strings or fragments in the URL.

Each `headers` value must be a **reference to the entire HTTP header value**. Don't put tokens, template expressions or URL-encoded SDK environment-variable strings in the Manifest. The examples below configure all Services; move the `otel` block under `output` to send Deploy logs instead.

### Datadog

```yaml
logging:
  otel:
    endpoint: https://otlp.datadoghq.com/v1/logs
    headers:
      dd-api-key: dotenv://DD_API_KEY
```

This is the **US1** intake. Select your own site in [Datadog's OTLP logs guide](https://docs.datadoghq.com/opentelemetry/setup/otlp_ingest/logs/) and copy its endpoint. Store only the raw Datadog API key as `DD_API_KEY`, without `Bearer` or an application key.

### Grafana Cloud

```yaml
logging:
  otel:
    endpoint: https://otlp-gateway-prod-us-east-0.grafana.net/otlp
    headers:
      Authorization: dotenv://GRAFANA_LOGS_AUTH
```

Use the endpoint from your stack's [OpenTelemetry connection tile](https://grafana.com/docs/grafana-cloud/send-data/otlp/send-data-otlp/), not the dashboard URL or Loki push endpoint. Give the token permission to write logs. Store `Basic ` followed by the Base64 encoding of `instance-id:access-policy-token` as `GRAFANA_LOGS_AUTH`. Use a real space after `Basic`, not `%20`. In a dotenv file quote the complete value.

### Sentry

```yaml
logging:
  otel:
    endpoint: https://o123.ingest.sentry.io/api/456/integration/otlp/v1/logs
    headers:
      x-sentry-auth: dotenv://SENTRY_LOGS_AUTH
```

Replace the example organization, region and project with the **direct OTLP logs endpoint** from [Sentry's project settings](https://docs.sentry.io/concepts/otlp/direct/logs/). Store the complete `sentry sentry_key=…` header as `SENTRY_LOGS_AUTH`. A DSN URL by itself is not this endpoint or header.

## Credentials and privacy

- `output.otel` supports `env://` and `dotenv://` on the operator. `logging.otel` supports [all Host secret sources](secrets.md), including agent files, Deadbolt and 1Password Connect. A header reference alone doesn't inject the credential into the application environment or image.
- For `dotenv://`, use `basedef/secrets`, the selected destination's `basedef/secrets.<destination>` or an explicit `secrets.env_file`. Apply after rotating a Host credential. `--manifest basedef/basedef.prod.yml` by itself [doesn't select a destination](project-layout.md).
- Treat the Manifest and hooks as trusted code. Review any endpoint change before running CI with credentials. Logs can contain personal data, secrets and request bodies. Filter at the source or use your own Collector for redaction and routing. These options do not provide general-purpose secret scrubbing.

## Delivery and troubleshooting

The agent reads each opted-in container independently. It follows new replicas from startup, including candidates, and tracks replacements, failed candidates, stops and restarts. On agent startup it attaches to the current Release without exporting historical logs. Docker timestamps become event timestamps. Resource attributes include `service.name`, `service.version`, `service.namespace`, `host.name`, `container.id`, `service.instance.id` and `basedef.base`. `log.iostream` distinguishes `stdout` (INFO) from `stderr` (ERROR); the body is application text, not a parsed severity. Deploy records use `service.name=basedef` and `basedef.command`.

Export is **best effort**. The agent batches up to 128 records or 256 KiB of input per container, normally flushing within one second. A single oversized frame is skipped. A slow collector can delay export, not deployment or routing. Requests time out, and rejected batches are not spooled to disk. During outages, rotation or agent replacement records may be lost. Use a nearby Collector with durable queuing if you need stronger guarantees or multiple destinations.

| Symptom | Check |
| --- | --- |
| No application records | Check `basedef logs api`, the effective workload `logging` block and Host agent logs. Verify a fresh request after Apply. A Service with its own driver block doesn't inherit the global exporter. |
| No Deploy records | Check the operator's stderr, destination, file permissions and CI variables. The Host agent doesn't run `output.otel`. |
| 401 or 403 | Check the provider region, header name, authorization prefix, token scope and which machine resolves the credential. Never log the actual value. |
| 404, 415 or an invalid response | Verify OTLP/HTTP protobuf ingestion and the `/v1/logs` path, not gRPC port 4317. Check whether an intermediary rewrites the response. |
| Rejected records or an outage | Inspect the receiver's logs and ingestion limits. Check Status and the Host audit journal before retrying a deployment: a logging warning isn't a failed Deploy. |
