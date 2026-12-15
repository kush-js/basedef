# basedef

basedef deploys services across Linux hosts with plain Docker and connects them over a private network. One Rust binary runs both the operator CLI and a per-Host agent. You don't need Compose, Swarm, Kubernetes, or a separate management server.

```sh
basedef deploy api                     # build, push, pull, check, switch traffic
basedef deploy api -P --version v42    # use an image already in the registry
basedef rollback v41 --service api     # use a retained image on each Host
```

A YAML **Manifest** says where Services run. Containers can reach each other by stable names like `inference.wire:8000` and `redis.wire:6379`, even on different Hosts. Choose iroh, WireGuard, or Tailscale for private traffic, independently of how you deploy.

- **Ingress is optional.** Caddy by default, HAProxy on request. Both support Let's Encrypt on TCP 443, Cloudflare DNS-01, custom PEMs, or a private listener behind Cloudflare Tunnel.
- **Deploys wait for readiness.** A new Service Release has to pass checks before the old containers stop. Stateful accessories have a separate, stop-first lifecycle.
- **No default secret manager.** Select dotenv keys, agent environment variables, files, Deadbolt, or 1Password Connect.
- **CI doesn't need an SSH key.** Enroll Hosts once, then use signed Deploy tokens or GitHub Actions OIDC over iroh.

## Install

On Linux x86-64 or ARM64, install the static CLI in `$HOME/.local/bin`:

```sh
curl -fsSL https://basedef.sh/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
basedef --version
```

The [installer](install.sh) downloads the [latest stable GitHub Release](https://github.com/kush-js/basedef/releases/latest) and checks its SHA-256 digest and version. It doesn't need sudo, install Docker or start a daemon. You can also [pin a version](docs/getting-started.md#install-basedef) or [build from source](docs/getting-started.md#build-the-cli).

## Try a private deployment

Use a **disposable Linux Docker Engine** with API 1.44 or newer. Check `docker context show` first: `address: local` means the Engine selected by your Docker CLI. The agent mounts the Docker socket, which gives it administrative access to that Engine. This example creates persistent resources but publishes no ports.

In an empty project directory, save this as `basedef.yml`:

```yaml
base: demo
hosts:
  dev: {address: local}
services:
  web:
    hosts: [dev]
    artifact: nginx:alpine
    port: 80
    health: {path: /}
```

```sh
basedef manifest check
basedef setup web -P
basedef status web
basedef service exec web wget -qO- http://web.wire:80/
basedef logs web --lines 10
```

Look for `web healthy 1/1 Release alpine` and the nginx welcome page. The HTTP request runs **inside** the Docker network. `localhost:80` on your laptop is not an endpoint. See [cleanup](docs/getting-started.md#clean-up-the-local-demo) before reusing the `demo` name.

## Use a remote Host

Run `basedef init` in your project. It creates a starter Manifest, a private secrets template, inactive hook samples and Git and Docker ignore rules. Edit `basedef.yml` to specify a unique Base, `address: deploy@your-host`, the image repository and your app's port and health check.

Verify the SSH host key first. On a fresh Debian or Ubuntu Host, `--yes` authorizes Docker installation and **root-equivalent Docker access** for that SSH user. For an existing accessible Docker Engine, use `host bootstrap` instead. The agent, proxy and helpers run in containers. No basedef system service is installed.

```sh
basedef manifest check
basedef --host dev host setup --yes
basedef manifest apply
basedef deploy api
```

Run `manifest apply` again after changing runtime settings. `deploy` uses the Manifest already approved on each Host. See [getting started](docs/getting-started.md) for per-Host enrollment and the prebuilt image path.

## Documentation

[Read the field guide at basedef.sh](https://basedef.sh/docs/) · [Runnable examples](docs/examples.md)

| I want to… | Start here |
| --- | --- |
| Set up my first remote Host | [Getting started](docs/getting-started.md) |
| Find a command, flag or alias | [CLI reference](docs/commands.md) |
| Configure a Base, Services and accessories | [Manifest reference](docs/manifest.md) · [Multi-Host example](docs/examples/basedef.yml) |
| Build once, roll out, or revert | [Deployments](docs/deployments.md) · [Operations](docs/operations.md) |
| Route private and public traffic | [Wire and Switchboard](docs/networking.md) · [Ingress and TLS](docs/ingress.md) |
| Set up CI or rotate credentials | [Access and CI](docs/control-and-ci.md) · [Secrets](docs/secrets.md) |
| Diagnose a failure or contribute | [Troubleshooting](docs/troubleshooting.md) · [Development](docs/development.md) |

[All documentation](docs/README.md) · [Architecture and trust boundaries](docs/architecture.md)

## Agent skill

Install the [basedef skill](skills/basedef/SKILL.md) in the project where your coding agent will use it:

```sh
npx skills add kush-js/basedef --skill basedef
```

Try: “Review `basedef.yml` for accidental public ports and show me how to deploy the existing API image. Don't contact any Hosts.” The skill supplies instructions, not the binary or credentials. [Local installation, validation and skills.sh distribution](docs/agent-skill.md).

## License

[MIT](LICENSE)
