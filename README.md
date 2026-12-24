<p align="center">
  <a href="https://basedef.sh"><img src="docs/assets/basedef.png" alt="basedef" width="100%"></a>
</p>

<p align="center">
  <strong>Deploy. Network. Run.</strong>
</p>

<p align="center">
  <a href="#quickstart">Quickstart</a> ·
  <a href="https://basedef.sh/docs/">Documentation</a> ·
  <a href="docs/key-concepts.md">Key concepts</a> ·
  <a href="docs/quick-reference.md">CLI quick reference</a> ·
  <a href="https://basedef.sh/docs/commands/">CLI reference</a> ·
  <a href="docs/examples.md">Examples</a> ·
  <a href="https://github.com/kush-js/basedef/releases/latest">Latest release</a>
</p>

basedef deploys Docker services across Linux hosts and connects them by name on a private network. One YAML **Manifest** specifies where each Service runs and which routes to expose. An API on one machine can call `inference.wire:8000` on another without hardcoding IP addresses or publishing the inference port.

**One executable per platform.** Run the CLI natively on Linux, macOS or Windows. The same Rust program runs **inside Docker** on each Linux Host. No Compose, Swarm, Kubernetes or separate management server.

## Quickstart

### 1. Install the CLI

Choose your workstation. Both **x86-64 and ARM64** are supported on all three systems.

**Linux or macOS**

```sh
curl -fsSL https://basedef.sh/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
basedef --version
```

**Windows PowerShell**

```powershell
irm https://basedef.sh/install.ps1 | iex
$env:Path = "$env:LOCALAPPDATA\basedef\bin;$env:Path"
basedef --version
```

