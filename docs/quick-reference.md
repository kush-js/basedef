# CLI quick reference

[Docs](README.md) · [Key concepts](key-concepts.md) · [All commands and flags](commands.md) · [Manifest fields](manifest.md)

A Host and a Service can share a name. Their position in the command tells you which is which:

```sh
basedef --host api \
  deploy api -P \
  --version api-v43
```

Read this as: apply configuration to the Host named `api`, then deploy only the Service named `api`. Pull the already published tag `api-v43`. Don't build or push an image. The Manifest must already assign that Service to the selected Host.

## Project and machines

| Term | Meaning |
| --- | --- |
| **Base** | The environment named by `base`, such as `platform-prod`. It can contain many applications and machines. There's no separate `base` command. |
| **Manifest** | The desired configuration in `basedef/basedef.yml` by default. `basedef manifest` shows the local result, not the live Host settings. |
| **Destination** | A named overlay selected by `-d`, such as `prod`. It changes the Base only if it changes `base`. |
| **Host** | One Linux machine running Docker. Its key, such as `api`, is what you pass to `--host`; `address` is how you reach it for enrollment. |
| **Site** | A group of Hosts, often a region or provider. Used for `--site` selection and nearby routing, not automatic placement. |
| **Host tag** | A label such as `compute` used by `--tag` to filter Hosts. Not an image tag or a hardware request. |
| **Agent** | The container that manages Docker, Releases and health checks for this Base on a Host. [Switchboard](key-concepts.md#switchboard-and-routes) handles private traffic separately. |
| **Controller** | An operator or automation identity authorized to send commands. The CLI runs on a laptop or CI runner. |
| **Pin** | A verified public Host identity in `basedef/<base>.pins.yml`. `endpoint` is for iroh control; `wire` is for private traffic. Neither is the controller's private key. |

## Applications and versions

| Term | Meaning |
| --- | --- |
| **Workload** | A Service or accessory. Use its Manifest key in CLI commands, not the image or DNS name. |
| **Service** | An independently deployable app or worker, such as `api` or `inference`. Each has its own placement and Release history. |
| **Accessory** | A separately managed dependency such as Redis or PostgreSQL. Ordinary Service Deploys leave it alone. Data persistence requires storage and backups. |
| **Replica** | One running copy of a Service. `replicas: 2` means two per assigned Host. |
| **Artifact** | A Docker image identified by its repository and tag or digest. A **registry** stores these images. |
| **Deploy** | The operation that creates a Release. New Service replicas must pass readiness before traffic switches. |
| **Release** | One installed version of a workload on a Host, including the actual image ID and containers. Retained Releases provide rollback targets. |
| **Status** | Host reachability and workload readiness. `api healthy 2/2 Release api-v43` means both expected replicas on that Host passed. Read the counts, not just the exit code. |
| **Hook** | An executable in `basedef/hooks/` that runs on the operator during a build or Deploy. |
| **Secret reference** | A source such as `dotenv://API_KEY`, not the value itself. See [secret sources](secrets.md) for where each value is resolved. |

## Networking

| Term | Meaning |
| --- | --- |
| **Wire** | A private DNS and TCP network within a Base. Omit workload `wires` to join `default`. A named Wire requires explicit membership. |
| **Callsign** | An explicit receiving name. `callsign: inference` plus `port: 8000` gives `inference.wire:8000` on `default`. An outbound-only caller doesn't need a Callsign. |
| **Switchboard** | The private DNS and TCP router on each Host. It prefers ready local replicas, then the same Site, then other Hosts. |
| **Transport** | How traffic travels. `wire.transport` selects iroh, WireGuard or Tailscale for application traffic. `control.transport` separately determines how the CLI reaches agents. |
| **Ingress** | Incoming HTTP traffic routed to a Service by Caddy or HAProxy, directly or via a Tunnel. A private Wire name doesn't publish a Host port. |
| **Route** | A destination for traffic. A Wire route maps a private name and port to a workload. An ingress route maps an HTTP hostname to a Service. |

`inference.wire:8000` selects a ready placement on the default Wire. `inference.inference.wire:8000` targets only Host `inference`. On a named Wire `compute`, the corresponding names are `inference.compute.wire:8000` and `inference.inference.compute.wire:8000`. [Addressing rules](networking.md#addressing-and-traffic)

## Which command do I need?

These are alternatives, not a script. Examples use the [API and inference Base](multiple-apps.md). Add the same environment selectors to every command.

| Command | Effect |
| --- | --- |
| `upgrade --check` / `upgrade` | Compare versions / [update only the local CLI](upgrading.md#update-the-local-cli). No project or Host needed. |
| `init` | Create local starter files. No Host contact. |
| `manifest check` / `manifest apply` | [Lint locally](manifest.md#validate-before-deploying) / install the complete configuration on selected agents. Deploys validate automatically. Neither Manifest command rolls out an image. |
| `host access` / `host cloud-init` | [Private SSH](opkssh.md) via an existing SSH route / generate first-boot user data for a new VPS. `--opkssh` opts Docker enrollment into this access path. |
| `host bootstrap` / `host setup --yes` | Enroll a Docker-ready machine / authorize remote Docker preparation and enrollment. Neither deploys the app. |
| `host upgrade` | Install the CLI-matched agent on enrolled Hosts, preserving policy, environment and state. Use `--offline` to package a binary without a registry pull. |
| `setup api` | Bootstrap, apply, boot missing accessories and deploy `api`. Use for initial setup, not every release. |
| `deploy api` | Apply once on selected Hosts, then build, push and release only `api`. Bare `deploy` selects **all matching Services**. |
| `redeploy api` | Create a Release from a prebuilt image, like `deploy api -P --skip-apply`. Specify a tag if needed. |
| `service releases api` | List current and retained versions by Host. |
| `rollback api-v42 --service api` | Recreate `api` from a retained image with current settings and secrets. Does not restore data. |
| `service start`, `stop`, `restart` | Operate on existing containers. Append the Service name. |
| `service boot` / `reboot` | Create a new prebuilt Release. Both differ from `restart`. |
| `accessory` | Same lifecycle verbs for dependencies. Explicit `boot` and `reboot` replace the old instance **stop-first**. |
| `status api` / `logs api -f` | Check current health / follow current Docker logs. `-n` sets lines per container, `-t` adds timestamps. |
| `service exec api …` | Run a program in the first current replica on each selected Host. |
| `callsign inference` | Compute an address from local YAML. Doesn't contact the model. |
| `wire join` / `wire status` / `wire leave` | [Connect a laptop](wire-join.md), list local sessions or disconnect. Use `--wire asia` for a named Wire. `join --persist` reconnects across restarts. |
| `switchboard routes` | Inspect the installed private directory on selected agents. Doesn't prove the backend works. |
| `switchboard logs` | Inspect private DNS and Wire forwarding logs. Add `-f` to follow. |
| `ingress logs` / `ingress sync` | Read proxy logs (or select `--tunnel` or `--alderson`; never both) / reconcile installed proxy, tunnel and sidecar settings without uploading YAML edits, including public A/AAAA records if `manage_dns` is enabled. `--alderson` needs v0.15.0 or newer and [`ingress.alderson`](ingress.md#experimental-alderson). |
| `build` / `registry` | Build, push or prefetch images / manage operator registry login. |
| `auth` / `secrets` | Manage controller credentials / inspect secret sources or [pair a Deadbolt Host](deadbolt.md). `auth token` prints a secret. |
| `audit` / `lock` | Read the Host journal / inspect or change the maintenance lock. A held lock blocks your Deploy too. |
| `prune` / `service remove` | Delete history beyond retention / delete all Releases of a Service on selected Hosts. Both can remove rollback options. |

## Selectors and aliases

- `--manifest PATH` (`-c`) reads a complete file. `--destination prod` (`-d prod`) merges a sibling overlay instead of selecting it alone. [Examples](project-layout.md)
- `--host api,inference`, `--site lab` and `--tag compute` narrow the target Hosts. Combined filters must all match. They never change placement or permissions.
- `deploy api -P --version v42 --dry-run` previews the Release targets and the separate Apply scope locally. It doesn't test Host access.
- `--json` returns a single command result. `--jsonl` streams events, including followed logs. Both imply `--non-interactive`, which by itself keeps text output. [Automation reference](commands.md#automation-and-internal-entry-points)
- `deploy --skip-apply` keeps installed settings and secrets. Deploy tokens and GitHub OIDC skip Apply automatically. A Service name alone does not narrow the Hosts receiving Apply.
- `-P` (`--skip-push`) skips build **and** push. Hosts still pull. `--local-image` skips the pull as well and requires the image on every selected Engine.
- `--version` at the top level prints the CLI version. `deploy api --version api-v43` selects an image tag.
- `app` means `service`, `proxy` means `ingress`, and `details` means `status`. Under `service` or `accessory`, `containers` and `artifacts` mean `releases`.

Use `basedef help`, `basedef deploy --help` or `basedef help service logs` for installed syntax. See the [complete CLI reference](commands.md) for parameters, access requirements and destructive operations.
