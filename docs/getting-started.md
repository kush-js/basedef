# Getting started

[Docs](README.md) · [Commands](commands.md) · [Manifest](manifest.md)

Start with [Key concepts](key-concepts.md) for the terminology. For an existing Base, [review the upgrade procedure](upgrading.md) first.

After installation, [build and roll back a local website](first-deploy.md), [deploy multiple applications on one Base](multiple-apps.md), [connect three Hosts using public images](multi-host.md), or [migrate from Kamal](kamal.md).

## Install basedef

Install **one binary on your workstation or CI runner**. Choose Linux, macOS or Windows on x86-64 or ARM64. The CLI does not require a local daemon for Manifest checks or iroh control. The Docker Engine that hosts your Services must run **Linux containers**, regardless of your workstation.

### Linux and macOS

The [shell installer](../install.sh) writes `basedef` to `$HOME/.local/bin`. It uses `curl`, `gzip`, `mktemp` and either `sha256sum` or macOS's `shasum`. It does not modify your shell profile. Add the PATH line to your profile if needed.

```sh
curl -fsSL https://basedef.sh/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
basedef --version
```

To inspect the script first or choose another location:

```sh
curl -fsSL https://basedef.sh/install.sh -o install.sh
less install.sh
BASEDEF_INSTALL_DIR="$HOME/bin" sh install.sh
```

