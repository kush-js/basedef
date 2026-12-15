<p align="center">
  <a href="https://basedef.sh"><img src="docs/assets/basedef.png" alt="basedef" width="100%"></a>
</p>

<p align="center">
  <strong>Deploy. Network. Run.</strong>
</p>

<p align="center">
  <a href="#quickstart">Quickstart</a> ·
  <a href="https://basedef.sh/docs/">Documentation</a> ·
  <a href="https://basedef.sh/docs/commands/">CLI reference</a> ·
  <a href="docs/examples.md">Examples</a> ·
  <a href="https://github.com/kush-js/basedef/releases/latest">Latest release</a>
</p>

basedef deploys Docker services across Linux hosts and connects them by name on a private network. One YAML **Manifest** specifies where each Service runs and which routes to expose. An API on one machine can call `inference.wire:8000` on another without hardcoding IP addresses or publishing the inference port.

The same Rust binary runs as the operator CLI and as an agent **inside Docker** on each Host. No Compose, Swarm, Kubernetes or separate management server.

## Quickstart

### 1. Install the CLI

On Linux **x86-64 or ARM64**:

```sh
curl -fsSL https://basedef.sh/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
basedef --version
```

The [installer](install.sh) fetches the latest stable [GitHub Release](https://github.com/kush-js/basedef/releases/latest), verifies the archive's SHA-256 and checks the binary's version. It needs no sudo and starts no daemon. [Pin a version](docs/getting-started.md#install-basedef) or [build from source](docs/getting-started.md#build-the-cli).

**Upgrading?** Installing the CLI leaves existing Host agents untouched. Follow the [upgrade guide](docs/getting-started.md#change-or-upgrade) to update agents without losing their identities.

### 2. Run a private web server

Use an empty directory and a disposable Linux Docker Engine with API 1.44 or newer. No Dockerfile, registry account or domain is needed.

> **Check `docker context show` first.** `address: local` selects your Docker CLI's current Engine. The agent mounts its Docker socket, which grants administrative access. This demo creates persistent resources but publishes no ports.

Save this as `basedef.yml`:

```yaml
base: demo
hosts:
  dev: {address: local}
services:
  web:
    hosts: [dev]
    artifact: nginx:alpine
    callsign: web
    port: 80
    health: {path: /}
```

```sh
basedef manifest check
basedef setup web -P
basedef status web
```

`setup` enrolls the Host, applies the Manifest and deploys `web`. `-P` pulls the prebuilt nginx image instead of building and pushing one. Look for `web healthy 1/1 Release alpine`.

### 3. Call the Service by name

```sh
basedef callsign web
basedef service exec web wget -qO- http://web.wire:80/
basedef logs web --lines 10
```

You should see `web.wire:80`, the nginx welcome page and the request in the logs. The request runs **inside the private network**, so there's no new listener at `localhost:80` on your machine.

[Clean up the demo](docs/getting-started.md#clean-up-the-local-demo) before reusing the `demo` Base.

## One private network, three Hosts

The [multi-Host Manifest](docs/examples/basedef.yml) puts the API, inference Service and Redis accessory on separate machines. The API uses the same private names whether the Hosts sit in one rack or span providers.

```mermaid
flowchart LR
    api["API · edge"] -->|inference.wire:8000| inference["Inference · gpu"]
    api -->|cache.wire:6379| redis["Redis · data"]
```

- **Wire** carries private traffic over iroh (default), WireGuard or Tailscale. Use a containerized Tailscale node with Tailscale or Headscale, or reuse an existing Host node. The Deploy control channel is independent.
- **Callsigns are opt-in.** Only workloads with an explicit `callsign` and `port` receive private TCP connections. `cache.wire` tries the nearest healthy placement. `cache.data.wire` stays on the `data` Host. A caller doesn't need its own Callsign.
- **Switchboard** runs inside each Host's agent. It answers DNS and routes traffic; there is no container per name or central routing server. Inspect it with `basedef switchboard routes`.
- **Named Wires** let a workload join multiple networks, such as `asia` and `africa`. `cache.asia.wire` and `cache.africa.wire` can refer to different Services. For separate Bases, explicitly import and export Callsigns using pinned iroh peers. See [private networking](docs/networking.md).
- **Ingress** is optional. Caddy (default) and HAProxy both support Let's Encrypt and supplied certificates. Behind the Cloudflare proxy, use DNS-01 and Full (strict) on TCP 443. For no inbound application ports, use [Cloudflare Tunnel](docs/ingress.md#cloudflare-tunnel) instead.

[Walk through the example](docs/examples.md#connect-three-hosts) · [Production overlay](docs/examples/basedef.prod.yml) · [Architecture and trust boundaries](docs/architecture.md)

## Deploy your own application

Run `basedef init` in your application repository. It creates `basedef.yml`, a private secrets template, inactive hook samples and Git and Docker ignore rules. Set a unique Base name, change `hosts.dev.address` to your SSH destination, and edit the `api` image repository, port and readiness path.

Verify the SSH host key first. `host setup --yes` authorizes Docker installation on Debian or Ubuntu, enabling Docker at boot and **root-equivalent Docker access** for the SSH account. To enroll an existing Engine without changing startup settings, use `basedef --host dev host bootstrap` instead.

```sh
basedef manifest check
basedef --host dev host setup --yes
basedef manifest apply
```

Review and commit the public pins in `.basedef/<base>.pins.yml`. Keep your controller key and secrets private. Docker Engine and containerd run on the Host; basedef installs no system service of its own.

Choose a deployment path:

```sh
# Build from your Dockerfile with Buildx, push to your registry and deploy.
basedef deploy api

# Or deploy an image tag that CI already pushed.
basedef deploy api -P --version v42
```

New replicas must pass readiness checks before traffic switches. Apply Manifest changes with `basedef manifest apply` before deploying affected Services. To inspect a rollout or return to a retained Release:

```sh
basedef status api
basedef logs api --lines 50
basedef service releases api
basedef rollback v41 --service api  # only if v41 is retained
```

## Field guide

| Task | Start here |
| --- | --- |
| Set up a Host or upgrade an agent | [Getting started](docs/getting-started.md) |
| Configure a Base, Sites, Services and accessories | [Manifest reference](docs/manifest.md) · [Example files](docs/examples.md) |
| Build, deploy and roll back | [Deployments](docs/deployments.md) · [Operations](docs/operations.md) |
| Connect private Services or expose a public endpoint | [Networking](docs/networking.md) · [Ingress and TLS](docs/ingress.md) |
| Deploy from CI without storing SSH keys | [Deploy tokens and GitHub Actions OIDC](docs/control-and-ci.md) |
| Use dotenv, files, Deadbolt or 1Password Connect | [Secrets](docs/secrets.md) · No required vault |
| Look up commands or diagnose a failure | [CLI reference](docs/commands.md) · [Troubleshooting](docs/troubleshooting.md) |
| Build, test or contribute | [Development](docs/development.md) · [All documentation](docs/README.md) |

## Agent skill

Install the [basedef skill](skills/basedef/SKILL.md) in the project where your coding agent will use it:

```sh
npx skills add kush-js/basedef --skill basedef
```

Already installed? Run `npx skills update basedef` in the application project. The skill supplies instructions, not the binary or credentials. [Skill installation and validation](docs/agent-skill.md).

Try: “Review `basedef.yml` for accidental public ports and show me how to deploy the existing API image. Don't contact any Hosts.”

## License

[MIT](LICENSE)
