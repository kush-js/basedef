# Trace a request with Status, logs and exec

[Docs](README.md) · [CLI](commands.md) · [Operations](operations.md) · [Access and CI](control-and-ci.md) · [Troubleshooting](troubleshooting.md)

The API is timing out. Did a replica fail, did inference stop responding, or did the request never reach the application? Start with the Host and Release, then compare a short window of logs at each hop. These commands assume the [example Manifest](examples/basedef.yml) has been adapted and installed as `basedef/basedef.yml`.

Looking for automatic collection? [Export deployment files or send application and Deploy logs to OpenTelemetry](telemetry.md). The commands below work without an exporter.

## Find the current Release

```sh
basedef --host api status api
basedef --host api service releases api
basedef --host inference service status inference
basedef --host db accessory status redis
basedef --site cloud host status
```

The first lines identify each responding Host and Base. `host status` and unqualified `status` ask for all local placements. A named query intersects the selected Hosts with the workload's `hosts` list. Use `redis`, the accessory key, not its Callsign `cache`. `--host api status redis` has no matching placement here.

Status probes the current containers and compares the ready count with the **applied** replica count. `healthy` means the counts agree, `degraded` means they differ, `stopped` records an intentional stop and `not deployed` means there's no current Release. A successful command can report any of these states. A missing Host response is a control failure, not a replica count.

`service releases` and `accessory releases` list the current entry first, then retained entries, each with version, image ID and container IDs. Compare IDs, not just tags: the same tag can have been deployed more than once.

## Read the same time window on each Host

```sh
since=$(( $(date +%s) - 600 ))
basedef --host api logs api --since "$since" --lines 500 --timestamps
basedef --host inference service logs inference --since "$since" -n 500 -t
basedef --host db accessory logs redis --since "$since" -n 500 -t
basedef --host api host logs --since "$since" -n 100 -t
```

`logs NAME` works for either workload type. `host logs` reads the **agent container**, not the Linux journal or every container. Docker returns stdout and stderr together. The CLI prefixes lines with the Host and the container ID or component name. Different streams can interleave; compare Docker timestamps (`-t`, `--timestamps`) and application request IDs rather than assuming arrival order.

`--since` takes Unix epoch **seconds**, not milliseconds, a date or `10m`. This example calculates the cutoff once on the operator machine. Check clock skew if events seem to be missing. `-n` / `--lines` still limits the tail **per container**, default 100. A busy replica may exhaust 500 lines in seconds.

```sh
basedef --host api service logs api --grep 'timeout' -n 1000 -t
basedef --host api logs api --follow --lines 0 --timestamps
basedef --host inference logs inference -f -n 20 --grep 'request_id='
```

`--grep` is a case-sensitive literal substring test on each returned line, not a regex or a search of older history. Docker selects the tail first; the agent filters it **before** adding prefixes. No matches can be a successful empty result. Drop the filter and widen the window before concluding the app was silent.

`--follow` / `-f` attaches to the current containers. Use `-n 0` for new output only. Interrupt with Ctrl-C. Reconnect after a Deploy, connection loss or grant expiry; a running follow doesn't discover replacement replicas.

