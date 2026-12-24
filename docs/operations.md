# Operating a Base

[Docs](README.md) · [Commands](commands.md) · [Troubleshooting](troubleshooting.md)

Start from a trusted checkout. Confirm `-c`, `-d`, `--site`, `--host` and `--tag` before touching a Host. The examples assume the [multi-Host Manifest](examples/basedef.yml) has been adapted and installed as `basedef/basedef.yml` in an application repository.

For a live incident, [trace a request with logs and exec](logging.md) or [determine what actually happened after a failed change](recovery.md). For a new basedef version, follow the [agent upgrade guide](upgrading.md).

## Check a Release

```sh
basedef status
basedef --host api status api
basedef --host api service releases api
basedef --host api switchboard routes
basedef --host api audit
```

`status` reports `healthy`, `degraded`, `stopped` or `not deployed`. A successful command can still report a degraded workload. Compare ready/desired replicas, Release and returned Host list. A missing Host response is not a health verdict. `service releases` prints the current and retained versions with image and container IDs. `audit` shows Host-local events, not a central transaction log or full proof of application availability.

Verify the path users take. Check a private endpoint **from a caller container on the same Wire** and an HTTPS endpoint from outside if one is configured. A reachable proxy, a healthy tunnel or a resolved Callsign alone is insufficient. Compare a nearest address such as `cache.wire:6379` with the exact `cache.db.wire:6379` to isolate a placement. `basedef callsign redis` computes addresses; `basedef --host api switchboard routes` shows the caller Host's installed routes.

For Wire diagnostics, `basedef --host api switchboard logs -n 40` needs `read` covering `@switchboard`. An unreachable control agent doesn't mean Switchboard stopped forwarding. [Inspect both containers](recovery.md#when-the-agent-itself-is-offline) before restarting anything. A routine `host upgrade` leaves a separate Switchboard running; the first migration from a combined agent and `host bootstrap --replace` require a maintenance window.

## Logs and non-interactive execution

```sh
basedef logs api --lines 50 --timestamps
basedef --host api service logs api --grep 'timeout' -f
basedef --host db accessory logs redis -n 20
basedef host logs --lines 30
basedef ingress logs -f
basedef ingress logs --tunnel -n 40
basedef ingress logs --alderson -n 40
basedef --host db accessory exec redis redis-cli ping
```

Use `--tunnel` only with Cloudflare Tunnel. Use `--alderson` on v0.15.0 or newer when `ingress.alderson` is enabled in local YAML; `--alderson` and `--tunnel` conflict. Like `ingress logs`, both use normal protected `read` access covering their internal component (`@ingress`, `@cloudflared` or `@alderson`; an unscoped `read` grant covers them). In proxy logs with Alderson enabled, check error/fail-open reasons and HAProxy `alderson=` outcomes alongside `ingress logs --alderson` and real requests; see [Alderson verification](ingress.md#verify-logs-and-actual-traffic). `host logs` means the agent container, not the Host journal. Docker stdout and stderr from the current replicas are prefixed with Host and container. Following attaches to the containers selected at command start; reconnect after a rollout. Use bounded output before following. `--grep` is a case-sensitive substring filter, not a regex. Scrub private values before sharing logs.

`exec` runs on the first current replica **on each selected Host**. It is non-interactive, returns stdout on success and reports failure status without forwarding stderr. Put basedef flags before the command; trailing arguments belong to the executable. Do not use `exec` to print secret values or run a one-time migration across all Hosts by mistake.

## Pause changes

Deploys take [automatic locks](deployments.md#automatic-deploy-locks). Use `lock acquire` only for an administrative maintenance freeze. Check that the Host is idle first.

```sh
basedef --host api lock status
basedef --host api lock acquire
basedef --host api lock status
```

The maintenance lock survives agent restarts. It blocks all new Deploys (including yours), Apply, rollback, lifecycle changes, pruning, pairing, ingress sync and [automatic health recovery](health.md) on that Host. It does **not** freeze traffic, stop periodic reconciliation or prevent authorized `exec`. Concurrent work on other Hosts may proceed.

`basedef --host api lock release` clears only a maintenance lock. Use it only once you know why the lock was acquired and have approval to resume. If a multi-Host change fails, inspect lock status on each target: earlier changes are not undone automatically.

## Recover a partial rollout

1. Stop the deployment pipeline from starting another run. If the CLI disconnected, assume the agent may still finish the accepted request. Check `lock status` on each Host and wait for the [Deploy lock to clear](deployments.md#automatic-deploy-locks).
2. Compare `status`, `service releases api` and `audit` per Host. Separate untouched Hosts, upgraded Hosts and the failing Host.
3. Determine whether the error was before or after traffic switched. A failed post-deploy hook or pruning error is not evidence that the previous Release is live.
4. Choose one healthy version. If the intended configuration is already installed, retry only the failed Host with `basedef --host api deploy api -P --version v42 --skip-apply`. To revert an upgraded Host, first verify the older version is retained, then use `basedef --host api rollback v41 --service api`. Use the correct destination for both commands.
5. Recheck each affected path. Record any Hosts still on a different version and any data migration requiring separate recovery.

## Move or retire a workload

For a stateless move, enroll the new Host first. Temporarily include both placements in the Manifest, apply to the affected agents, deploy only to the new Host and verify readiness and routing. Remove the old Host's local Releases **while it is still listed**. The agent rejects a placement removal with retained Releases, including stopped ones.

```sh
basedef --host old service releases api
basedef --host old service remove api --yes
```

The second command is destructive: it stops the workload and removes all its retained containers and Release secret volumes on `old`. Only run it after checking traffic, recovery options and backups. Now remove `old` from the workload's `hosts` list and run `manifest apply` on every affected Host. A stateful move needs its own replication, backup, cutover and restore plan. Do not start two independent database writers against a shared data directory.

Before retiring a Host, migrate clients using its exact Wire names; they never fall back. For a [cross-Base peer](networking.md#connect-two-bases), exchange verified replacement pins and coordinate a cutover with the other operator. Move each import to the new peer rather than importing the same Callsign twice on one Wire. Apply the changes on both sides and verify real traffic.

To retire an entire machine, also remove its ingress placement while still reachable, revoke credentials and vault membership, and remove stale peer assignments. Verify the remaining peers. There is **no** `basedef host remove` or whole-Base teardown command. Review Docker resources by ownership. Retire `bd-<base>-agent`, `bd-<base>-switchboard` and any helpers before removing the `bd-<base>` and `bd-<base>-wire` networks. Do not use a global system prune.

## Retention and backups

Automatic pruning uses `boot.retain`, including the current Release. `basedef prune api` applies the installed retention setting immediately. It is not a registry cleanup or a Docker-wide image prune. Removing retained containers can make local rollback impossible.

Back up application data using application-aware snapshots, not container images. Protect the [shared state and companion volumes](architecture.md#what-the-agent-retains) separately, including the enrollment identity, unlock keys and certificate state. Keep recoverable copies of public pins and the operator key in separate locations. Test restoration on an isolated network; never run two active agents with the same identity.