The script downloads the native binary for your architecture from the [latest stable GitHub Release](https://github.com/kush-js/basedef/releases/latest). To pin a particular release, pass the tag to the installer:

```sh
curl -fsSL https://basedef.sh/install.sh | BASEDEF_VERSION=v0.15.0 sh
```

### Windows

Use Windows PowerShell 5.1 or PowerShell 7. No WSL, Bash, Rust toolchain or separate agent installation is needed. The [PowerShell installer](../install.ps1) detects the machine architecture and installs `basedef.exe` in `%LOCALAPPDATA%\basedef\bin`. The PATH change below lasts for this session. Add that directory to your **user** Path in Environment Variables for future shells.

```powershell
irm https://basedef.sh/install.ps1 | iex
$env:Path = "$env:LOCALAPPDATA\basedef\bin;$env:Path"
basedef --version
```

To inspect the script first and pin a version:

```powershell
Invoke-WebRequest https://basedef.sh/install.ps1 -OutFile install.ps1
Get-Content .\install.ps1
$env:BASEDEF_VERSION = 'v0.15.0'
.\install.ps1
Remove-Item Env:BASEDEF_VERSION
```

Use a local absolute path in `$env:BASEDEF_INSTALL_DIR` for a custom installation. Respect your organization's execution policy. The CLI uses the same arguments on all platforms, but many walkthroughs use shell syntax. In PowerShell, assign variables with `$env:NAME = 'value'`, use a backtick instead of a backslash to continue lines, and use [PowerShell hooks](hooks.md#windows-powershell) for local scripts. Commands passed through `service exec` still run inside the target container.

### Integrity and mirrors

Both installers check the compressed archive's SHA-256 and the binary's reported version before replacing an existing installation. The checksum comes from the same release, so it detects corruption, not a compromised publisher. Releases are not signed with Apple Developer ID or Windows Authenticode. Follow your device's software approval policy. You can also build from source below.

For the installers and [CLI upgrades](upgrading.md#update-the-local-cli), `BASEDEF_DOWNLOAD_BASE` accepts an HTTPS mirror or a local `file:///` URL. Preserve the release layout: `latest/download/VERSION` and `download/v0.15.0/basedef-<target>.gz` with a matching `.gz.sha256`. With `BASEDEF_VERSION` set, no `latest` file is needed. Each gzip archive contains one executable, not a directory or a second helper program. Only use a mirror you trust to supply executable code.

## What goes where

| Machine | Requirements |
| --- | --- |
| Operator | Linux, macOS or Windows, `basedef`, Docker CLI for bootstrap, SSH client for remote Docker. Git for inferred Release tags. Docker Buildx only if building. |
| Target Host | Linux and Docker Engine API 1.44+ at `/var/run/docker.sock`. `host setup` can install Docker over SSH on [a fresh Linux machine](hosts.md#bootstrap-or-setup). |
| Deploy-only CI | `basedef`, the checked-out Manifest and public pins, network access and a scoped token or OIDC. No Docker client or SSH key for an iroh `deploy -P` with an explicit version. |

Docker Engine and containerd are Host services. Each Base on a Host has **one agent and one stable Switchboard container**, both running the same basedef executable. The agent handles Deploys and health; Switchboard owns private DNS and TCP forwarding. Standard enrollment installs no basedef binary or systemd unit on the target filesystem. The separate [private SSH option](opkssh.md) installs two Host services for access outside Docker. Workloads and optional third-party tools (Caddy or HAProxy, `cloudflared`, Alderson, `wireproxy`, userspace Tailscale and Deadbolt) run in separate containers. Host Tailscale instead requires an existing Host node. A Host name refers to one Engine within a Base. Don't model multiple Hosts against the same Engine. Neither Compose nor Swarm is required.

On macOS or Windows, `address: local` can target Docker Desktop with Linux containers. `docker version --format '{{.Server.Os}}/{{.Server.Arch}}'` must show `linux/amd64` or `linux/arm64`. For a remote Host, install the Docker CLI and OpenSSH client on your workstation; use `address: deploy@server` instead. `host setup --yes` prepares the **remote Linux Host**, never the operator OS.

### Which agent runs on the Host?

Each release includes the CLI binaries and a matching multi-architecture [GHCR image](https://github.com/kush-js/basedef/pkgs/container/basedef). When creating a new agent, the CLI asks the target Docker Engine for its platform and pulls the matching tag, for example `ghcr.io/kush-js/basedef:v0.15.0`. There is no need to run the image yourself or copy the CLI to the Host. Repeating bootstrap without `--replace` reuses the existing agent.

If the pull fails, basedef falls back to its local payload. To skip GHCR entirely for the agent, use `basedef --host dev host bootstrap --offline`. Official macOS and Windows releases contain compressed imports for **both** Linux architectures and stream the matching one to Docker. Linux packages its running executable on matching Hosts. See [offline distribution](upgrading.md#without-a-registry-pull) for a different Linux architecture or a custom build. This doesn't change how applications or proxies are pulled.

## Build the CLI

From a checkout, with a current stable Rust toolchain (edition 2024), a C toolchain and Git:

```sh
git clone https://github.com/kush-js/basedef.git
cd basedef
cargo install --locked --path .
basedef --version
basedef deploy --help
```

Ensure Cargo's bin directory is on `PATH` (normally `$HOME/.cargo/bin`). To run without installing, use `cargo build --locked` and `./target/debug/basedef`. There is no need to publish the agent image to your application registry.

For a self-contained x86-64 Linux binary, install a matching musl C compiler (for example `musl-gcc` from `musl-tools`) and run:

```sh
rustup target add x86_64-unknown-linux-musl
cargo build --locked --release --target x86_64-unknown-linux-musl
./target/x86_64-unknown-linux-musl/release/basedef --version
```

On Linux, `host bootstrap --offline` packages the running executable, including the loader and libraries for a native dynamic development build. A plain macOS or Windows source build uses GHCR unless you supply a static Linux executable via `BASEDEF_AGENT_BINARY` or [build a bundled CLI](development.md#bundle-offline-bootstrap-on-desktop). The official releases already include these payloads.

## Initialize a project

See [project layout and independent environments](project-layout.md) and [how to update a Base](project.md).

Run `basedef init` from your application repository. It never replaces an existing Manifest. With `basedef -c config/deploy.yml init`, it also creates missing parent directories. Only the Manifest moves; other files are relative to the working directory.

| File | What to do |
| --- | --- |
| `basedef/basedef.yml` | Edit the example Base, SSH address, Artifact, port and readiness path. Keep your application's own Dockerfile. |
| `basedef/secrets` | Optional commented dotenv template, created with mode `0600`. Existing secrets are preserved. |
| `basedef/hooks/*.sample` | Examples for `pre-build`, `pre-deploy` and `post-deploy`. Review before removing the `.sample` suffix to activate a [hook](deployments.md#hooks). |
| `.gitignore`, `.dockerignore` | Append missing exclusions for `.env`, `.env.*`, `basedef/secrets*`, `basedef/logs/`, `*.key` and `*.token`. Public Host pins remain trackable. Review any custom secret files, nested build contexts and already tracked files separately. |

## Prepare a remote Host

See [Hosts, Sites and SSH](hosts.md) for Docker contexts, SSH aliases, nonstandard ports and targeting a subset of machines.

Want OIDC login and no public SSH listener? [Use opkssh and Pigeons](opkssh.md) over an existing trusted SSH connection, or [generate cloud-init user data](opkssh.md#new-vps-with-cloud-init) before creating the VPS. The optional access services are separate from the containerized agent. The commands below describe the default path without `--opkssh`.

Set the generated `hosts.dev.address` to a trusted SSH destination such as `deploy@server.example.org`, an SSH config alias or `ssh://deploy@server.example.org:2222`. Verify the SSH host fingerprint independently and establish known-host trust before running setup. The operator needs the Docker CLI but not a local daemon to provision a remote Engine.

**Only approve trusted administrators.** `--yes` authorizes package installation and adding the SSH user to the root-equivalent `docker` group when necessary. Use root or an account with non-interactive sudo or doas for that step. Limit the targets with `--host`, `--site` or `--tag`. Omitting selectors targets all Manifest Hosts.

```sh
basedef manifest check
basedef --host dev host setup --yes
```

On a fresh Linux Host, setup detects the package and service managers. See [package sources and prerequisites](hosts.md#bootstrap-or-setup). It reuses a working Engine. If the remote `docker.service` is active but disabled at boot, `host setup --yes` enables it without restarting it. This requires root or non-interactive sudo or doas. A listening `docker.socket` alone can leave all containers offline after reboot until someone runs a Docker command. Use `host bootstrap` instead if you manage startup yourself.

The command does not remove conflicting packages, upgrade a working Engine, configure SSH, apply the Manifest or deploy the app. For an immutable image or a package manager without suitable Docker packages, provision a compatible Engine first. `address: local` only uses an existing Engine selected by the Docker CLI, never a local package manager.

Already have access to Docker? `basedef --host dev host bootstrap` skips package and group setup. Both paths create or start `bd-<base>-agent` and `bd-<base>-switchboard` and save public pins. Repeating setup reuses the agent unless you explicitly request `--replace`. After changing group membership, close any cached SSH master connection if it still has the old permissions.

## First deployment

For a real deployment without a registry account, follow the [private local demo](examples.md#run-a-private-web-server). For a project of your own:

1. Initialize your project as described above.
2. Choose a unique `base`. Replace `hosts.dev.address` with `deploy@server.example.org` or a trusted SSH alias. Keep SSH off the public network where possible. Verify the Docker context and SSH identity before granting Docker access.
3. Set `artifact` to a repository your builder can push to **and** your Hosts can pull from. Have the app bind its container interface, not just loopback. For HTTP readiness, use an unauthenticated path returning 2xx. Omit `ingress` until DNS and access are ready.
4. Run `basedef manifest check`. Check placement and filenames locally with `basedef manifest`. This does not connect, read the operator's dotenv values, issue certificates or test the image.
5. On fresh remote Hosts, prepare Docker with `host setup --yes` first. **Using Deadbolt?** [Apply and pair before deploying](deadbolt.md) instead of running `setup api`. Otherwise, run `basedef setup api` for a Dockerfile build or `basedef setup api -P --version v42` for a tag already in the registry. Do not run both. Top-level `setup` assumes Docker is available and also boots any missing selected accessories. Use the staged sequence below for dependency ordering.
6. Verify `basedef status api`, `basedef service releases api` and `basedef switchboard routes`. Check a real request from a client, not just the process state.

### Staged enrollment for multiple Hosts

Start with the [example Manifest](examples/basedef.yml). Adapt paths and credentials, including the referenced `SESSION_KEY` in `basedef/secrets`. Run from the project root, with the same `-c` and `-d` options on each command if applicable.

```sh
basedef manifest check
basedef host bootstrap
basedef manifest apply
basedef secrets check
basedef accessory boot redis
basedef deploy inference --skip-apply
basedef status inference
basedef deploy api --skip-apply
basedef status
basedef switchboard routes
```

`host bootstrap` creates `bd-<base>-agent`, `bd-<base>-switchboard`, their private state volume, the ordinary `bd-<base>` bridge and the internal `bd-<base>-wire` bridge. Both containers have administrative Docker socket access. Switchboard also gets `NET_ADMIN` in its own network namespace for [private Wire addresses](networking.md#what-runs-on-each-host). Managed Services and accessories join both bridges when created.

Bootstrap writes the two **public** identities for each Host to `basedef/<base>.pins.yml`. Review and commit the pins with the Manifest so other operators and CI can authenticate the same machines. Keep `$HOME/.basedef/controller.key` (Windows: `%USERPROFILE%\.basedef\controller.key`) private and backed up. Add `basedef/secrets*`, `.env` and any custom secret file to both `.gitignore` and `.dockerignore` before building.

The example uses `--skip-apply` because you already applied and checked the configuration. Normally `deploy` applies it once across selected Hosts before the first Release. Enroll all Hosts before applying a multi-Host Wire. `manifest apply` installs the complete approved configuration on selected Hosts and reconciles infrastructure. It does not start a new application Release. For explicit vault references, [pair or provision the adapter](secrets.md) before deploying workloads that depend on it.

## Change or upgrade

| Change | Action |
| --- | --- |
| CLI on this computer | [Preview with `basedef upgrade --check`, then run `basedef upgrade`](upgrading.md#update-the-local-cli). On v0.13.0 or earlier, rerun the installer once. |
| Application code only | `basedef deploy api --skip-apply` to leave settings untouched. Add `-P` for a prebuilt image. |
| Manifest runtime settings or dotenv values | `basedef deploy api` applies and releases `api`. For infrastructure changes without a Release use `basedef manifest apply`. Reboot affected accessories separately. |
| Proxy routes, Callsigns, Wire membership or peer grants | Apply on all affected agents, not just the backend. Recreate callers if their configured addresses changed. Verify actual paths. |
| Agent version only | [Upgrade the existing agent](upgrading.md#upgrade-an-enrolled-host) with `basedef --host api host upgrade`. It preserves the enrolled policy and environment. |
| Control policy, agent environment or Host Tailscale address/port binding | `basedef --host api host bootstrap --replace`, including **all** required `--env NAME` options again, then apply. |

Replacement interrupts agent-managed traffic. Preserve the state volume and verify the returned pins. A new operator performing `host bootstrap --replace` becomes an admin; include other intended controllers in the enrollment policy. Never replace the agent just to restart an application. See [access](control-and-ci.md) and [operations](operations.md) before changing a production Host.

### Upgrade from v0.14.x to v0.15.0

`basedef upgrade` updates your CLI. Existing Bases can keep running without any configuration change. Before applying `ingress.alderson` on an existing Base, [update both the agent and Switchboard](upgrading.md#from-v014x-to-v0150) on every Host that will receive the Manifest.

### Upgrade from v0.13.x to v0.14.0

`basedef upgrade` updates only your local CLI. If you want to opt into private relays, follow the [Base migration procedure](upgrading.md#from-v013x-to-v0140). Existing transports don't change automatically.

### Upgrade from v0.12.x to v0.13.1

Rerun the installer once to get `basedef upgrade`. For [developer Wire sessions](wire-join.md), also [prepare the gateway Switchboard](upgrading.md#from-v012x-to-v0131). The agent-only upgrade intentionally leaves Switchboard at its existing version.

### Upgrade from v0.11.x to v0.12.0

Pause pipelines and [migrate one Host at a time](upgrading.md#from-v011x-to-v0120) with the new CLI. Older agents cannot honor automatic Deploy locks. Plan one interruption to private traffic when moving Wire out of the old combined agent. Later agent upgrades leave Switchboard running.

### Upgrade from v0.10.x to v0.11.0

Update the CLI and [regenerate unused cloud-init data](upgrading.md#from-v010x-to-v0110) before provisioning a non-Ubuntu Host. Existing profiles and agent pins remain valid.

### Upgrade from v0.9.x to v0.10.0

Update the CLI. No Host agent replacement or Manifest change is required. Use the [private SSH guide](opkssh.md) only if you want opkssh and Pigeons. [Review the access grant](upgrading.md#from-v09x-to-v0100) before enabling it.

### Upgrade from v0.8.x to v0.9.0

Update the CLI on workstations and CI runners. No Host replacement is needed for interactive progress, [local plans](deployments.md#preview-a-deploy) or [machine-readable output](commands.md#result-and-event-formats). [Check your scripts and hooks](upgrading.md#from-v08x-to-v090) before enabling unattended mode.

### Upgrade from v0.7.x to v0.8.0

No Manifest migration or Host change is required. On a new computer, follow the [operator access procedure](upgrading.md#from-v07x-to-v080) before deploying.

### Upgrade from v0.6.x to v0.7.0

The CLI now applies the complete Manifest once before `deploy`, including `-P` and `--local-image`. For a code-only release, use `basedef deploy api --skip-apply`. [Review scripts and permissions](upgrading.md#from-v06x-to-v070) before the first rollout. No agent replacement is needed for this change.

### Upgrade from v0.5.x to v0.6.0

The new image distribution and `host upgrade` command don't require configuration changes. No agent is automatically replaced. Keep using `basedef/secrets` for file-backed credentials. [Upgrade one Host at a time](upgrading.md#upgrade-an-enrolled-host).

### Upgrade from v0.4.x to v0.5.0

Public DNS management and upstream-only placement are both off by default. Keep the current Manifest during the [rolling agent upgrade](upgrading.md#from-v04x-to-v050). Review ingress permissions and actual backend health before adding either setting.

### Upgrade from v0.3.x to v0.4.0

[Deploy files and OTLP](telemetry.md) are opt-in. `output` needs only a new CLI. Upgrade all affected Host agents before sending top-level `logging` or workload `logging.otel` in a Manifest. See [upgrade order](upgrading.md).

### Upgrade from v0.2.x to v0.3.1

[Migrate project files](project-layout.md#migrate-an-existing-project) before using the new CLI. [Upgrade agents one at a time](upgrading.md) and review the default [Service recovery policy](health.md). Keep the operator key, Host identities and data volumes in place.

### Upgrade from v0.2.0 to v0.2.1

Install the new CLI for destination-aware alias lookup. To get iroh recovery improvements, replace agents one Host at a time, repeat required `--env` names, and check real traffic between replacements. For example, `basedef --host api host bootstrap --replace`. No changes to existing Wires or pins are required. For unattended startup on socket-activated Docker Hosts, review [remote setup](#prepare-a-remote-host).

Before using `wire.tailscale.login_server` for Headscale, update every affected agent, then apply the Manifest. Omit `login_server` for the standard Tailscale control server.

### Upgrade from v0.1.0 to v0.2.0

Installing the CLI doesn't update running agents or containers. Plan a maintenance window across the Base. Back up state and persistent data first. Existing connections can break; don't count on old and new routing working together.

1. Install the current v0.2 CLI using the [installer](#install-basedef). If using `BASEDEF_AGENT_BINARY`, update that binary too. Keep the existing Base name, private agent volumes and verified pins.
2. Make every intended receiver explicit. For example, give `redis` both `callsign: cache` and `port: 6379`, then point clients at `cache.wire:6379`. Update old short names and implicit workload names, including in application configuration. Include remote ingress backends. Check [Wire memberships](networking.md#join-one-or-more-wires) and run `basedef manifest check`.
3. Replace **every** agent using `basedef host bootstrap --replace` or `basedef host setup --yes --replace`. Pass **all** required `--env NAME` flags again. If values differ per Host, use separate commands with `--host`, for example `basedef --host api host bootstrap --replace --env CF_API_TOKEN`. Verify the returned identities.
4. Run `basedef manifest apply` on all Hosts. This updates the approved configuration and infrastructure, **not** the existing workload containers.
5. **Recreate all Services and accessories**, including callers without a Callsign. Use `basedef accessory reboot redis` for the example accessory, then deploy `inference` and `api` in dependency order. To reuse a prebuilt Service image, use `basedef deploy api -P --version v42` with the actual approved tag. A `restart` reuses the old container and cannot install the new network and DNS configuration.
6. Inspect `basedef status` and `basedef switchboard routes` on each Host, then test the [private addresses](networking.md#addressing-and-traffic) from their callers and any ingress from outside.

## Clean up the local demo

These commands are **only** for the exact `base: demo`, `web`, `dev` configuration in the README. Confirm the Docker context and inspect the resources first. `service remove` permanently removes the Service's local Release history. The remaining commands remove the demo's agent, Switchboard and both bridges; deleting the state volume destroys its enrollment identity.

```sh
docker context show
docker ps -a --filter label=basedef.base=demo
basedef --host dev service remove web --yes
docker stop bd-demo-agent bd-demo-switchboard
docker rm bd-demo-agent bd-demo-switchboard
docker network rm bd-demo-wire
docker network rm bd-demo
docker volume rm bd-demo-state
docker image rm basedef-agent:demo
```

Archive or remove the **demo's** pins after intentionally retiring the Host. Do not delete pins to bypass a mismatch. Do not delete your shared controller key. For production, [retire workloads deliberately](operations.md#move-or-retire-a-workload) and back up persistent data separately.
