# Getting started

[Docs](README.md) · [Commands](commands.md) · [Manifest](manifest.md)

## Install basedef

On Linux x86-64 or ARM64, use `curl`, `gzip`, `sha256sum` and `mktemp`. The [installer](../install.sh) writes only the `basedef` executable to `$HOME/.local/bin`. It doesn't need root, modify shell profiles or install background services.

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

The script downloads the static binary for your architecture from the [latest stable GitHub Release](https://github.com/kush-js/basedef/releases/latest). To pin a particular release, pass the tag to the installer:

```sh
curl -fsSL https://basedef.sh/install.sh | BASEDEF_VERSION=v0.1.0 sh
```

The installer checks the compressed archive's SHA-256 and the binary's reported version before replacing an existing installation. The checksum comes from the same release, so it detects corruption, not a compromised publisher. You can also build from source below.

## What goes where

| Machine | Requirements |
| --- | --- |
| Operator | Linux, `basedef`, Docker CLI for bootstrap, SSH client for remote Docker. Git for inferred Release tags. Docker Buildx only if building. |
| Target Host | Linux and Docker Engine API 1.44+ at `/var/run/docker.sock`. `host setup` can install Docker over SSH on a fresh Debian or Ubuntu machine. |
| Deploy-only CI | `basedef`, the checked-out Manifest and public pins, network access and a scoped token or OIDC. No Docker client or SSH key for an iroh `deploy -P` with an explicit version. |

Docker Engine and containerd are host services. The basedef agent, Switchboard, workloads, proxies, `cloudflared` and managed Wire and secret helpers run **inside containers**. No basedef binary or systemd unit is installed on the target filesystem. If you select host Tailscale, you supply an existing host `tailscaled`; choose container Tailscale to avoid that dependency. A Host name refers to one Engine within a Base. Don't model multiple Hosts against the same Engine. Neither Compose nor Swarm is required.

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

By default bootstrap imports the running executable. A native dynamic Linux build can bundle its loader and libraries using `ldd`. For a different target architecture, build a **static Linux** binary with the matching target and C cross-toolchain. Set `BASEDEF_AGENT_BINARY` to that binary's path on the operator. Bootstrap one architecture group at a time. A foreign binary is not cross-compiled by `basedef`.

## Initialize a project

Run `basedef init` from your application repository. It never replaces an existing Manifest. With `basedef -c config/deploy.yml init`, it also creates missing parent directories. Only the Manifest moves; other files are relative to the working directory.

| File | What to do |
| --- | --- |
| `basedef.yml` | Edit the example Base, SSH address, Artifact, port and readiness path. Keep your application's own Dockerfile. |
| `.basedef/secrets` | Optional commented dotenv template, created with mode `0600`. Existing secrets are preserved. |
| `.basedef/hooks/*.sample` | Examples for `pre-build`, `pre-deploy` and `post-deploy`. Review before removing the `.sample` suffix to activate a [hook](deployments.md#hooks). |
| `.gitignore`, `.dockerignore` | Append missing exclusions for `.env`, `.env.*`, `.basedef/secrets*`, `*.key` and `*.token`. Public Host pins remain trackable. Review any custom secret files, nested build contexts and already tracked files separately. |

## Prepare a remote Host

Set the generated `hosts.dev.address` to a trusted SSH destination such as `deploy@server.example.org`, an SSH config alias or `ssh://deploy@server.example.org:2222`. Verify the SSH host fingerprint independently and establish known-host trust before running setup. The operator needs the Docker CLI but not a local daemon to provision a remote Engine.

**Only approve trusted administrators.** `--yes` authorizes package installation and adding the SSH user to the root-equivalent `docker` group when necessary. Use root or an account with non-interactive sudo for that step. Limit the targets with `--host`, `--site` or `--tag`. Omitting selectors targets all Manifest Hosts.

```sh
basedef manifest check
basedef --host dev host setup --yes
```

On supported Debian and Ubuntu versions with systemd, this uses Docker's signed apt repository, installs Engine, CLI and containerd and enables Docker. A working Engine is reused. The command does not remove conflicting packages, upgrade a working Engine, configure SSH, apply the Manifest or deploy the app. On other Linux distributions, install a compatible Engine first. `address: local` only uses an existing Engine selected by the Docker CLI, never a local package manager.

Already have access to Docker? `basedef --host dev host bootstrap` skips package and group setup. Both paths create or start `bd-<base>-agent` and save public pins. Repeating setup reuses the agent unless you explicitly request `--replace`. After changing group membership, close any cached SSH master connection if it still has the old permissions.

## First deployment

For a real deployment without a registry account, follow the [private local demo](examples.md#run-a-private-web-server). For a project of your own:

1. Initialize your project as described above.
2. Choose a unique `base`. Replace `hosts.dev.address` with `deploy@server.example.org` or a trusted SSH alias. Keep SSH off the public network where possible. Verify the Docker context and SSH identity before granting Docker access.
3. Set `artifact` to a repository your builder can push to **and** your Hosts can pull from. Have the app bind its container interface, not just loopback. For HTTP readiness, use an unauthenticated path returning 2xx. Omit `ingress` until DNS and access are ready.
4. Run `basedef manifest check`. Check placement and filenames locally with `basedef manifest`. This does not connect, read the operator's dotenv values, issue certificates or test the image.
5. On fresh remote Hosts, prepare Docker with `host setup --yes` first. Then run `basedef setup api` for a Dockerfile build or `basedef setup api -P --version v42` for a tag already in the registry. Do not run both. Top-level `setup` assumes Docker is available and also boots selected accessories. Use the staged sequence below for dependency ordering or Deadbolt pairing.
6. Verify `basedef status api`, `basedef service releases api` and `basedef switchboard routes`. Check a real request from a client, not just the process state.

### Staged enrollment for multiple Hosts

Start with the [example Manifest](examples/basedef.yml). Adapt paths and credentials, including the referenced `SESSION_KEY` in `.basedef/secrets`. Run from the project root, with the same `-c` and `-d` options on each command if applicable.

```sh
basedef manifest check
basedef host bootstrap
basedef manifest apply
basedef secrets check
basedef accessory boot redis
basedef deploy inference
basedef status inference
basedef deploy api
basedef status
basedef switchboard routes
```

`host bootstrap` creates `bd-<base>-agent`, its private state volume and the Base bridge. It writes the two **public** identities for each Host to `.basedef/<base>.pins.yml`. Review and commit the pins with the Manifest so other operators and CI can authenticate the same machines. Keep `$HOME/.basedef/controller.key` private and backed up. Add `.basedef/secrets*`, `.env` and any custom secret file to both `.gitignore` and `.dockerignore` before building.

Enroll all Hosts before applying a multi-Host Wire. `manifest apply` installs the complete approved configuration on selected Hosts and reconciles infrastructure. It does not start a new application Release. For explicit vault references, [pair or provision the adapter](secrets.md) before deploying workloads that depend on it.

## Change or upgrade

| Change | Action |
| --- | --- |
| Application code only | `basedef deploy api` or pull an explicit prebuilt version with `-P`. |
| Manifest runtime settings or dotenv values | `basedef manifest apply`, then deploy affected Services and reboot affected accessories. |
| Proxy routes or Wire placement | Apply on all affected agents, not just the backend. Verify actual paths. |
| Agent version, control policy or agent environment | `basedef --host edge host bootstrap --replace`, including **all** required `--env NAME` options again. |

Replacement interrupts agent-managed traffic. Preserve the state volume and verify the returned pins. A new bootstrap operator becomes an admin; include other intended controllers in the enrollment policy. Never replace the agent just to restart an application. See [access](control-and-ci.md) and [operations](operations.md) before changing a production Host.

## Clean up the local demo

These commands are **only** for the exact `base: demo`, `web`, `dev` configuration in the README. Confirm the Docker context and inspect the resources first. `service remove` permanently removes the Service's local Release history. The remaining commands remove the demo's agent and private network; deleting the state volume destroys its enrollment identity.

```sh
docker context show
docker ps -a --filter label=basedef.base=demo
basedef --host dev service remove web --yes
docker stop bd-demo-agent
docker rm bd-demo-agent
docker rm -f bd-demo-call-web
docker network rm bd-demo
docker volume rm bd-demo-state
docker image rm basedef-agent:demo
```

Archive or remove the **demo's** pins after intentionally retiring the Host. Do not delete pins to bypass a mismatch. Do not delete your shared controller key. For production, [retire workloads deliberately](operations.md#move-or-retire-a-workload) and back up persistent data separately.