For automation, `basedef --json logs api -n 50` returns a bounded result. Use `basedef --jsonl logs api -n 0 -f` for a live stream. Each `log` event carries the `host` and `line` separately, including the component or container prefix in the line. `--json` rejects `--follow` because the stream may never end. [Framing, error handling and examples](commands.md#result-and-event-formats)

## Read color-coded logs

In an interactive terminal, the Host is cyan, the container or component is magenta, and `-t` timestamps are dim. The original level label stays visible: errors and fatal events are **red**, warnings **yellow**, info and notices **green**, debug **blue**, and trace **dim**. `audit` distinguishes started, successful and failed operations. These colors also work during `--follow`.

```sh
basedef logs api -f -t
basedef accessory logs redis -n 30
basedef switchboard logs -n 20
basedef --non-interactive service logs api -n 100
```

The CLI recognizes common text levels, `level=warn`, top-level JSON fields such as `level` or `severity`, Pino numeric levels and Redis markers. It doesn't assume every stderr line is an error. Unknown messages keep their original text. `switchboard logs` reads the private networking container on v0.12.0 and later; `host logs` reads the control agent.

Use `NO_COLOR=1` or `--non-interactive` for plain output. Pipes, redirection, `CI`, `TERM=dumb`, `--json` and `--jsonl` disable basedef styling. Colors are applied **after** filtering, only on the workstation. They don't change Docker records, file exports or OpenTelemetry. Application-provided escape sequences are still application data.

## Isolate a replica or an ingress failure

The [production overlay](examples/basedef.prod.yml) uses two API replicas and Cloudflare Tunnel on `api`. Use the same destination on every command:

```sh
basedef -d prod --host api ingress logs -t -n 80
basedef -d prod --host api ingress logs --tunnel -t -n 80
# With experimental ingress.alderson enabled on v0.15.0 or newer:
basedef -d prod --host api ingress logs --alderson -t -n 80
basedef -d prod --host api service releases api
basedef -d prod --host api logs api -t -n 80
```

`ingress logs` reads the configured proxy (Caddy or HAProxy); `--tunnel` selects `cloudflared`; `--alderson` selects the experimental sidecar when `ingress.alderson` is enabled on v0.15.0 or newer. **`--alderson` and `--tunnel` conflict.** All three target selected ingress Hosts and use the same log options and protected `read` access. The grant must cover `@ingress`, `@cloudflared` or `@alderson`: unscoped `read` covers them, but a grant scoped to `service: api` or a Deploy token does not. `--alderson` fails locally with `no Alderson sidecar configured` if `alderson` is omitted from local YAML.

Sidecar input is path and metadata only (method, path without query string, route hostname and normalized trusted client IP), so sidecar logs reflect those fields and scoring outcomes rather than request bodies or query strings. Sidecar logs include `aldersond` startup/scorer output and bridge JSON events: `alderson_finding` (with `tier` and `blocked: true` only for an enforced `auto_block`), and `alderson_score_unavailable` / `alderson_score_recovered` transitions when scoring requests to the local scorer fail or recover (50 ms scoring timeout, non-200 reply or connection failure). In `enforce` only actual sidecar 403s block; timeout, overload or sidecar-down errors fail open. With HAProxy and Alderson enabled, HTTP access logs include `status=` and `alderson=` per request: `alderson=blocked` is a sidecar block, `alderson=checked` means the bridge returned success (queued in `shadow`, non-blocked verdict in `enforce`) and `alderson=unavailable` marks a failed/unavailable check (fail-open in `enforce`, skipped in `shadow`, or `-` where no route check ran). With Caddy and Alderson enabled, JSON access logs add an `alderson` field on non-clean outcomes (`blocked` for sidecar denials, `degraded` with `alderson_status` for non-204/non-403 bridge replies such as queue-full `503`, or `unavailable` when the socket check fails or times out); requests that pass normally have no block marker. A healthy connector, sidecar or clean log tail doesn't establish that the proxy could contact a backend or that blocking is active. Check proxy errors, sidecar fail-open errors, API readiness and the actual request path. See the [Alderson sidecar guide](ingress.md#experimental-alderson) for packaging, modes and removal.

Match each log prefix to a container ID in the `current` entry. There's no replica or historical Release selector. To isolate the second replica locally, copy the second **container** ID, not the image ID, and paste it at `read`:

```sh
read -r replica
basedef -d prod --host api logs api -t -n 200 | grep -F "[$replica]"
```

This reads both replicas and filters the prefixed output on your workstation. Check the unfiltered command separately if the pipeline fails. `--grep` can't match an ID added by basedef.

## Set a rotation policy

The example's `x-http` already sets this for `api` and `inference`. To give Redis its own policy, add this fragment under `accessories.redis`:

```yaml
logging:
  driver: json-file
  options:
    max-size: "10m"
    max-file: "3"
```

`logging.driver` and `logging.options` configure Docker per new container. Without a driver the Engine chooses the default. Services inherit top-level `logging` unless they have their own block; accessories never inherit it. Include `otel` in the same block if you also need forwarding. Options are driver-specific **strings**. For [json-file](https://docs.docker.com/engine/logging/drivers/json-file/), rotate at `10m` and keep at most three files per container; `max-file` needs `max-size`. Budget for multiple replicas and retained containers. Apply the Manifest and create a new Release; a restart won't change the driver. [Accessory replacement interrupts service](accessories.md).

If reads fail, check driver availability and options on that Engine. A remote driver may rely on Docker's [dual logging cache](https://docs.docker.com/engine/logging/dual-logging/). Without a readable driver or cache, use the configured collector. basedef doesn't retrieve files written inside a container or archive rotated logs.

## Test from the failing caller

If the API image contains `curl`, test the actual Wire path. Compare with a local check inside the Redis demo:

```sh
basedef --host api service exec api curl -fsS --max-time 5 http://inference.inference.wire:8000/health
basedef --host db accessory exec redis redis-cli ping
```

`exec` runs on the **first current replica on every selected Host**. It doesn't pick the healthiest replica or accept a container ID. Always select one Host before a command with side effects. A stopped container may still have readable logs but can't run a command.

Put basedef selectors before the executable. The remaining arguments go directly to the program, including flags such as `-d` and `-c`. There is no implicit shell, interactive stdin or TTY. If the image includes `sh`, this checks a binding without printing its value:

```sh
basedef --host api service exec api sh -ec 'test -n "$SESSION_KEY"'
```

Expect no output on success here. The agent buffers stdout (64 MiB maximum), discards stderr and returns text lines only after success. Nonzero exit reports failure, not a transcript. Don't use `exec` to stream a backup or dump the environment.

## Check permissions and missing evidence

For iroh, these are the minimum controller scopes. `--host` narrows targets, not authority.

| Task | Required grant |
| --- | --- |
| Named Status, logs or Release history | `read` covering that workload key |
| All-workload Status, `host status`, `audit`, `switchboard routes` | `read` without a Service restriction |
| Agent, Switchboard, proxy or Tunnel logs | `read` covering `@agent`, `@switchboard`, `@ingress` or `@cloudflared` respectively; an `api` grant doesn't cover them |
| Run a command | `exec` covering the workload; `read` alone isn't enough |

Unrestricted `admin` includes all of these. Deploy-only credentials can't run diagnostics. Docker-based control is administrative. A Deploy lock does not block authorized `exec`.

After a rejected candidate, `logs api` may already show the previous Release. Check `basedef --host api audit`, Release history and agent logs before retrying. If the agent itself is unreachable, `host logs` also needs that agent; use the [Host-side checks](troubleshooting.md#targeting-and-authorization). Logs and command output aren't scrubbed of application secrets. Redact credentials, headers, URLs and customer data before sharing even a filtered excerpt.
