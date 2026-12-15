# basedef documentation

[basedef v0.4.0](https://github.com/kush-js/basedef/releases/tag/v0.4.0) deploys Docker services across Linux hosts and connects them by name on a private Wire. Start with the [private nginx demo](examples.md#run-a-private-web-server) or [upgrade existing Hosts](getting-started.md#change-or-upgrade).

Use `basedef --version` and `basedef <command> --help` to check your installed CLI. The [original design](../DESIGN.md) also discusses proposals that aren't commands.

## Start here

1. [Install basedef](getting-started.md) and check the target Engine. If you just want to try it, [run nginx privately](examples.md#run-a-private-web-server) without building an image.
2. [Make your first Deploy](first-deploy.md). Build two versions locally, reject an unhealthy candidate and roll back. No domain or registry account required.
3. [Connect three Hosts](multi-host.md). Use public images to pass an HTTP request through two agents and authenticate to Redis. Then prove that a caller on the wrong Wire is denied.
4. [Deploy your own application](project.md) or [move from Kamal](kamal.md). Separate the initial setup from the commands you'll run on a normal release day.

Choose [independent dev and production Manifests](project-layout.md), or tune [health checks and automatic rollback](health.md).

Already operating a Base? Jump to the [CLI reference](commands.md), [troubleshooting](troubleshooting.md) or [recovery procedures](recovery.md).

## Reference and guides

| Task | Guides |
| --- | --- |
| Define a Base | [Manifest fields and defaults](manifest.md) · [Hosts, Sites and SSH](hosts.md) · [Destinations, anchors and aliases](destinations.md) |
| Run different processes | [Web and worker roles](services.md) · [Redis and PostgreSQL accessories](accessories.md) · [Environment and file injection](environment.md) |
| Produce an Artifact | [Buildx and multi-platform images](builders.md) · [Push and pull credentials](registry.md) |
| Ship a Release | [Deploy and rollback](deployments.md) · [Hooks](hooks.md) · [Readiness, batching and canaries](rollout.md) |
| Connect workloads | [Callsigns, Switchboard and cross-Base contracts](networking.md) · [iroh](iroh.md) · [WireGuard](wireguard.md) · [Tailscale and Headscale](tailscale.md) |
| Publish HTTPS | [Ingress choices](ingress.md) · [Certificates and rotation](certificates.md) · [Cloudflare proxy or Tunnel](cloudflare.md) · [Dedicated load balancers](load-balancers.md) |
| Authorize operators and CI | [Control paths](control-and-ci.md) · [Controller grants and revocation](access-policy.md) · [GitHub Actions and other CI systems](ci-recipes.md) |
| Manage credentials | [Secret sources](secrets.md) · [Deadbolt and 1Password Connect](secret-providers.md) |
| Export logs | [Deploy files and application logs over OpenTelemetry](telemetry.md) · [Docker rotation](logging.md#set-a-rotation-policy) |
| Maintain running Hosts | [Operations and retirement](operations.md) · [Logs and exec](logging.md) · [Recovery](recovery.md) · [Upgrades](upgrading.md) |
| Understand or extend basedef | [Architecture](architecture.md) · [Coding-agent skill](agent-skill.md) · [Development and verification](development.md) |

## Vocabulary

| Term | Meaning |
| --- | --- |
| Base | An environment named by `base`. Use distinct names for separate environments. |
| Site | A named grouping of Hosts. Nearest routes prefer the same Site after local targets. It does not provision machines. |
| Host | A Linux machine with a Docker Engine and an enrolled basedef agent. |
| Manifest | The YAML desired state, merged with an optional destination overlay. |
| Service | A deployed application or worker. An accessory is a separately managed supporting workload. |
| Artifact | The container image, identified by repository and tag or digest. |
| Release | A version installed on a Host. The journal records the image ID, container IDs and any secret volume. |
| Deploy | Create a Release and switch traffic to the ready replicas. |
| Status | Host reachability and the readiness of deployed workloads. |
| Wire | A private DNS and TCP scope for member workloads. A Base has `default` and optional named Wires. |
| Callsign | Explicit receiving name for a Service or accessory. A TCP port is also needed for a route. |
| Switchboard | Each agent's directory of Wire names, placements and live endpoints, used for DNS and TCP routing. |

## Example project

The [application example](examples.md#connect-three-hosts) builds your own API and inference images. For a runnable exercise using prebuilt images instead, follow the [three-Host lab](multi-host.md) with [three-host.yml](examples/three-host.yml). These are separate projects.

[Base Manifest](examples/basedef.yml) · [Production overlay](examples/basedef.prod.yml)

```sh
basedef -c docs/examples/basedef.yml manifest check
basedef -c docs/examples/basedef.yml -d prod manifest check
```

These commands only validate configuration. The example uses reserved domains, sample image paths and secret references. Substitute your own before provisioning. The overlay changes the Base name, Host addresses and Redis volume explicitly; `-d` alone does not isolate environments.

[Back to the repository](../README.md)
