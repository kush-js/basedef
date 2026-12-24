# basedef documentation

[basedef v0.15.0](https://github.com/kush-js/basedef/releases/tag/v0.15.0) runs on Linux, macOS and Windows. It deploys Docker services across Linux hosts and connects them by name on a private Wire. Start with the [private nginx demo](examples.md#run-a-private-web-server) or [upgrade an existing installation](getting-started.md#change-or-upgrade).

**New in v0.15.0:** [Opt into experimental Alderson inspection](ingress.md#experimental-alderson) with Caddy or HAProxy. Start in `shadow` mode. [Update the agent and Switchboard](upgrading.md#from-v014x-to-v0150) before applying a Manifest that enables it on an existing Base.

**Since v0.14.0:** [Use your own iroh relays](iroh.md#use-your-own-relays) for control, Switchboard traffic and laptop joins without public endpoint discovery or relay fallback. Existing Wires keep their behavior unless you opt in.

**On v0.13.1 and later:**

- [Join a Wire from your laptop](wire-join.md). Use the same connection strings as your Services. Choose a foreground session or `--persist` for automatic reconnection. [Prepare an existing gateway](upgrading.md#from-v012x-to-v0131) before joining.
- [Update your local CLI](upgrading.md#update-the-local-cli) with `basedef upgrade`. Use `--check` to preview without installing.

Use the [CLI quick reference](quick-reference.md) to choose a command. For the exact syntax in your version, use `basedef --version` and `basedef <command> --help`. The [original design](../DESIGN.md) also discusses proposals that aren't commands.

**Coming from v0.6.x?** `deploy` now applies the Manifest on selected Hosts before rolling out Services. [Review the change](upgrading.md#from-v06x-to-v070) before running existing scripts. Use `--skip-apply` for an image-only rollout.

## Start here

New to basedef? [Key concepts](key-concepts.md) follows an API, an inference server and Redis across three Hosts. See [what belongs in a Base](key-concepts.md#bases-hosts-and-sites), [how Wires and Callsigns work](key-concepts.md#wires-and-callsigns) and [how Switchboard routes a connection](key-concepts.md#switchboard-and-routes).

1. [Install basedef](getting-started.md) and check the target Engine. If you just want to try it, [run nginx privately](examples.md#run-a-private-web-server) without building an image.
2. [Make your first Deploy](first-deploy.md). Build two versions locally, reject an unhealthy candidate and roll back. No domain or registry account required.
3. [Deploy multiple applications](multiple-apps.md). Put an API and inference server on one Wire and update either Service without restarting the other.
4. [Connect three Hosts](multi-host.md). Use public images to pass an HTTP request through two agents and authenticate to Redis. Then prove that a caller on the wrong Wire is denied.
5. [Deploy your own application](project.md) or [move from Kamal](kamal.md). Separate the initial setup from the commands you'll run on a normal release day.

Choose [independent dev and production Manifests](project-layout.md), or tune [health checks and automatic rollback](health.md).

Already operating a Base? Jump to the [CLI reference](commands.md), [troubleshooting](troubleshooting.md) or [recovery procedures](recovery.md).

## Reference and guides

| Task | Guides |
| --- | --- |
| Define a Base | [Manifest fields and defaults](manifest.md) · [Hosts, Sites and SSH](hosts.md) · [Destinations, anchors and aliases](destinations.md) |
| Run different processes | [Web and worker roles](services.md) · [Redis and PostgreSQL accessories](accessories.md) · [Environment and file injection](environment.md) |
| Produce an Artifact | [Buildx and multi-platform images](builders.md) · [Push and pull credentials](registry.md) |
| Ship a Release | [Deploy and rollback](deployments.md) · [Hooks](hooks.md) · [Readiness, batching and canaries](rollout.md) |
| Connect from a laptop | [Temporary and persistent Wire sessions](wire-join.md) · [Developer grants](wire-join.md#give-a-developer-access) |
| Connect workloads | [Callsigns and Switchboard](networking.md) · [iroh](iroh.md) · [Private iroh relays](iroh.md#use-your-own-relays) · [WireGuard](wireguard.md) · [Tailscale and Headscale](tailscale.md) |
| Publish HTTPS | [Ingress choices](ingress.md) · [Certificates and rotation](certificates.md) · [Cloudflare proxy or Tunnel](cloudflare.md) · [Dedicated load balancers](load-balancers.md) · [Automatic DNS](cloudflare.md#manage-public-dns-automatically) |
| Bootstrap private SSH access | [Existing SSH server](opkssh.md#existing-server) · [New VPS with cloud-init](opkssh.md#new-vps-with-cloud-init) · [Developer login](opkssh.md#developer-login) |
| Authorize operators and CI | [Control paths](control-and-ci.md) · [Controller grants and revocation](access-policy.md) · [GitHub Actions and other CI systems](ci-recipes.md) |
| Manage credentials | [Secret sources](secrets.md) · [Set up Deadbolt](deadbolt.md) · [1Password Connect](secret-providers.md#use-1password-connect-instead) |
| Export logs | [Deploy files and application logs over OpenTelemetry](telemetry.md) · [Docker rotation](logging.md#set-a-rotation-policy) |
| Maintain running Hosts | [Operations and retirement](operations.md) · [Logs and exec](logging.md) · [Recovery](recovery.md) · [Upgrades](upgrading.md) |
| Understand or extend basedef | [Architecture](architecture.md) · [Coding-agent skill](agent-skill.md) · [Development and verification](development.md) |

## Example project

The [application example](examples.md#connect-three-hosts) builds your own API and inference images. For a runnable exercise using prebuilt images instead, follow the [three-Host lab](multi-host.md) with [three-host.yml](examples/three-host.yml). These are separate projects.

[Base Manifest](examples/basedef.yml) · [Production overlay](examples/basedef.prod.yml)

```sh
basedef -c docs/examples/basedef.yml manifest check
basedef -c docs/examples/basedef.yml -d prod manifest check
```

These commands only validate configuration. The example uses reserved domains, sample image paths and secret references. Substitute your own before provisioning. The overlay changes the Base name, Host addresses and Redis volume explicitly; `-d` alone does not isolate environments.

[Back to the repository](../README.md)
