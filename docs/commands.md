# basedef CLI reference

[Docs](README.md) · [Manifest](manifest.md) · [Deployments](deployments.md) · [Access scopes](control-and-ci.md)

```text
basedef [GLOBAL OPTIONS] COMMAND [SUBCOMMAND] [ARGUMENTS] [OPTIONS]
```

`<name>` is required. `[name]` is optional. Use the **Manifest key** for a workload, not its public domain, Callsign or image name. Omit a workload only when you intend to select all applicable workloads. `basedef help`, `basedef help service exec` and `basedef service exec --help` describe the installed command tree.

## Global options

| Option | Meaning |
| --- | --- |
| `-c, --manifest PATH` | YAML file, default `basedef.yml`. Doesn't change the working directory. |
| `-d, --destination NAME` | Merge the sibling overlay, e.g. `basedef.prod.yml`. The overlay must exist. |
| `--host NAME[,NAME…]` | Restrict to named Hosts. May be repeated. Unknown names fail. |
| `--site NAME` | Select Hosts assigned to this Site. |
| `--tag NAME` | Select Hosts carrying this tag. **Not** an image tag. |
| `-h, --help` | Show help for the current command. |
| `-V, --version` | At the top level, print the CLI version. On a build or Deploy command, `--version TAG` selects an Artifact instead. |

Host, Site and tag filters intersect. They select where a command runs; they don't edit placement or restrict the contents of an applied Manifest. Use `basedef -d prod --host edge status api`. Put flags **before** an `exec` command's executable to avoid passing them to the container.

## Project and Manifest

