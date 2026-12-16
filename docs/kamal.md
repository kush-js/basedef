# Moving from Kamal

[Docs](README.md) · [Manifest reference](manifest.md) · [First Deploy](first-deploy.md) · [CLI reference](commands.md)

You can usually keep your Dockerfiles, registry and application images. Replace the deployment configuration and decide how Services discover each other. basedef doesn't read Kamal configuration, take over its containers or import its Release history. Treat the first basedef Deploy as a new installation.

This guide compares Kamal 2's [configuration](https://kamal-deploy.org/docs/configuration/overview/), [roles](https://kamal-deploy.org/docs/configuration/roles/) and [deployment flow](https://kamal-deploy.org/docs/commands/deploy/) with basedef. The commands below operate on basedef unless explicitly marked otherwise.

## Inventory before translating

For **each destination**, record the actual image reference, entrypoint and arguments, Host assignments, container port, readiness response, volume paths, credentials, external DNS and traffic switch. Check `.kamal/hooks` and CI as well as `config/deploy.yml`. A migration, worker quieting step or asset build may live outside the YAML.

Start on isolated Hosts or a separate staging environment. Keeping the same Docker Host does not share service discovery. It can also create port conflicts, resource pressure or two processes writing the same data. Never start a second scheduler, queue consumer or database writer until its behavior during overlap is understood.

## Translate the Manifest

| Kamal input | basedef equivalent or decision |
| --- | --- |
| `config/deploy.yml` | `basedef/basedef.yml`, or use `--manifest PATH`. No ERB evaluation. |
| `service`, `image` | Name the environment with `base`. Define one or more `services` with an `artifact` each. Include the registry host in the repository path. |
| `servers` and roles | Give each machine a key under `hosts`. Each workload lists those keys in `hosts: [...]`. There is no implicit primary or web role. |
| Role `cmd` and options | Use a separate Service and an argument list. `cmd` overrides image `Cmd`, not `Entrypoint`. Set supported fields such as `cpus`, `memory` in bytes, `volumes` and `logging` explicitly. |
| Role tags | Tags filter Hosts with `--tag`; they don't supply environment overrides. Split a Service if containers need different runtime settings. |
| `registry` and `builder` | [Registry](registry.md) credentials and a per-Service [Buildx configuration](builders.md). Check push and pull access independently. |
| `accessories` | Separately managed [accessories](accessories.md) using prebuilt images. Supply explicit placements and mounts. No data migration is implied. |
| `.kamal/secrets` | [Reference-based secrets](secrets.md). `basedef/secrets` is a dotenv file, not a shell script. Remove command substitutions and provision their results securely. |
| `proxy`, SSL and public hosts | Optional `ingress` maps hostnames to **Service keys**. Choose Caddy or HAProxy. An application `port` alone never publishes a Host port. |
| App-to-accessory hostname | Assign a Callsign, port and shared Wire. Change clients to use the resulting `.wire` name. |
| `retain_containers` and boot timing | `boot.retain` includes the current Release. Compare [readiness, drain and stop timing](rollout.md) rather than copying numbers blindly. |
| `aliases` and hooks | Static lists of arguments, plus three [operator hooks](hooks.md). There is no automatic conversion of scripts or `KAMAL_*` variables. |

There is no general Docker option passthrough, built-in cron scheduler, asset bridge, inline Ruby, interactive `exec` session or global `remove` command. Keep external jobs outside the Manifest. For content-hashed assets, keep both versions available at the CDN or in your release process during overlap. Report any remaining unsupported requirements before cutover.

## Example: web and worker from one image

Suppose the current web role starts the image's default command on port 3000, and the job role runs `bin/jobs`. Both need the same session key and an existing external database. An inventory might contain this **Kamal excerpt**, not a basedef Manifest:

```yaml
service: shop
image: team/shop
servers:
  web: [web.example.org]
  jobs:
    hosts: [jobs.example.org]
    cmd: bin/jobs
env:
  secret: [SESSION_KEY, DATABASE_URL]
```

Use `basedef init` in a clean migration branch and replace the generated starter with the following. Adapt addresses, repository, credential names, health path and command to the actual image. The example uses a public or already accessible registry and deliberately omits public ingress.

