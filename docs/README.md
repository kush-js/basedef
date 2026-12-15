# basedef documentation

[basedef v0.2.1](https://github.com/kush-js/basedef/releases/tag/v0.2.1) deploys Docker services across Linux hosts and connects them by name on a private Wire. Start with the [private nginx demo](examples.md#run-a-private-web-server) or [upgrade existing Hosts](getting-started.md#change-or-upgrade).

Use `basedef --version` and `basedef <command> --help` to check your installed CLI. The [original design](../DESIGN.md) also discusses proposals that aren't commands.

## Start here

1. [Install and enroll](getting-started.md) — local demo, remote access, identity pins and upgrades.
2. [Write a Manifest](manifest.md) — fields, defaults, overlays, selectors and validation.
3. [Ship a Release](deployments.md) — builds, registries, hooks, health checks and rollback.
4. [Operate a Base](operations.md) — Status, logs, execution, maintenance, placement and backups.

## Reference and guides

| Topic | What it covers |
| --- | --- |
| [CLI](commands.md) | All public commands, aliases, arguments, flags and exit behavior |
| [Architecture](architecture.md) | Control and traffic paths, permissions, persistence and failure boundaries |
| [Wire](networking.md) | Callsigns, named Wires, cross-Base peers, Switchboard, iroh, WireGuard, Tailscale and Headscale |
| [Ingress](ingress.md) | Direct HTTPS, Cloudflare DNS-01 and Full (strict), custom certificates, Tunnel and dedicated load balancers |
| [Secrets](secrets.md) | Host vs operator resolution, rotation and provider setup |
| [Control and CI](control-and-ci.md) | Enrollment policy, scopes, tokens and GitHub Actions OIDC |
| [Troubleshooting](troubleshooting.md) | Failure symptoms, non-destructive checks and recovery |
| [Development](development.md) | Build, test suites and where to change behavior |
| [Agent skill](agent-skill.md) | Install, test, update and distribute the skill through GitHub and skills.sh |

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

[Run a local demo and explore a three-Host deployment](examples.md).

[Base Manifest](examples/basedef.yml) · [Production overlay](examples/basedef.prod.yml)

```sh
basedef -c docs/examples/basedef.yml manifest check
basedef -c docs/examples/basedef.yml -d prod manifest check
```

These commands only validate configuration. The example uses reserved domains, sample image paths and secret references. Substitute your own before provisioning. The overlay changes the Base name, Host addresses and Redis volume explicitly; `-d` alone does not isolate environments.

[Back to the repository](../README.md)
