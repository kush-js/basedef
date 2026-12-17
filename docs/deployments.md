# Builds, Deploys and rollback

[Docs](README.md) · [Command reference](commands.md) · [Control and CI](control-and-ci.md)

Running more than one application? [Use a shared Manifest and deploy one Service by name](multiple-apps.md). `basedef deploy api` doesn't release `inference`. A bare `basedef deploy` targets all matching Services.

## Choose the right operation

| What changed? | Command for Service `api` |
| --- | --- |
| New Host without Docker | [Prepare the Host](getting-started.md#prepare-a-remote-host) with `basedef --host api host setup --yes`. No application Deploy. |
| New project and Docker-ready Hosts | `basedef setup api` — enroll, apply, boot missing accessories and deploy |
| Dockerfile or app source | `basedef deploy api` — apply, build, push, pull, roll out |
| CI has already pushed `v42` | `basedef deploy api -P --version v42` — apply, pull, roll out |
| Keep the current Host settings and deploy a prebuilt image | `basedef deploy api -P --version v42 --skip-apply` or `basedef redeploy api --version v42` |
| Image is already on each target Engine | `basedef deploy api --local-image --version v42` — no registry traffic for this Artifact |
| Runtime settings, environment, proxy or placement | Review and run `basedef manifest apply`; deploy affected workloads to recreate containers. Infrastructure may change during Apply. |
| Restart the exact same containers | `basedef service restart api` — no fresh environment, no new Release |
| Revert an image | `basedef rollback v41 --service api` — uses the retained local image ID, not a registry tag lookup |

## Automatic Deploy locks

**Upgrade existing agents first.** For v0.12.0, pause pipelines and let active changes finish. With the new operator CLI and Docker admin access, [upgrade one Host at a time](upgrading.md#upgrade-an-enrolled-host), for example `basedef --host api host upgrade`. Verify the agent version and real traffic on each Host, then update the other operator CLIs and CI pins before resuming.

`deploy` (including `-P` and `--skip-apply`), `redeploy`, Service and accessory `boot` and `reboot`, `rollback` and the rollout portion of `setup` take locks automatically. After any `setup` enrollment, the CLI must reserve **all affected Hosts** before Apply, build, hooks or rollout, including Hosts in later batches:

- **With Apply:** every selected Host, even a database Host that doesn't run the named Service.
- **Without Apply:** only the selected workloads' target Hosts.

Each Host agent admits one Deploy at a time for its Base, across all [control paths](control-and-ci.md#control-paths). The lock belongs to the command, not the login. While a laptop is deploying to `api`, a CI job can't deploy there even with the same credentials or for a different Service. Deploys on disjoint Hosts or in different Bases can proceed. Read-only commands, `deploy --dry-run` and standalone builds don't take Deploy locks.

If any Host is busy, unreachable or too old to accept the reservation, the command stops before changing traffic. It never falls back to an unlocked rollout. On success or error, including a partial reservation, the CLI tries to release **only its own** locks.

### If a Deploy is blocked or interrupted

With Host-wide read access, run `basedef --host api lock status` for each affected Host. **Don't run `lock release` for a Deploy.**

| Status | What to do |
| --- | --- |
| `locked (automatic Deploy, expires in Ns)` | Wait. The CLI renews every 30 seconds, so the countdown isn't a rollout estimate. If the CLI dies, the lock expires 120 seconds after the last renewal or initial acquisition. |
| `locked (operation in progress)` | A change the Host already accepted is still running after expiry. Wait for it to finish, even if that takes longer than 120 seconds. |
| `locked (manual)` | Contact the [maintenance owner](operations.md#pause-changes). This lock doesn't expire. |
| `unlocked` | After an interruption, [check each Host](recovery.md#establish-what-is-serving) before starting a fresh Deploy or rollback. |

After expiry or an agent restart, that Host rejects further changes from the interrupted run. An unlocked Host doesn't mean the Deploy succeeded or was undone. Locks don't undo Apply, hook side effects or Releases already serving on other Hosts.

## Automatic Manifest Apply

By default, `basedef deploy` runs the equivalent of `basedef manifest apply` **once**, before the first build, hook or Service rollout. It uses the same `--manifest`, `-d` destination, public pins and Host filters. No separate Apply is necessary for an ordinary operator Deploy.

```sh
# Apply the reviewed configuration and release only api
basedef deploy api

# Apply only on the API Host, then pull a prebuilt tag there
basedef -d prod --host api deploy api -P --version v42

# Leave runtime configuration and dotenv snapshots alone
basedef -d prod deploy api -P --version v43 --skip-apply
```

**Review the full Base.** A Service name limits which application is released. Unless you filter Hosts, Apply reaches every Host in the Base, including a dedicated proxy or database Host. Each receives the complete runtime Manifest and only its required dotenv values. Routes, DNS, probes and log forwarding can change immediately. Apply doesn't re-enroll controllers or recreate unrelated workload containers.

`--skip-apply` skips that administrative step, not local validation, image selection, builds or hooks. The agent uses its installed repository, mounts, environment and secret snapshot. `-P` and `--local-image` control image handling independently. `redeploy`, `service boot` and `service reboot` continue using installed settings. `setup` applies once after enrollment and reservation.

With `BASEDEF_DEPLOY_TOKEN` or `BASEDEF_GITHUB_AUDIENCE`, `deploy` automatically skips Apply. An iroh controller key with only a Service grant needs `--skip-apply` explicitly. Don't grant CI admin access. An Apply error stops the command before it builds, pushes or rolls out. Hosts that already applied may have changed, and later build, hook or rollout failures don't undo configuration. Check `basedef audit` before retrying.

For [Wire changes](networking.md), include all affected Hosts in Apply, including callers. A caller needs Wire membership, not its own listening port. If you're [upgrading from v0.1.0](getting-started.md#change-or-upgrade), replace agents first, apply and recreate **all** workloads. Restarting an old container doesn't add the internal bridge or DNS configuration.

## Preview a Deploy

Use the exact Manifest, destination, filters, image flags and credentials planned for the actual command. Add `--dry-run` to `deploy`:

```sh
basedef --json -d prod deploy api -P --version v42 --dry-run
basedef --json -d prod --host api deploy api -P --version v42 --skip-apply --dry-run
```

Read each `plan` in `results`. `hosts` lists the Hosts receiving the Service Release. `apply_hosts` lists the Hosts receiving the **same single Apply** across all plans. The first command can include a database Host in `apply_hosts` even if the API runs only on Host `api`. The second has `apply_hosts: []`. `build` includes the push; `pull` says whether Hosts will fetch the image.

This is a local selection check, not a diff against installed state. It reads the Manifest, overlays and local pins, validates them and resolves the image tag. It doesn't contact Hosts or registries, load secret values, start Deploy output sinks, run hooks, build, push or pull. A dirty Git build can generate a different tag on the real run; pass an explicit `--version` for a reproducible plan. Verify access, available images and readiness separately. Only remove `--dry-run` when the change is authorized.

## Build once and deploy the same tag

```sh
basedef build dev api --version local-test
basedef build push api --version v42
basedef build pull api --version v42
basedef deploy api -P --version v42
```

These illustrate independent commands, not four required steps. `build dev` uses Buildx `--load` to load the image into the Docker client's image store. `build push` pushes without contacting target Hosts. `build pull` prefetches only. `build deliver` combines build, push and prefetch without starting containers. `deploy -P` still pulls; to use a prefetched image without pulling again, an administrator can use `--local-image`.

See [Buildx recipes](builders.md) for monorepos, remote builders, multi-platform images and cache settings, or [CI workflows](ci-recipes.md) to split the two jobs.

### Release selection

1. An explicit `--version TAG` wins for a taggable repository. Use a Docker tag, not a complete image URL. Tags are 1–128 ASCII letters, digits, `_`, `.` or `-`, and cannot start with `.` or `-`.
2. For a prebuilt operation, an existing tag or digest in `artifact` is used if you omit `--version`. A digest-pinned Artifact cannot be rebuilt or overridden with another version.
3. Otherwise the CLI uses Git HEAD. A dirty build appends `-dirty-` and a random suffix. A prebuilt operation refuses to guess the tag in a dirty checkout. Without Git, specify a tag or use a pinned prebuilt image.

Use an immutable tag or digest for production. If `v42` is overwritten between Hosts, pulling that tag can deploy different bytes. Retaining a Release protects the image on a particular Host; it does not publish an archive.

## Registry access

For separate push and pull accounts, credential rotation and a preflight pull, follow the [registry runbook](registry.md).

```yaml
registry:
  server: registry.example.org
  username: deploy-pull
  password: dotenv://REGISTRY_PULL_PASSWORD
```

Set `artifact: registry.example.org/team/api` on the Service. The agent sends pull credentials only for an exact registry prefix, including any port. It does not inherit the laptop's Docker login. Supply the reference through [secrets](secrets.md) when applying the Manifest.

For a separate push identity, authenticate Docker on the builder with `docker login` or CI-native registry login. `basedef registry login` runs **locally** and supports `env://` or `dotenv://` passwords. Before a push, if the configured `env://` variable exists in the operator environment, basedef logs the builder in with that identity. Avoid setting that variable on a builder intended to use a different push account. `registry logout` does not revoke Host credentials.

## What happens during rollout

The [canary walkthrough](rollout.md) follows two API Hosts from `v41` to `v42`, including the case where only the first Host upgrades successfully.

```mermaid
flowchart TD
    A[Resolve image on selected Host] --> B[Create candidate replicas]
    B --> C{All ready before timeout?}
    C -->|No| D[Discard candidate; old Service keeps serving]
    C -->|Yes| E[Switch live targets and reconcile ingress]
    E --> F{Route and journal succeeded?}
    F -->|No| G[Restore previous targets; discard candidate]
    F -->|Yes| H[Drain, stop old replicas, prune retained history]
```

The deployment gate checks running state, image health and configured TCP or HTTP readiness. Make sure a Host has room for old **and** new replicas. Don't share an exclusive writable database volume across overlapping Service Releases. Drain is a fixed delay, not request-count tracking. A failure stopping or pruning old containers can occur **after** the new Release is serving.

Workloads run in name order, not dependency order. For a multi-Host Service, the CLI processes the `hosts` list in batches of `boot.limit`, waiting `boot.wait` seconds between batches. A failing batch finishes its outstanding operations and prevents later batches. There is no distributed rollback. Inspect each Host before retrying.

### Accessories

`setup` boots missing selected accessories before Services. Ordinary `deploy` never updates them. `basedef accessory boot redis` and `basedef accessory reboot redis` both create a fresh Release from a prebuilt image. They stop the active accessory **before** creating the replacement and try to restart it if the candidate fails. Plan for downtime and back up the data. `accessory restart redis` instead restarts the existing container.

## Hooks

See [hook scripts and failure behavior](hooks.md) for a working approval guard, clean-build check and migration guidance.

Place executable files under `basedef/hooks/` in the operator's working directory. The CLI invokes them directly, not inside a Service. Use a shebang. Each receives `BASEDEF_BASE`, `BASEDEF_SERVICE`, `BASEDEF_RELEASE` and inherits the operator environment.

| Hook | When it runs |
| --- | --- |
| `pre-build` | Before an actual build, including `build dev`; skipped for prebuilt operations. |
| `pre-deploy` | After optional build/push, before the selected workload's first Host batch. |
| `post-deploy` | After all batches for that workload succeed. Failure does **not** undo the Deploy. |

A nonzero exit stops the command. The deployment hooks also run for `boot`/`reboot`, not for `rollback`, `start` or `restart`. Review hooks before running commands from an unfamiliar checkout, especially in CI.

## Rolling back safely

```sh
basedef --host api service releases api
basedef --host api rollback v41 --service api
basedef --host api status api
```

The target must be retained on **every selected Host**. Without a version, the previous entry is chosen independently on each Host. Rollback creates fresh containers from the old image with the **current** Manifest and current secrets. It does not restore data, schema, files or historical configuration. Check database compatibility first. See [operations](operations.md) for pruning and partial failures.