```yaml
base: shop-stage
hosts:
  edge: {address: deploy@web-stage.example.org, tags: [http]}
  jobs: {address: deploy@jobs-stage.example.org, tags: [queue]}
x-app: &app
  artifact: registry.example.org/team/shop
  env:
    secret: [SESSION_KEY, DATABASE_URL]
services:
  web:
    <<: *app
    hosts: [edge]
    port: 3000
    callsign: shop
    health: {path: /up, timeout: 45}
  worker:
    <<: *app
    hosts: [jobs]
    cmd: [bin/jobs]
```

The worker may call `shop.wire:3000` but has no inbound Wire name. Both Services point to the same repository; build once, then release the **same tag** twice. Provision staging-only credentials in `basedef/secrets`, not the production database URL. For a private repository add a scoped [pull identity](registry.md) first.

## First deployment without switching public traffic

Assume Docker already works on both Hosts and `v42` is an existing, approved image. Check the SSH identities, then:

```sh
basedef manifest check
basedef host bootstrap
basedef manifest apply
basedef secrets check
basedef deploy web -P --version v42
basedef status web
basedef --host edge switchboard routes
```

Verify public pins after bootstrap and before Apply. On a fresh machine use [Host setup](hosts.md) first. If building instead, run `basedef build push web --version v42` **before** the first Deploy, only for an unused tag. Don't rebuild the worker under an already published tag.

Check the web response from a caller with access to the Wire. Verify database compatibility and queue isolation, then start the worker only if it won't compete with the old system:

```sh
basedef deploy worker -P --version v42
basedef status worker
basedef logs worker -n 30
```

A worker can be running without consuming jobs. Verify queue progress with an application-level test. Run schema changes once with a separately approved migration procedure, not once per Host in a broad `exec`.

## Change the operator workflow

| Familiar action | basedef command and difference |
| --- | --- |
| `kamal setup` | Separate `basedef host setup --yes` for Docker provisioning from `basedef setup web`. The latter bootstraps, applies and boots **only missing accessories on matching Hosts** before the selected Service. |
| `kamal deploy` | `basedef deploy web` applies the Manifest, builds, pushes, pulls and deploys. Add `--skip-apply` to keep installed settings. |
| `kamal deploy -P` | `basedef deploy web -P --version v42` still pulls. `--local-image` skips that too and requires admin. |
| `output.file` and `output.otel` | [Save or export Deploy progress](telemetry.md) on the operator. Use `logging.otel` separately to forward application stdout and stderr from the Host. |
| `kamal app logs` | `basedef logs web -f -n 50`. `app` is also an alias for `service`. |
| `kamal app exec` | `basedef --host edge service exec web bin/version` if the image provides that executable. First current replica per selected Host, non-interactive. |
| `kamal config` | `basedef manifest` prints the merged local configuration, not remote state. `manifest check` is safer to share. |
| `kamal rollback` | `basedef --host edge rollback v41 --service web` requires a retained **basedef** Release on that Host. |
| Host and role filters | Use `--host edge`, `--site west` or `--tag queue` with actual keys. `-h` means help. No `--roles` or wildcard Host matching. |

## Cut over and keep an exit path

1. Freeze competing pipelines. Keep the previous image, traffic configuration, backups and rollback owner available. Verify private calls and readiness on every placement.
2. Match each destination's secrets, volumes and public pins. An overlay replaces lists; a different `-d` does not by itself isolate an environment. Review [destinations](destinations.md).
3. Configure [ingress](ingress.md). Two proxies cannot both own the same Host's TCP 443. Prefer independent targets behind a load balancer so you can shift traffic back. If sharing a Host, plan an explicit handoff and downtime.
4. Verify the public application, workers, database writes and logs. If the first basedef Release is bad, steer traffic back to the known-good deployment. A basedef rollback cannot recover a Kamal container or undo schema changes.
5. Only after acceptance, retire old routing, old CI access and unused resources through their original management path. Keep data backups. For subsequent Deploys use [SSH-free CI](ci-recipes.md) or an enrolled operator.
