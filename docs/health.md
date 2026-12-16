# Health checks and automatic recovery

[Docs](README.md) · [Rolling Deploys](rollout.md) · [Accessories](accessories.md) · [Incident recovery](recovery.md)

A bad **candidate** shouldn't replace a working Release. A bad **running replica** shouldn't take its healthy siblings down with it. The Host agent handles these cases separately, without a second watchdog or an open health port.

## Configure an HTTP Service

Put `health` on the workload, not under `boot` or `ingress`. This complete example uses a private nginx Service. For your API, change the image, listening port and path to match your application.

```yaml
base: health-lab
hosts:
  dev: {address: local}
boot: {retain: 3}
services:
  web:
    hosts: [dev]
    artifact: nginx:alpine
    replicas: 2
    port: 80
    callsign: web
    health:
      path: /
      interval: 1
      timeout: 60
      on_failure: restart
```

`timeout` and `interval` are positive whole seconds. The example shows the defaults for a Service, except that the HTTP path is opt-in. A Service with just `port: 80` gets a TCP check. An omitted `health` block does **not** disable the readiness gate or live recovery.

Use a cheap endpoint that answers on the container's network interface. A listener on `127.0.0.1` inside the workload is not reachable by the agent. Avoid authentication, redirects and dependence on an external public hostname. If every replica returns 503 when a shared database is slow, every Host may try to restart a perfectly good application. Prefer a check that detects failure of this process, or choose `on_failure: none` when restarting cannot help.

## What counts as healthy?

1. Docker reports a running container that isn't paused or restarting. If the image defines a Docker `HEALTHCHECK`, it must report `healthy`. A Docker check still in `starting` is not ready.
2. With `port` and `health.path`, the agent sends a plain HTTP GET directly to the replica. Only 2xx passes; redirects are not followed. With `port` alone it opens a TCP connection. No Callsign, proxy or published Host port is required.
3. Without a port, only the Docker checks apply. A running but stuck background worker with no image health check looks healthy. Give it a meaningful Docker health check, such as verifying progress on a local heartbeat.

These checks don't verify public DNS, TLS, Cloudflare, registry access or an end-to-end database transaction. Test the real client path too.

## During a Deploy

The agent creates the candidates and polls immediately, then waits `interval` seconds between unsuccessful passes. **Every** candidate on that Host must be ready in the same pass before `timeout` expires. The budget includes the probes and sleeps, not the image build or pull.

If readiness fails, the agent rejects the candidates and leaves the previous Service Release selected. On a first Deploy there's no previous Release to keep serving. No `on_failure` setting makes the candidate eligible for traffic. A failed candidate isn't an instruction to roll back an additional version. Earlier Hosts in the same batch can already have switched; [compare them before retrying](operations.md#recover-a-partial-rollout).

## After cutover

The Host agent checks the current containers in the background. It removes failing targets from live routing on detection, without waiting for the recovery deadline. Existing connections aren't migrated. Each failing Service replica has its own timer, starting at the first observed failure. A healthy observation resets the timer. A later observation at or beyond the deadline triggers the selected action.

| `health.on_failure` | Action after continuous failure |
| --- | --- |
| `restart` (Service default) | Restart the same failing Docker container, respecting `boot.stop_timeout`. Keep its image, environment and mounts. Don't restart healthy siblings. |
| `rollback` | Recreate the **whole Service on this Host** from the previous retained image, check readiness, switch traffic, then drain the replaced Release. No other Host rolls back on its behalf. |
| `none` | Continue monitoring and routing only. No automatic container restart or Release change. This is the only policy for accessories. |

The normal live polling interval is ten seconds. A shorter local Service timeout shortens that interval. `health.interval` only controls candidate polling. Probes, a Deploy already in progress and Docker operations take time, so the timeout isn't a promise to restore service exactly 60 seconds after a fault. A restarted container must pass a later probe to rejoin the live targets.

The supervisor makes one attempt per continuous failure, not an endless restart loop. These timers live in the agent and start fresh if the agent restarts. A [maintenance lock](operations.md) pauses automatic intervention, not routing checks. The agent doesn't try to start a deliberately stopped Service, a paused or missing container, or a container Docker is already restarting. Docker's `unless-stopped` restart policy for process exits is independent of basedef's response to a **running** but unhealthy process.

## Opt into automatic rollback

For a stateless API that can safely run the previous image, keep at least two Releases and use a longer budget if needed. Merge this fragment into your project, retaining the Service's other settings:

```yaml
boot: {retain: 3}
services:
  api:
    health: {path: /health, timeout: 90, interval: 2, on_failure: rollback}
```

The agent uses the immediately preceding retained image ID, not whatever a registry tag resolves to today. It uses the **current** Manifest, credentials and mounts. It cannot undo schema changes, restore a backup or run operator-side hooks. Budget for both sets of replicas while the rollback candidate starts.

On a first Release, after pruning the previous Release, or if the previous image is identical, the agent falls back to restarting only the failing replica. After a successful rollback it won't automatically revert back to the failed image; a new Deploy re-enables automatic rollback. If the rollback candidate fails its own health gate, the agent records the failure and keeps the current Release selected. Investigate rather than assuming the incident is resolved.

## Apply and verify

Upgrade the [Host agents](upgrading.md) first. On a previously enrolled Base, review the effective settings and validate the endpoint on the **current** Release before applying. A new path or port applies to live probes immediately; use a two-step rollout if only the new image supports it.

```sh
basedef manifest check
basedef --host edge service releases api
basedef --host edge manifest apply
basedef --host edge status api
basedef --host edge audit
basedef --host edge logs api -n 50
```

Use the same `--manifest` or `-d` selector for each command. `deploy` applies health policy changes before rollout unless you use `--skip-apply` or Deploy-only credentials. A `status` query probes but doesn't trigger recovery. Look for `start`, `ok` or `failed` with `health restart api` or `health rollback api` in the audit log. Compare image IDs and timestamps, then exercise a fresh request. A successful Docker restart does not prove that the application recovered.

## Databases and caches

Keep PostgreSQL, Redis and other persistent dependencies in [accessories](accessories.md), with durable volumes and backups. You can set `health.timeout` for initialization. For a database, omit `path` and use its TCP port or the image's own health check. The agent reports degradation and excludes unhealthy endpoints, but never automatically restarts or rolls back accessories. `deploy` leaves them alone. Repeating `setup` boots only those that have no Release, even when an existing one is stopped. Explicit `accessory boot` and `accessory reboot` are **replacements**; plan a maintenance window.
