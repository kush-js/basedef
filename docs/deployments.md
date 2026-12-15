# Builds, Deploys and rollback

[Docs](README.md) · [Command reference](commands.md) · [Control and CI](control-and-ci.md)

Running more than one application? [Use a shared Manifest and deploy one Service by name](multiple-apps.md). `basedef deploy api` doesn't release `inference`. A bare `basedef deploy` targets all matching Services.

## Choose the right operation

| What changed? | Command for Service `api` |
| --- | --- |
| New Host without Docker | [Prepare the Host](getting-started.md#prepare-a-remote-host) with `basedef --host edge host setup --yes`. No application Deploy. |
| New project and Docker-ready Hosts | `basedef setup api` — enroll, apply, boot missing accessories and deploy |
| Dockerfile or app source | `basedef deploy api` — build, push, pull, roll out |
| CI has already pushed `v42` | `basedef deploy api -P --version v42` — pull, roll out |
| Image is already on each target Engine | `basedef deploy api --local-image --version v42` — no registry traffic for this Artifact |
| Runtime settings, environment, proxy or placement | Review and run `basedef manifest apply`; deploy affected workloads to recreate containers. Infrastructure may change during Apply. |
| Restart the exact same containers | `basedef service restart api` — no fresh environment, no new Release |
| Revert an image | `basedef rollback v41 --service api` — uses the retained local image ID, not a registry tag lookup |

The CLI chooses build settings and target Hosts from local files. The agent uses **the approved Manifest on that Host** to choose the repository, mounts, environment and runtime options. A Deploy request carries a Service and Release, not a replacement configuration. If the versions disagree, stop and reconcile deliberately. Do not treat a Deploy error as permission to apply an unreviewed Manifest.

A Deploy doesn't grant [Wire access](networking.md) or install edited Callsigns, memberships or peer pins. Apply those changes as an admin on all affected Hosts. A caller needs Wire membership, not its own listening port. If you're [upgrading from v0.1.0](getting-started.md#change-or-upgrade), replace agents first, apply and recreate **all** workloads. Restarting an old container doesn't add the internal bridge or DNS configuration.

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
basedef --host edge service releases api
basedef --host edge rollback v41 --service api
basedef --host edge status api
```

The target must be retained on **every selected Host**. Without a version, the previous entry is chosen independently on each Host. Rollback creates fresh containers from the old image with the **current** Manifest and current secrets. It does not restore data, schema, files or historical configuration. Check database compatibility first. See [operations](operations.md) for pruning and partial failures.
