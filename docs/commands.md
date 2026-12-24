# basedef CLI reference

[Docs](README.md) · [Key concepts](key-concepts.md) · [Quick reference](quick-reference.md) · [Manifest](manifest.md) · [Deployments](deployments.md) · [Access scopes](control-and-ci.md)

```text
basedef [GLOBAL OPTIONS] COMMAND [SUBCOMMAND] [ARGUMENTS] [OPTIONS]
```

`<name>` is required. `[name]` is optional. Use the **Manifest key** for a workload, not its public domain, Callsign or image name. Omit a workload only when you intend to select all applicable workloads. `basedef help`, `basedef help service exec` and `basedef service exec --help` describe the installed command tree.

## Find the right command

| I want to… | Start with | Worked example |
| --- | --- | --- |
| Update this computer's CLI | `upgrade --check`, `upgrade` | [Local CLI upgrades](upgrading.md#update-the-local-cli) |
| Prepare a project or install changed settings | `init`, `manifest check`, `manifest apply` | [Local files versus installed configuration](project.md) |
| Choose a destination or restrict a change | `-c`, `-d`, `--site`, `--tag`, `--host` | [Merge and inspect two environments](destinations.md) |
| Set up private SSH with OIDC | `host access`, `host cloud-init` | [Existing server or first boot](opkssh.md) |
| Enroll Docker or replace an agent | `host setup`, `host bootstrap`, `host upgrade` | [SSH and Docker access](hosts.md) · [Upgrade steps](upgrading.md) |
| Publish or prefetch an Artifact | `build`, `registry` | [Buildx examples](builders.md) · [Test a private pull](registry.md#test-a-pull-without-switching-traffic) |
| Change the serving version | `setup`, `deploy`, `redeploy`, `rollback` | [First Deploy](first-deploy.md) · [Canary rollout](rollout.md#canary-one-host) · [Hooks](hooks.md) |
| Update one application in a shared Base | `deploy api`, `service releases api` | [Independent API and inference Deploys](multiple-apps.md) |
| Start or stop containers | `service`, `accessory` | [Worker lifecycle](services.md) · [Stateful workloads](accessories.md) |
| Trace a request on a single Host | `status`, `logs`, `service exec`, `accessory exec` | [Inspect a time window and a replica](logging.md) |
| Test a private address | `callsign`, `switchboard routes` | [Cross-Host protocol checks](multi-host.md#test-from-the-actual-callers) |
| Check public traffic | `ingress sync`, `ingress logs` (`--tunnel` or `--alderson`) | [HTTPS origin](certificates.md) · [Cloudflare](cloudflare.md) · [Load balancer](load-balancers.md) · [Alderson sidecar](ingress.md#experimental-alderson) |
| Grant access or pair a vault | `auth`, `secrets` | [Controller policy](access-policy.md) · [CI](ci-recipes.md) · [Secret providers](secret-providers.md) |
| Resolve a failed operation | `audit`, `lock`, `prune` | [Incident recovery](recovery.md) · [Retirement](operations.md#move-or-retire-a-workload) |

## Global options

| Option | Meaning |
| --- | --- |
| `-c, --manifest PATH` | Select a complete YAML file. Default: `basedef/basedef.yml`. No implicit overlay or directory change. See [independent environments](project-layout.md). |
| `-d, --destination NAME` | Merge the sibling overlay, e.g. `basedef/basedef.prod.yml`. The overlay must exist. |
| `--host NAME[,NAME…]` | Restrict to named Hosts. May be repeated. Unknown names fail. |
| `--site NAME` | Select Hosts assigned to this Site. |
| `--tag NAME` | Select Hosts carrying this tag. **Not** an image tag. |
| `--non-interactive` | No prompts or terminal styling. Does **not** imply `--yes` or `--replace`. |
| `--json` | Emit one result object on stdout. Implies `--non-interactive`. |
| `--jsonl` | Flush one JSON event per line. Implies `--non-interactive`. Use this for `--follow`. |
| `-h, --help` | Show help for the current command. |
| `-V, --version` | At the top level, print the CLI version. On a build or Deploy command, `--version TAG` selects an Artifact. On `upgrade` it selects a CLI release. |

Host, Site and tag filters intersect. They select where a command runs; they don't edit placement or restrict the contents of an applied Manifest. Use `basedef -d prod --host api status api`. Put flags **before** an `exec` command's executable to avoid passing them to the container.

## Local CLI updates

`basedef upgrade [--check] [--version TAG]` updates only the executable you invoked. No Manifest or Host access. Default: latest stable release. Use `--check` to compare versions without installing, `--version v0.15.0` or `BASEDEF_VERSION` to pin a target, and `BASEDEF_DOWNLOAD_BASE` for a trusted HTTPS or local `file:///` mirror. No automatic downgrades. For v0.13.0 or older, [rerun the installer once](upgrading.md#update-the-local-cli). For a Host, use `basedef --host api host upgrade` instead.

## Project and Manifest

| Command | Effect |
| --- | --- |
| `basedef init` | Create the Manifest and parents, `basedef/secrets` (0600), inactive hook samples and Git/Docker ignore rules. Preserve existing files; fail if the Manifest exists. See [project layout](getting-started.md#initialize-a-project). |
| `basedef manifest` | Print the normalized, merged local Manifest including public pins. Does not fetch a live Host's copy. |
| `basedef manifest check` | [Lint the selected Manifest](manifest.md#validate-before-deploying) locally. Exits nonzero on error. Commands using a Manifest also validate automatically. No Host, vault or registry access. |
| `basedef manifest apply` | Admin: send the entire approved Manifest and Host-specific dotenv values to selected enrolled agents. Reconcile Wire, adapters and applicable ingress (including optional `ingress.alderson` sidecar and mount). Sets desired config on the selected Hosts only. Does not create new application Releases. |
| `basedef setup [service]` | Admin: bootstrap selected Hosts, apply, boot missing accessories only and deploy the selected Service or all Services. Accepts Deploy flags, repeated `--env NAME` and `--offline` for the agent. Not an ordinary redeploy. |

`setup api` requires `api` to be assigned to at least one selected Host. A miss fails before enrollment or Apply. The name limits only the **Service** step, not enrollment, Apply or the accessory step. `basedef --host db setup` without a Service name is valid on an accessory-only Host: it boots missing dependencies and keeps existing ones. All forms assume Docker works. For precise ordering use `host setup --yes` or `host bootstrap`, `manifest apply`, `accessory boot` and individual Deploys.

For a new project with **one Docker-ready Host**, choose one initial operation:

```sh
# From a Dockerfile and a repository the builder can push to
basedef setup api --version v42

# Instead, use a tag already published by CI
basedef setup api -P --version v42
```

Both commands apply configuration and enroll an administrator when creating a new agent. Neither belongs in a Deploy-only job. For an existing Base with code changes only, use `deploy`, not `setup`.

## Deploy and build

| Command | Builds | Pushes | Pulls on Hosts | Creates Release |
| --- | --- | --- | --- | --- |
| `basedef deploy [service]` | Yes | Yes | Yes | Yes |
| `basedef deploy [service] -P` | No | No | Yes | Yes |
| `basedef redeploy [service]` | No | No | Yes | Yes |
| `basedef deploy [service] --local-image` | No | No | No | Yes |
| `basedef build dev [service]` | Yes, loads locally | No | No | No |
| `basedef build push [service]` | Yes | Yes | No | No |
| `basedef build deliver [service]` | Yes | Yes | Yes | No |
| `basedef build pull [service]` | No | No | Yes | No |

Build commands select **Services**. `build pull` does not activate the image. For a split pipeline use `build push` in the build job and `deploy -P` in the approved deployment job. `deploy` runs [Manifest Apply](deployments.md#automatic-manifest-apply) once before any build, hooks or rollout. This includes `-P` and `--local-image`. A Service name limits Releases, **not** the Apply recipients. Host filters limit both. `deploy` never bootstraps or reboots accessories.

Use `--skip-apply` for a code-only change. Deploy tokens and GitHub OIDC skip Apply automatically. Other controllers need unscoped admin for Apply; a deploy-scoped controller must pass `--skip-apply`. A failed Apply stops the command, with no fallback to the old settings.

| Deploy option | Meaning |
| --- | --- |
| `--dry-run` | `deploy` only. Validate locally and [preview the selected Hosts and Artifacts](deployments.md#preview-a-deploy) without making changes. |
| `--skip-apply` | `deploy` only. Use installed runtime settings and dotenv values. Still validate the local Manifest and use its selection, build settings and hooks. |
| `--version TAG` | Explicit Release tag. Without it, use a pinned prebuilt reference when skipping the build, otherwise derive from Git. `setup` does not pass a Service tag override to accessories. |
| `-P, --skip-push` | Skip **both** build and push. `setup`/`deploy` still pull. Already implicit for `redeploy`, workload `boot`/`reboot` and `build pull`. |
| `--local-image` | Skip build, push and pull for a Deploy. The image must already exist on every selected Host; requires admin. Also works on `setup`, `redeploy` and workload `boot`/`reboot`. |
| `--no-cache` | Disable build cache on a real build. No effect on commands that inherently skip builds. |

The shared argument parser rejects `-P` with `--local-image`, and `--no-cache` with either. `build dev`, `build push` and `build deliver` require a build. `build pull` always pulls. For [tag, digest and hook rules](deployments.md), see the deployment guide.

### Build, deploy or redeploy?

```sh
# Publish once from the application checkout
basedef build push api --version v42

# Optional: resolve the pull on one Host without switching its Release
basedef --host api build pull api --version v42

# Bring that Host onto the published image without changing its settings
basedef --host api deploy api -P --version v42 --skip-apply
```

`basedef --host api redeploy api --version v42` is an **alternative** to the last line. It doesn't restart the previous container or infer the last version from the Host journal. It follows prebuilt version selection and creates a new Release. All three commands above read the local Manifest, but only the last two contact `api`. Neither sends new runtime settings in this example. Omit `--skip-apply` on `deploy` to install reviewed changes too.

### Rollback and retention

| Command | Effect |
| --- | --- |
| `basedef rollback [version] [--service NAME]` | Create a Release from a retained image on each target Host. Omit `version` for the previous entry. Specify `--service` unless exactly one Service exists. Explicit names can also target accessories; expect downtime. |
| `basedef prune [name]` | Remove Releases beyond the approved `boot.retain` limit for the named workload or all selected Services and accessories. Removes their containers and Release secret volumes, not a registry or all Docker images. |

```sh
basedef --host api service releases api
basedef --host api rollback v41 --service api
basedef --host api status api
```

Rollback uses **current settings and secrets**, not a historical Manifest or database snapshot. Check retention and compatibility on every target first.

## Workload management

The same commands exist under `service` and `accessory`. They target different maps. The `boot` and `reboot` forms use installed settings, do not take `--skip-apply` and always skip building; use a tagged prebuilt image. Other lifecycle commands do not take Deploy flags.

| Service command | Accessory command | Effect |
| --- | --- | --- |
| `basedef service boot [name]` | `basedef accessory boot [name]` | Create a new Release from a prebuilt Artifact; all of that kind if no name. |
| `basedef service reboot [name]` | `basedef accessory reboot [name]` | Same prebuilt rollout as `boot`; **not** a restart. |
| `basedef service start <name>` | `basedef accessory start <name>` | Start existing current containers, check readiness, restore routing. |
| `basedef service stop <name>` | `basedef accessory stop <name>` | Withdraw routing, drain, stop and retain containers. |
| `basedef service restart <name>` | `basedef accessory restart <name>` | Stop and start current containers. Interrupts traffic. Does not refresh injected settings. |
| `basedef service status <name>` | `basedef accessory status <name>` | Show current Release and ready/desired count. |
| `basedef service releases <name>` | `basedef accessory releases <name>` | List current and retained Releases with image and container IDs per Host. |
| `basedef service logs <name>` | `basedef accessory logs <name>` | Read current containers' output. See log options below. |
| `basedef service exec <name> <command> [args…]` | `basedef accessory exec <name> <command> [args…]` | Non-interactive command on the first current replica **per selected Host**. Returns stdout on success. No implicit shell or TTY. |
| `basedef service remove <name> --yes` | `basedef accessory remove <name> --yes` | Destructive: stop and remove all recorded Releases and their secret volumes on selected Hosts. Does not edit YAML. |

Services overlap old and new replicas during rollout. Accessories are stop-first. Before removal, review [placement changes and data safety](operations.md#move-or-retire-a-workload).

### Restart or recreate?

- **Same image, same settings:** `basedef --host api service restart api` stops and starts existing containers. Plan for interruption.
- **Same image, new settings:** Apply first, then `basedef --host api service reboot api --version v42` to create a new Release from the approved tag. A mutable tag may have moved.
- **Temporarily offline:** `basedef --host api service stop api` keeps the Release. `basedef --host api service start api` checks readiness before restoring targets.
- **Permanently remove:** inspect `service releases` and confirm traffic and backups before using `remove --yes`. Remove the placement from the Manifest only after its local Releases are gone.

## Host, routing and logs

| Command | Effect |
| --- | --- |
| `basedef host access [--yes]` | Set up [opkssh + Pigeons](opkssh.md) for one Linux Host, or renew the developer login from a verified profile. No Docker or Deploy. |
| `basedef host cloud-init [--yes]` | Write [first-boot user data](opkssh.md#new-vps-with-cloud-init) to `basedef/<base>.<host>.cloud-init.sh` locally. No existing SSH path required. |
| `basedef host setup [--opkssh] [--yes] [--env NAME] [--replace] [--offline]` | Prepare Docker, then bootstrap the agent and Switchboard without applying or deploying. Remote preparation needs approval for Docker installation, enabling Docker at boot and root-equivalent group access. On `local`, require an existing Engine. [Prerequisites](getting-started.md#prepare-a-remote-host). |
| `basedef host bootstrap [--opkssh] [--env NAME] [--replace] [--offline]` | Install or start the agent and Switchboard through Docker. `--replace` re-enrolls the Host and recreates both containers, keeping state but interrupting Wire connections. Repeat `--env NAME` for every required exported variable. |
| `basedef host upgrade [--offline]` | Upgrade running agents to the CLI version sequentially, verifying pins and retaining enrollment, environment and state. Leave a separate Switchboard running. Plan maintenance for the first migration from a combined agent. Requires Docker admin access, not CI Deploy credentials. [Safe procedure](upgrading.md#upgrade-an-enrolled-host). |
| `basedef host status` | Host and local workload health on selected Hosts. |
| `basedef host logs` | Agent container output, not system logs. |
| `basedef status [name]` | Report health for a Service or accessory, or all selected workloads. Inspect the text: a successful query can report `degraded`. |
| `basedef logs <name>` | Shortcut for current workload logs across matching Hosts. |
| `basedef wire join [--wire NAME] [--persist] [--yes]` | [Join from this laptop](wire-join.md). Default Wire: `default`. Use `--host api` to select a gateway. Foreground until Ctrl-C, or background with `--persist`. `--yes` approves local machine-wide mappings, listeners and requested startup. Use `--jsonl` for foreground events. |
| `basedef wire status [--base NAME] [--wire NAME]` | List local sessions and authorized names and ports without reading a Manifest. Local administrator access required. |
| `basedef wire leave [--base NAME] [--wire NAME]` | Disconnect this Base and Wire and remove managed networking and startup. `--base` works outside the project. |
| `basedef callsign <name> [--wire NAME]` | Compute nearest addresses locally, one per joined Wire. Use `--wire` to select one and `--host` for an exact placement. Errors without an explicit Callsign. No port means no DNS or TCP target. |
| `basedef switchboard routes` | Show the installed Wire directory, local ready targets and remote peer assignments. A listed peer isn't a live connection test. |
| `basedef switchboard logs` | Read the stable Wire networking container's logs. Requires a v0.12.0 or newer agent and `read` covering `@switchboard`. |
| `basedef ingress sync` | Admin: reconcile the installed proxy, routes, certificates, optional tunnel and optional `ingress.alderson` sidecar and mount on selected ingress Hosts from the **installed** Manifest. Does not upload local YAML edits (use `manifest apply` for those). With [managed DNS](cloudflare.md#manage-public-dns-automatically) enabled this can create or update public A/AAAA records. |
| `basedef ingress logs [--tunnel]` | Active proxy logs, or `cloudflared` connector logs with `--tunnel`. Conflicts with `--alderson`. |
| `basedef ingress logs --alderson` | Managed experimental Alderson sidecar logs on selected ingress Hosts. Requires v0.15.0 or newer and `ingress.alderson` in the local Manifest; conflicts with `--tunnel`. [Details](ingress.md#experimental-alderson) |
| `basedef audit` | Print the selected Hosts' local audit journals. |

`ingress` commands act on Hosts in `ingress.hosts` after global selectors (`--host`, `--site`, `--tag`) filter them, and require `ingress` to exist in the local Manifest. `ingress logs` variants accept all [log options](#log-options) and use normal protected read access: `read` covering the selected internal component (`@ingress`, `@cloudflared` or `@alderson`). An unscoped `read` grant covers these component names; a `read` grant scoped to an application Service such as `service: api`, or a Deploy-only credential, does not. `manifest apply` and `ingress sync` require unscoped `admin` or Docker admin access. For `ingress.alderson` lifecycle rules and verification, see the [Alderson sidecar guide](ingress.md#experimental-alderson).

**Agent image:** `host setup`, `host bootstrap`, `host upgrade` and `setup` use `ghcr.io/kush-js/basedef:v<CLI version>`, never `latest`. A failed pull falls back to the running Linux binary or, on macOS and Windows releases, the embedded Linux payload selected by the target Engine architecture. `--offline` skips the pull; `BASEDEF_AGENT_BINARY` selects a specific matching static binary and also bypasses GHCR. These options only change how the agent is obtained. They do not prevent OS package installs, application pulls or other network access. `--local-image` refers to workload images instead.

### Private SSH options

Use `host access` for access alone, or pass `--opkssh` to `host setup` or `host bootstrap` to also enroll through the resulting route. The [SSH guide](opkssh.md) covers prerequisites and recovery. Select one Host. Use **basedef v0.11.0 or later** for cross-distribution support. `--ssh-user` names an existing account on that image, not the distribution or necessarily the initial SSH user.

| Option | Meaning |
| --- | --- |
| `--issuer URL` | HTTPS issuer of your existing, restricted OIDC provider. Required on first setup and `host cloud-init` unless entered at the prompt. |
| `--client-id ID` | Dedicated public client ID. Defaults to `opkssh`. |
| `--ssh-user NAME` | Existing Linux account shared by **every identity** accepted for that client. No Linux accounts for developers are created. |
| `--identity PATH` | Existing opkssh private key path with matching `-cert.pub` instead of a browser login. Not for `host cloud-init`. |
| `--yes` | Approve the requested changes. The private SSH path prompts on an interactive terminal if omitted. Required in unattended mode. |

For subsequent access, `basedef/<base>.<host>.ssh.json` supplies the policy and server pins. An issuer, client or user override must match. `--non-interactive`, `--json` and `--jsonl` never initiate a browser login. They require a current credential for connection, not for cloud-init generation.

For an accessory `redis` with `callsign: cache`, `port: 6379`, `hosts: [db]` and `wires: [default, asia]`:

```sh
basedef callsign redis                           # cache.wire:6379 and cache.asia.wire:6379
basedef callsign redis --wire asia               # cache.asia.wire:6379
basedef --host db callsign redis --wire asia     # cache.db.asia.wire:6379
basedef --host api switchboard routes            # inspect the caller's agent
```

Here `--host db` selects the **receiver** for `callsign`; it doesn't test the connection from `db`. Check from a [caller on the same Wire](networking.md#addressing-and-traffic). Changing Switchboard's Docker binding for Host Tailscale requires [planned re-enrollment](upgrading.md#upgrade-an-enrolled-host) with `host bootstrap --replace`, not `host upgrade`. Repeat all required `--env NAME` options and then apply.

### Log options

These commands read Docker, not your remote log backend. For automatic forwarding or a local file per deployment, configure [log export](telemetry.md) in the Manifest.

All `logs` commands [color sources and log levels](logging.md#read-color-coded-logs) in a terminal, including while following. Use `--non-interactive` or `NO_COLOR=1` for plain text. Select `--jsonl` for automation with `-f`. All viewers accept the same options:

| Option | Behavior |
| --- | --- |
| `-f, --follow` | Stream until interrupted or disconnected; reconnect after a replica change. |
| `-n, --lines N` | Tail N lines per container; default `100`. |
| `-t, --timestamps` | Request Docker timestamps. |
| `--since SECONDS` | Unix epoch seconds, not a duration like `10m`. |
| `--grep TEXT` | Case-sensitive substring filter on returned lines. Not a regular expression. |

```sh
basedef --host api logs api -f -n 30 -t --grep timeout
basedef --site cloud host logs --since 1767225600
basedef --host db accessory exec redis redis-cli ping
```

## Authorization, credentials and locks

| Command | Effect |
| --- | --- |
| `basedef auth id` | Print the local public controller ID; creates a private key on first use under `$HOME/.basedef` or `%USERPROFILE%\.basedef` on Windows. No Manifest required. |
| `basedef auth token [--service NAME] [--ttl SECONDS]` | Mint a signed Deploy token locally. TTL 1–3600, default 600. Omit the Service only for Base-wide Deploy access. **Stdout is a secret**. |
| `basedef secrets init <vault>` | Run local `deadbolt init` for an explicitly configured Deadbolt vault. Not needed for dotenv or 1Password. |
| `basedef secrets pair-host` | Pair a Deadbolt device. Select exactly one Host, for example `--host api`. Supply the code on stdin. |
| `basedef secrets status` | Report Deadbolt state or the installed Host's reference count, never values. |
| `basedef secrets check` | Admin: resolve installed Host references without printing values. Can contact external providers. |
| `basedef registry login` | Log the local builder in using the configured `env://` or `dotenv://` password over stdin. |
| `basedef registry logout` | Log the local Docker client out of the configured registry. |
| `basedef lock status` | Show each Host's [lock state](deployments.md#if-a-deploy-is-blocked-or-interrupted): unlocked, automatic Deploy with countdown, operation still in progress or manual maintenance. Requires Host-wide read access. |
| `basedef lock acquire` | Admin: block new changes and Deploys with a persistent maintenance lock per Host. Not a global transaction. |
| `basedef lock release` | Admin: release a maintenance lock only. Cannot clear an automatic Deploy lock. |

`auth id` and `auth token` run locally. Creating a token does not check its issuer's live grants. `secrets init` also runs locally; `secrets pair-host` is an administrative request to one agent. Follow [Set up Deadbolt](deadbolt.md) for the install order and [hidden invitation input](deadbolt.md#pair-the-host). `secrets status` and `secrets check` inspect the installed configuration, not unsubmitted edits.

[Automatic Deploy locks](deployments.md#automatic-deploy-locks) need no `lock` commands. `lock acquire` blocks your own mutations too and doesn't prevent an authorized `exec`. Before releasing a maintenance lock, [establish who holds it](recovery.md#use-a-lock-for-maintenance-not-for-deployment).

For `BASEDEF_DEPLOY_TOKEN` / `BASEDEF_GITHUB_AUDIENCE`, see [access and CI](control-and-ci.md). For `BASEDEF_AGENT_BINARY`, see [agent upgrades](upgrading.md). For `BASEDEF_BASE`, `BASEDEF_SERVICE` and `BASEDEF_RELEASE`, see [hook inputs](hooks.md#what-a-hook-receives).

## Aliases

Built in: `details` → `status`, `app` → `service`, `proxy` → `ingress`. Under either `service` or `accessory`, `details` → `status` and `containers` / `artifacts` → `releases`. Those aliases show Release history, not all Docker resources.

```yaml
aliases:
  tail-api: [logs, api, --follow, --lines, "50"]
  check-inference: [status, inference, --tag, compute]
```

For example, `basedef --host api tail-api --grep timeout` selects the same Host and options as the expanded command. Arguments are a YAML list of strings, not a shell command. Quote numbers. Use a built-in command in the expansion, not another alias. Review aliases and hooks before running them in a privileged environment.

`basedef -c app.yml -d prod tail-api` and `basedef tail-api -c app.yml -d prod` both look up `tail-api` in the merged production Manifest, including an alias defined only in `app.prod.yml`. For an `exec` alias, put selectors before the alias name: arguments after the executable (for example `psql -c 'select 1'`) belong to the program in the container.

## Automation and internal entry points

These flags require **basedef v0.9.0 or later** on the workstation or runner. Check `basedef --help` and `basedef deploy --help` there. [Upgrading from v0.8.x](upgrading.md#from-v08x-to-v090) doesn't require changing the Manifest or restarting a Host agent.

```sh
basedef --json manifest check
basedef --json --host api deploy api -P --version v42 --skip-apply --dry-run
basedef --json --host api status api
basedef --jsonl --host api logs api -n 20 --follow
```

**Separate stdout and stderr.** Choose one machine format and put it before the command, especially for `exec` and aliases. Only stdout is the protocol. External build tools, SSH, hooks and diagnostics can write to stderr. Don't merge streams with `2>&1`. Use `--non-interactive` alone for a plain human transcript. All three modes close ordinary child stdin; they preserve deliberate inputs such as the Docker login password pipe. Use non-prompting hooks and provision access first.

`secrets init` requires an interactive run. For `secrets pair-host`, select one Host and pipe one fresh code on stdin. A terminal, blank input or EOF fails in unattended mode. Neither output format supplies a confirmation, changes credentials nor broadens permissions. Treat `auth token` results as secrets and logs, `exec`, clear environment values and hook output as potentially sensitive.

### Result and event formats

`--json` produces a single object, including for validation failures. For example, `basedef --json manifest check` in a Base called `demo` returns:

```json
{"results":[{"event":"check","base":"demo","valid":true}],"ok":true,"exit_code":0,"error":null}
```

`--jsonl` emits events immediately, then a `result` record on normal completion. For example, `basedef --jsonl --host api status api` could print:

```jsonl
{"host":"api","event":"host","base":"inference-prod"}
{"host":"api","event":"status","service":"api","state":"healthy","ready":2,"replicas":2,"release":"v42"}
{"event":"result","ok":true,"exit_code":0,"error":null}
```

| Event | Fields to use |
| --- | --- |
| `check`, `manifest`, `init` | `base` and `valid` on successful validation, the merged `manifest` object, or the new `path`. |
| `access`, `cloud_init` | Verified SSH `host`, `user`, `alias` and `profile` path; or selected `host` and local user-data `path`. |
| `plan` | One per matched Service: `base`, `service`, `version`, `artifact`, `build`, `pull`, `hosts`, `apply_hosts`. |
| `host`, `status` | Responding `host` with `base`, then workload rows with `service`, `state`, `ready`, `replicas`, `release`. Counts and Release are null for `not deployed`. |
| `wire` | `base`, `wire`, `state`, `host` (gateway), `persistent`, `routes` (name, port and local IP) and optional `reason`. |
| `route`, `release` | `host` with `address` and `target`, or `state`, `version`, `image` and a `containers` array. |
| `callsign`, `identity`, `token` | `service` and `address` per endpoint, public `id`, or secret `token` respectively. |
| `start`, `operation` | Batched changes: `host`, `action`, nullable `service`. `start` is JSONL-only. `operation` includes that Host's `ok`. |
| `log`, `exec`, `audit` | `host` and `line`. A line is data, not another basedef event. |
| `progress`, `message` | Descriptive `message`; Host messages include `host`. Unrecognized Host lines are preserved here. |
| `help`, `version` | Help `text` or the CLI `version`. |
| `upgrade` | Local executable `path`, starting `current` version, `target`, whether the target was newer (`available`) and whether it was installed (`updated`). |

Check both process status and the final result. `0` means the command completed, `1` an operational or validation failure and `2` a command-line parsing error. On failure `ok` is false, `error` is a diagnostic string and earlier events can still be present. Don't match error wording. Interrupted streams may have no final record. Failed batches do not undo Hosts that already succeeded. Events from different Hosts can interleave.

### Check readiness, not just command success

Use a read-authorized controller, not a Deploy token. This single-Host check fails for an absent, stopped or degraded Service, or a different Release:

```sh
basedef --json --host api status api |
  jq -e '
  .ok and any(.results[];
    .event == "status" and .host == "api" and .service == "api" and
    .state == "healthy" and .ready == .replicas and .release == "v42")'
```

Check **each** expected Host for a multi-Host rollout. For people, interactive output uses color, spinners and counters that advance on completed Host operations. Redirected streams, `CI`, `NO_COLOR` and `TERM=dumb` turn off basedef styling. Plain Status output for a two-replica API looks like this:

```text
[api] Host api online; Base inference-prod
[api] api healthy 2/2 Release v42
```

The prefix identifies the responding Host. `degraded 1/2`, `stopped 0/2` and `api not deployed` can all accompany a successful **query**. A Deploy error can occur after traffic changed. Check the current image ID, expected version and application response; use [audit and recovery](recovery.md) when results disagree.

With `boot.limit: 1`, two selected Hosts receive Deploy, rollback, lifecycle or Apply operations in separate batches. `boot.wait` delays subsequent batches. Other requests, including `exec` and `build pull`, can contact all matching Hosts concurrently. Always select a single Host for a one-off command with side effects.

The binary also has hidden container entry points: `agent` (control and orchestration), `internal-switchboard` (Wire DNS, TCP forwarding and peer connections), `internal-rpc` (private Docker exec bridge), `internal-upgrade` (temporary Host-local upgrade helper) and `deadbolt-join` (sidecar pairing). They are not operator commands or a stable scripting API. Use `host upgrade` for agent updates.