| Command | Effect |
| --- | --- |
| `basedef init` | Create the Manifest and parents, `.basedef/secrets` (0600), inactive hook samples and Git/Docker ignore rules. Preserve existing files; fail if the Manifest exists. See [project layout](getting-started.md#initialize-a-project). |
| `basedef manifest` | Print the normalized, merged local Manifest including public pins. Does not fetch a live Host's copy. |
| `basedef manifest check` | Validate YAML, overlays, references and configuration constraints locally. Does not verify secret values, provision resources, check DNS or pull images. |
| `basedef manifest apply` | Admin: send the entire approved Manifest and Host-specific dotenv values to selected enrolled agents. Reconcile Wire, adapters and applicable ingress. Does not create new application Releases. |
| `basedef setup [service]` | Admin: bootstrap selected Hosts, apply, boot their accessories and deploy the selected Service or all Services. Accepts Deploy flags plus repeated `--env NAME`. Not an ordinary redeploy. |

`setup api` assumes Docker already works and limits the **Service** step, not enrollment, Apply or the accessory step. For precise ordering use `host setup --yes` or `host bootstrap`, `manifest apply`, `accessory boot` and individual Deploys.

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

Build commands select **Services**. `build pull` does not activate the image. For a split pipeline use `build push` in the build job and `deploy -P` in the approved deployment job. A normal `deploy` does not bootstrap, upload configuration or reboot accessories.

| Deploy option | Meaning |
| --- | --- |
| `--version TAG` | Explicit Release tag. Without it, use a pinned prebuilt reference when skipping the build, otherwise derive from Git. `setup` does not pass a Service tag override to accessories. |
| `-P, --skip-push` | Skip **both** build and push. `setup`/`deploy` still pull. Already implicit for `redeploy`, workload `boot`/`reboot` and `build pull`. |
| `--local-image` | Skip build, push and pull for a Deploy. The image must already exist on every selected Host; requires admin. Also works on `setup`, `redeploy` and workload `boot`/`reboot`. |
| `--no-cache` | Disable build cache on a real build. No effect on commands that inherently skip builds. |

The shared argument parser rejects `-P` with `--local-image`, and `--no-cache` with either. `build dev`, `build push` and `build deliver` require a build. `build pull` always pulls. For [tag, digest and hook rules](deployments.md), see the deployment guide.

### Rollback and retention

| Command | Effect |
| --- | --- |
| `basedef rollback [version] [--service NAME]` | Create a Release from a retained image on each target Host. Omit `version` for the previous entry. Specify `--service` unless exactly one Service exists. Explicit names can also target accessories; expect downtime. |
| `basedef prune [name]` | Remove Releases beyond the approved `boot.retain` limit for the named workload or all selected Services and accessories. Removes their containers and Release secret volumes, not a registry or all Docker images. |

```sh
basedef --host edge service releases api
basedef --host edge rollback v41 --service api
basedef --host edge status api
```

Rollback uses **current settings and secrets**, not a historical Manifest or database snapshot. Check retention and compatibility on every target first.

## Workload management

The same commands exist under `service` and `accessory`. They target different maps. The `boot` and `reboot` forms accept the shared Deploy flags but always skip building; use a tagged prebuilt image. Other lifecycle commands do not take Deploy flags.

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

## Host, routing and logs

| Command | Effect |
| --- | --- |
| `basedef host setup [--yes] [--env NAME] [--replace]` | Prepare Docker, then bootstrap the agent without applying or deploying. Remote SSH targets require `--yes` for Docker installation, enabling Docker at boot and root-equivalent group access. On `local`, require an existing Engine. [Prerequisites](getting-started.md#prepare-a-remote-host). |
| `basedef host bootstrap [--env NAME] [--replace]` | Install or start the Host agent through Docker. `--env` is repeatable and takes names of exported variables. `--replace` replaces the agent and enrollment policy while keeping state. Pass all required variables again. |
| `basedef host status` | Host and local workload health on selected Hosts. |
| `basedef host logs` | Agent container output, not system logs. |
| `basedef status [name]` | Report health for a Service or accessory, or all selected workloads. Inspect the text: a successful query can report `degraded`. |
| `basedef logs <name>` | Shortcut for current workload logs across matching Hosts. |
| `basedef callsign <name> [--wire NAME]` | Compute nearest addresses locally, one per joined Wire. Use `--wire` to select one and `--host` for an exact placement. Errors without an explicit Callsign. No port means no DNS or TCP target. |
| `basedef switchboard routes` | Show active Wire names and routing targets on selected Hosts. Check application health separately. |
| `basedef ingress sync` | Reconcile the installed proxy, routes, certificates and optional tunnel on ingress Hosts. |
| `basedef ingress logs [--tunnel]` | Active proxy logs, or connector logs with `--tunnel`. |
| `basedef audit` | Print the selected Hosts' local audit journals. |

For an accessory `redis` with `callsign: cache`, `port: 6379`, `hosts: [data]` and `wires: [default, asia]`:

```sh
basedef callsign redis                           # cache.wire:6379 and cache.asia.wire:6379
basedef callsign redis --wire asia               # cache.asia.wire:6379
basedef --host data callsign redis --wire asia   # cache.data.asia.wire:6379
basedef --host edge switchboard routes           # inspect the caller's agent
```

Here `--host data` selects the **receiver** for `callsign`; it doesn't test the connection from `data`. Check from a [caller on the same Wire](networking.md#addressing-and-traffic). To change the agent's Docker binding for Host Tailscale, use `host bootstrap --replace` or `host setup --yes --replace`, re-pass the required environment and then apply. See [upgrades](getting-started.md#change-or-upgrade).

### Log options

All five `logs` entry points accept the same options:

| Option | Behavior |
| --- | --- |
| `-f, --follow` | Stream until interrupted or disconnected; reconnect after a replica change. |
| `-n, --lines N` | Tail N lines per container; default `100`. |
| `-t, --timestamps` | Request Docker timestamps. |
| `--since SECONDS` | Unix epoch seconds, not a duration like `10m`. |
| `--grep TEXT` | Case-sensitive substring filter on returned lines. Not a regular expression. |

```sh
basedef --host edge logs api -f -n 30 -t --grep timeout
basedef --site cloud host logs --since 1767225600
basedef --host data accessory exec redis redis-cli ping
```

## Authorization, credentials and locks

| Command | Effect |
| --- | --- |
| `basedef auth id` | Print the local public controller ID; creates a private key on first use. No Manifest required. |
| `basedef auth token [--service NAME] [--ttl SECONDS]` | Mint a signed Deploy token locally. TTL 1–3600, default 600. Omit the Service only for Base-wide Deploy access. **Stdout is a secret**. |
| `basedef secrets init <vault>` | Run local `deadbolt init` for an explicitly configured Deadbolt vault. Not needed for dotenv or 1Password. |
| `basedef secrets pair-host` | Pair a Deadbolt device. Select exactly one Host, for example `--host edge`. Supply the code on stdin. |
| `basedef secrets status` | Report Deadbolt state or the installed Host's reference count, never values. |
| `basedef secrets check` | Admin: resolve installed Host references without printing values. Can contact external providers. |
| `basedef registry login` | Log the local builder in using the configured `env://` or `dotenv://` password over stdin. |
| `basedef registry logout` | Log the local Docker client out of the configured registry. |
| `basedef lock status` | Show the persistent mutation lock on each selected Host. |
| `basedef lock acquire` | Block new administrative changes and Deploys on the selected Hosts. Not a global transaction. |
| `basedef lock release` | Remove the mutation lock. Check why it is held before releasing. |

For the permission matrix and `BASEDEF_DEPLOY_TOKEN` / `BASEDEF_GITHUB_AUDIENCE`, see [access and CI](control-and-ci.md). For `BASEDEF_AGENT_BINARY`, see [bootstrap](getting-started.md). For `BASEDEF_BASE`, `BASEDEF_SERVICE` and `BASEDEF_RELEASE`, see [hooks](deployments.md#hooks).

## Aliases

Built in: `details` → `status`, `app` → `service`, `proxy` → `ingress`. Under either `service` or `accessory`, `details` → `status` and `containers` / `artifacts` → `releases`. Those aliases show Release history, not all Docker resources.

```yaml
aliases:
  tail-api: [logs, api, --follow, --lines, "50"]
  gpu-status: [status, inference, --tag, compute]
```

For example, `basedef --host edge tail-api --grep timeout` selects the same Host and options as the expanded command. Arguments are a YAML list of strings, not a shell command. Quote numbers. Use a built-in command in the expansion, not another alias. Review aliases and hooks before running them in a privileged environment.

`basedef -c app.yml -d prod tail-api` and `basedef tail-api -c app.yml -d prod` both look up `tail-api` in the merged production Manifest, including an alias defined only in `app.prod.yml`. For an `exec` alias, put selectors before the alias name: arguments after the executable (for example `psql -c 'select 1'`) belong to the program in the container.

## Automation and internal entry points

Command failures return a nonzero exit code. Failed batches do not undo Hosts that already succeeded. There is no general dry-run, `--json` output flag, interactive shell, whole-Base `remove` or universal `--force` option. Use `manifest check` for structural validation and inspect actual Status before acting on failures.

The binary also has hidden container entry points: `agent` (including DNS and TCP forwarding), `internal-rpc` (private Docker exec bridge) and `deadbolt-join` (sidecar pairing). They are not operator commands or a stable scripting API. Let basedef start them.