The [shell](install.sh) and [PowerShell](install.ps1) installers fetch the latest stable [GitHub Release](https://github.com/kush-js/basedef/releases/latest), verify the archive's SHA-256 and check the binary's version. Neither needs administrator privileges nor starts a daemon. [Pin a version](docs/getting-started.md#install-basedef) or [build from source](docs/getting-started.md#build-the-cli).

The same release publishes a [multi-architecture agent](https://github.com/kush-js/basedef/pkgs/container/basedef) for Linux AMD64 and ARM64. Bootstrap pulls the tag matching your CLI, not `latest`. For a registry-free agent install, use `basedef host bootstrap --offline`. The macOS and Windows executables include both Linux architectures. No separate agent download, WSL or Linux CLI installation is required. To update an enrolled Host without changing its policy or environment, [upgrade one Host at a time](docs/upgrading.md#upgrade-an-enrolled-host) with `basedef --host api host upgrade`.

**Update the CLI:** `basedef upgrade --check` previews the target. `basedef upgrade` [updates the local executable](docs/upgrading.md#update-the-local-cli), not your Hosts. On v0.13.0 or earlier, rerun the installer once to get [v0.13.1](https://github.com/kush-js/basedef/releases/tag/v0.13.1) or later.

**[Join a Wire from a laptop](docs/wire-join.md).** Use the same private database names and ports as your containers, temporarily or across restarts. Existing Bases need a [compatible Switchboard](docs/upgrading.md#from-v012x-to-v0131) on the gateway.

**Upgrading from v0.2.x?** [Move your project files](docs/project-layout.md#migrate-an-existing-project) before using the new CLI. Installing it leaves existing Host agents untouched. Follow the [upgrade guide](docs/getting-started.md#change-or-upgrade) to update agents without losing their identities.

### 2. Run a private web server

Use an empty directory and a disposable Linux Docker Engine with API 1.44 or newer. For a local demo on Windows or macOS, use Docker Desktop in Linux container mode. No Dockerfile, registry account or domain is needed.

> **Check `docker context show` first.** `address: local` selects your Docker CLI's current Engine. The agent mounts its Docker socket, which grants administrative access. This demo creates persistent resources but publishes no ports.

Run `basedef init` and replace the generated `basedef/basedef.yml` with:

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

Next, [build a local image, fail a readiness check and roll back](https://basedef.sh/docs/first-deploy/), or [connect three Hosts](https://basedef.sh/docs/multi-host/) using only public images. Coming from Kamal? [Translate your configuration and plan the cutover](https://basedef.sh/docs/kamal/).

## One private network, three Hosts

**One Base can run multiple applications.** Give `api` and `inference` their own entries under `services` in one Manifest. They share the default Wire but have separate images and Release histories. `basedef deploy api` updates only the API. [Deploy both from one repository or separate CI pipelines](docs/multiple-apps.md).

The [multi-Host Manifest](docs/examples/basedef.yml) adds a Redis accessory and puts each workload on a separate machine. The API uses the same private names whether the Hosts sit in one rack or span providers.

```mermaid
flowchart LR
    api["Host: api"] -->|inference.wire:8000| inference["Host: inference"]
    api -->|cache.wire:6379| redis["Host: db (Redis)"]
```

- **Wire** carries private traffic over iroh (default), WireGuard or Tailscale. Use a containerized Tailscale node with Tailscale or Headscale, or reuse an existing Host node. The Deploy control channel is independent.
- **Callsigns are opt-in.** Only workloads with an explicit `callsign` and `port` receive private TCP connections. `cache.wire` tries the nearest healthy placement. `cache.db.wire` stays on the `db` Host. A caller doesn't need its own Callsign.
- **Switchboard** runs in a stable container next to the agent. It keeps private DNS and existing TCP sessions alive across agent swaps; there is no container per name or central routing server. Inspect it with `basedef switchboard routes`.
- **Named Wires** let a workload join multiple networks, such as `asia` and `africa`. `cache.asia.wire` and `cache.africa.wire` can refer to different Services. For separate Bases, explicitly import and export Callsigns using pinned iroh peers. See [private networking](docs/networking.md).
- **Ingress** is optional. Caddy (default) and HAProxy both support Let's Encrypt and supplied certificates. Behind the Cloudflare proxy, use DNS-01 and Full (strict) on TCP 443. For no inbound application ports, use [Cloudflare Tunnel](docs/ingress.md#cloudflare-tunnel) instead. Since v0.15.0, the [experimental Alderson sidecar](docs/ingress.md#experimental-alderson) can inspect request paths and metadata. It is off by default, is not an auth boundary and fails open in `enforce`.

[Walk through the example](docs/examples.md#connect-three-hosts) · [Production overlay](docs/examples/basedef.prod.yml) · [Architecture and trust boundaries](docs/architecture.md)

### One API, two private Hosts, one public listener

Put `hosts: [api-1, api-2]` on the `api` Service and set its `callsign`, `port` and HTTP health path. Set `ingress.hosts: [front]`, `proxy: haproxy` and `upstream_only: true`. One `basedef deploy api` updates both backend Hosts. The front Host runs the agent, Switchboard and HAProxy, with no application containers. It terminates TLS on TCP 443 and sends requests to healthy backends over iroh. Optional managed Alderson inspection can also run on `front` while it still runs no application containers (network `none`, no host ports, path and metadata only). [Three-Host recipe](docs/load-balancers.md#haproxy-in-upstream-only-mode) · [Download the Manifest](docs/examples/upstream.yml)

Keep Tailscale SSH for [bootstrap](docs/control-and-ci.md#bootstrap-with-tailscale-then-deploy-over-iroh). Public DNS stays manual by default. With `ingress.tls.cloudflare.manage_dns: true`, the ingress agent maintains its own A/AAAA records using the public egress IPv4 or explicit `hosts.front.public_ips`. [Review ownership and NAT limits](docs/cloudflare.md#manage-public-dns-automatically) before enabling it.

## Use a Wire from your laptop

With a [Wire grant](docs/wire-join.md#give-a-developer-access) and verified pins, run `basedef wire join` in the project. While it runs, use `redis-cli -h cache.wire -p 6379 PING` from another terminal, with the same authentication as any other client. Ctrl-C leaves. For a persistent connection:

```sh
basedef wire join --persist
basedef wire status
basedef wire leave
```

This uses iroh and machine-wide loopback mappings, and needs local administrator approval. It doesn't join a WireGuard or Tailscale network, expose your computer to inbound Wire traffic or publish the database on a Host.

## Deploy your own application

For a full production file, run `basedef --manifest basedef/basedef.prod.yml deploy api`. For a fragment merged over the default file, use `basedef -d prod deploy api` instead. [Choose one layout](docs/project-layout.md) and use the same selector for validation, Apply and Deploy.

Every new Service replica must pass readiness before cutover. By default a running replica that stays unhealthy for 60 seconds gets one restart. Set `health: {path: /health, timeout: 90, on_failure: rollback}` for [automatic Host-local rollback](docs/health.md). Put long-lived databases and caches under `accessories`: Deploys leave them alone and `setup` boots only missing ones.

Run `basedef init` in your application repository. It creates `basedef/basedef.yml`, a private secrets template, inactive hook samples and Git and Docker ignore rules. Set a unique Base name, change `hosts.dev.address` to your SSH destination, and edit the `api` image repository, port and readiness path.

Verify the SSH host key first. `host setup --yes` authorizes [Docker installation on Linux](docs/hosts.md#bootstrap-or-setup), enabling Docker at boot and **root-equivalent Docker access** for the SSH account. To enroll an existing Engine without changing startup settings, use `basedef --host dev host bootstrap` instead.

```sh
basedef manifest check
basedef --host dev host setup --yes
```

Review and commit the public pins in `basedef/<base>.pins.yml`. Keep your controller key and secrets private. Docker Engine and containerd run on the Host; the basedef agent stays in Docker.

**Optional [private SSH bootstrap](docs/opkssh.md):** `basedef --host dev host access` installs opkssh and Pigeons through a trusted existing SSH connection. For a new Linux VPS, `basedef --host dev host cloud-init` writes first-boot user data instead. Both use your own restricted OIDC provider and native OpenSSH. These opt-in Host services run independently of Docker. Add `--opkssh` to `host setup` or `host bootstrap` to enroll through the verified route.

Review the **whole** Manifest before deploying. `basedef deploy api` automatically reserves its target Hosts against overlapping Deploys. By default it runs `manifest apply` once on all selected Hosts, then releases only `api`. That first step can change networking, public routes and dotenv values. Narrow both steps with `--host`, `--site` or `--tag`. Deploy tokens and GitHub OIDC automatically use installed settings instead.

Choose a deployment path:

```sh
# Build from your Dockerfile with Buildx, push to your registry and deploy.
basedef deploy api

# Or deploy an image tag that CI already pushed.
basedef deploy api -P --version v42

# Or release only the image, keeping the configuration already on the Hosts.
basedef deploy api -P --version v42 --skip-apply
```

`-P` skips building and pushing, not Apply. Use `basedef manifest apply` alone for infrastructure-only changes. New replicas must pass readiness checks before traffic switches. To inspect a rollout or return to a retained Release:

```sh
basedef status api
basedef logs api --lines 50
basedef service releases api
basedef rollback v41 --service api  # only if v41 is retained
```

## CLI for people and agents

In a terminal, basedef shows live Host progress, elapsed time and color-coded readiness. Pipes, `CI` and `NO_COLOR` keep basedef output plain. For unattended runs, choose an output contract instead of parsing terminal text:

```sh
basedef --non-interactive manifest check
basedef --json deploy api -P --version v42 --dry-run
basedef --json --host api status api
basedef --jsonl logs api --follow --lines 20
```

`--dry-run` is local: compare `apply_hosts` (configuration changes) with `hosts` (Release targets). `--json` returns one result; `--jsonl` streams events. Both disable prompts, **not** approval checks. [Event fields, errors and readiness checks](docs/commands.md#automation-and-internal-entry-points).

## Secrets

Like Kamal, basedef reads named secrets from a dotenv file by default. Put `DATABASE_URL` in the private `basedef/secrets` file created by `basedef init`, then list it under your Service's `env.secret: [DATABASE_URL]`. With `-d prod`, use `basedef/secrets.prod` instead. Both read `basedef/secrets-common` first. **Deadbolt and 1Password are opt-in.** [How to apply and rotate secrets](docs/secrets.md).

## Logs

`basedef service logs api -f -t` follows Docker stdout and stderr across the current replicas. The terminal highlights the Host, source, timestamps and recognized levels, including for `basedef accessory logs redis`. Use `--non-interactive` for plain text. To save Deploy output locally and forward application logs without an extra container, add this to the Manifest:

```yaml
output:
  file: {path: basedef/logs/}
logging:
  otel:
    endpoint: https://logs.example.org/otlp
    headers: {Authorization: dotenv://LOGS_AUTH}
```

Use your own OTLP/HTTP endpoint and store the complete header value in `basedef/secrets`. [Upgrade the agents](docs/upgrading.md) before applying the logging settings. Use `output.otel` to also export Deploy events. See [Datadog, Grafana Cloud, Sentry and self-hosted setup](docs/telemetry.md).

## Field guide

| Task | Start here |
| --- | --- |
| Set up a Host or upgrade an agent | [SSH and Docker](docs/hosts.md) · [Upgrades](docs/upgrading.md) |
| Configure applications and data | [Manifest](docs/manifest.md) · [Destinations](docs/destinations.md) · [Workers](docs/services.md) · [Accessories](docs/accessories.md) |
| Build and deploy | [Buildx](docs/builders.md) · [Registries](docs/registry.md) · [Hooks](docs/hooks.md) · [Canaries](docs/rollout.md) |
| Connect private Services | [Callsigns](docs/networking.md) · [iroh](docs/iroh.md) · [Private iroh relays](docs/iroh.md#use-your-own-relays) · [WireGuard](docs/wireguard.md) · [Tailscale and Headscale](docs/tailscale.md) |
| Expose a public endpoint | [Certificates](docs/certificates.md) · [Cloudflare](docs/cloudflare.md) · [Load balancing](docs/load-balancers.md) |
| Deploy from CI without storing SSH keys | [Controller grants](docs/access-policy.md) · [GitHub OIDC and Deploy tokens](docs/ci-recipes.md) |
| Supply runtime credentials | [Environment and files](docs/environment.md) · [Set up Deadbolt](docs/deadbolt.md) · [1Password Connect](docs/secret-providers.md#use-1password-connect-instead) |
| Diagnose a failure or roll back | [CLI](docs/commands.md) · [Logs and exec](docs/logging.md) · [Troubleshooting](docs/troubleshooting.md) · [Recovery](docs/recovery.md) |
| Build, test or contribute | [Development](docs/development.md) · [All documentation](docs/README.md) |

## Agent skill

Install the [basedef skill](skills/basedef/SKILL.md) in the project where your coding agent will use it:

```sh
npx skills add kush-js/basedef --skill basedef
```

Already installed? Run `npx skills update basedef` in the application project. The skill supplies instructions, not the binary or credentials. [Skill installation and validation](docs/agent-skill.md).

Try: “Preview `api` at tag `v42` with `-P` and `--dry-run`. Show me which Hosts would receive configuration and which would receive the Release. Don't contact any Hosts.”

## License

[MIT](LICENSE)
