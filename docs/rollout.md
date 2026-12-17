# Control a rolling Deploy and verify cutover

[Docs](README.md) · [Deployments](deployments.md) · [Health and boot fields](manifest.md#readiness-and-rollout) · [Operations](operations.md)

How do you try a Release on one Host, pause for real traffic, then decide whether to continue? Use separate Host selections for a manual canary. `boot.limit: 1` alone waits for each Host to finish, but it doesn't wait for operator approval.

## Set the rollout boundary

Start with the [example Manifest](examples/basedef.yml). **Before enrollment**, change the first Host key from `api` to `api-1`. Leave the Service key as `api`. If you've already enrolled the Host as `api`, use that name in place of `api-1` below rather than renaming it.

Merge the following fragment at the top level: add `hosts.api-2`, update just the listed fields of `services.api`, and replace `boot`. Keep the other Hosts, Service settings and accessory.

```yaml
hosts:
  api-2: {address: deploy@api-2.example.org, site: cloud}
services:
  api:
    hosts: [api-1, api-2]
    replicas: 2
    health: {path: /health, timeout: 60, interval: 2}
boot:
  limit: 1
  wait: 30
  drain: 10
  stop_timeout: 20
  retain: 3
```

Substitute your addresses and repositories. Enroll any new Hosts, arrange [registry access](registry.md) and supply `SESSION_KEY` for both placements. Review and apply the complete Manifest on affected Hosts before using the new placement. The canary below assumes both Hosts already serve a compatible `v41` and `v42` has been published under an immutable tag.

The settings act in two places:

- **CLI:** `boot.limit` caps concurrent Hosts per rolling batch. The CLI filters the Service's `hosts` list without reordering it. For an unfiltered Deploy here, `api-1` finishes first, then the CLI waits `boot.wait` seconds before starting `api-2`. There is no wait after the last batch. Rollback and lifecycle changes also roll in batches. A `build pull` prefetch doesn't use this limit.
- **Agent:** the installed Manifest determines the repository, replica count, health checks, drain, stop timeout and retention. An operator Deploy applies local changes to all selected Hosts before any rollout batch. `--skip-apply` preserves installed settings. `basedef manifest` shows local intent, not the approved Host copy. Compare with the last successful Apply if a Host pulls an unexpected repository or reports a different desired count.

`replicas: 2` means two **per Host**. Budget for four API containers on a Host while replacing two running replicas. Overlapping workers can consume jobs before routing changes; avoid exclusive writable mounts and make background work safe to run concurrently. [Accessories](accessories.md) instead stop the active instance before creating its replacement.

## Understand the readiness deadline

After resolving the image, the agent creates and starts the candidate replicas. Only then does the readiness timer start. It doesn't bound image downloads, secret resolution, container creation or the entire Deploy.

Each pass checks replicas in sequence. **All candidates must pass in one pass.** One successful pass is enough. There is no configurable success count or minimum healthy period.

1. The container must exist, be running and not be restarting. If Docker reports image health, it must be `healthy`; `starting` isn't ready.
2. Without a `port`, that's the whole check. For a worker that takes time to initialize, provide a meaningful image health check.
3. With a port but no `health.path`, the agent attempts a TCP connection with a two-second timeout. This proves a listener accepted a connection, not that the application is usable.
4. With a path, the agent instead sends a plain HTTP GET to the container's bridge IP and port. The HTTP client timeout is three seconds. Only 2xx passes; redirects aren't followed. Listen on the container interface, not just loopback. Don't require public TLS, a particular external hostname or authentication on this readiness path.

The first pass starts immediately. An unsuccessful pass is followed by `health.interval` seconds of sleep. Two slow HTTP checks can consume about six seconds **before** the two-second sleep. `health.timeout` bounds the entire loop for that Host, including probes and sleeps, not each replica. Both timers must be positive; defaults are 60 seconds and a one-second interval.

After cutover, the agent periodically probes current containers and updates live targets. An unhealthy replica drops out of routing before the [recovery deadline](health.md). By default the agent restarts that replica if it keeps failing for `health.timeout` seconds. The startup `interval` isn't the ongoing refresh schedule. Changing the applied health path or port can affect **existing** replicas during reconciliation; support the new check on the old Release before switching it.

## Canary one Host

Record Status and rollback options on both Hosts, then release only on `api-1`. Keep the configuration already reviewed and installed:

```sh
basedef status api
basedef service releases api
basedef --host api-1 deploy api -P --version v42 --skip-apply
basedef --host api-1 status api
basedef --host api-1 service releases api
basedef --host api-1 switchboard routes
```

Look for `v42` with two ready replicas out of two, `v41` retained, and live local targets. Check the text: a successful Status query can report `degraded`. A Deploy-only CI credential needs a separate reader for these checks.

The canary receives ordinary traffic as soon as it becomes routable. There is no weighted percentage or isolated preview. From a caller on the same Wire, compare exact placements rather than letting `api.wire` choose. If the `inference` image includes `curl` and you have `exec` access:

```sh
basedef --host inference service exec inference curl -fsS http://api.api-1.wire:3000/health
basedef --host inference service exec inference curl -fsS http://api.api-2.wire:3000/health
```

Check a representative application request, error rate and latency as well. If satisfied, continue with `basedef --host api-2 deploy api -P --version v42 --skip-apply`, then repeat `basedef status api`. These are separate invocations: no automatic `boot.wait` between them, and [hooks](hooks.md) run for each.

## Know when traffic changed

Before readiness, the old Service stays in place. After readiness, the agent switches live targets, reconciles ingress and writes the Host's Release journal. An ingress or journal failure restores the prior target list and attempts to restore ingress. A rejected candidate is removed along with its Release secret volume. Check agent logs for cleanup or restoration errors; ordinary Service logs can already be showing the previous Release.

The agent reports `serving Release` **before** draining. It waits a fixed `boot.drain` seconds, then asks Docker to stop each old container in turn with `boot.stop_timeout` seconds per container. It doesn't count open requests or move live connections. Size the delay for in-flight work and the timeout for graceful shutdown. A stop or pruning error can fail the command after the new Release is current.

## Recover a split rollout

A failing batch waits for outstanding Hosts and prevents later batches. It doesn't revert successful Hosts. After an error or disconnect, pause automation and compare:

```sh
basedef status api
basedef service releases api
basedef --host api-2 audit
basedef --host api-2 host logs --lines 50
```

The journal lists `current` first, then `retained` versions with local image and container IDs. The audit records Host operations, not hook results. If `api-1` serves `v42` and `api-2` rejected it, either fix the cause and retry **only** `api-2`, or revert **only** `api-1` as an administrator:

```sh
basedef --host api-1 rollback v41 --service api
basedef status api
```

Rollback searches older entries, not the current one. Without a version it picks the previous entry independently on each Host. `boot.retain: 3` includes the current Release; `1` leaves no rollback target after pruning. A missing match fails on that Host without replacing its current Release. Rollback creates fresh containers from the retained image ID using **current** settings and secrets, passes the same readiness gate and doesn't undo database changes. Recheck traffic and history on every affected Host.
