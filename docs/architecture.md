# Architecture and trust boundaries

[Docs](README.md) · [Manifest](manifest.md) · [Access](control-and-ci.md)

`basedef` has two roles. The operator CLI runs builds and coordinates batches. The same executable runs inside an agent container on each Host, talks to Docker Engine over its Unix socket, and maintains local routes. There is no separate scheduler or central database. If a Host goes away, basedef does not automatically provision a replacement or move its workloads.

```mermaid
flowchart TB
  M[Manifest and public pins] --> CLI[Operator CLI or CI]
  CLI -->|Buildx push| REG[Image registry]
  subgraph H1[Host: edge]
    D1[Docker Engine] <-->|Unix socket| A1[Agent and Switchboard]
    T[Optional cloudflared] -->|loopback| P[Caddy or HAProxy]
    A1 -.->|configure| P
    P --> API[API replicas]
    API -->|inference.wire:8000| F[Callsign forwarder]
    F --> A1
    K1[Optional secret sources] --> A1
  end
  subgraph H2[Host: compute]
    A2[Agent and Switchboard] <-->|Unix socket| D2[Docker Engine]
    A2 --> INF[Inference replicas]
    K2[Optional secret sources] --> A2
  end
  CLI -->|enroll| D1
  CLI <-->|control| A1
  CLI <-->|control| A2
  U[HTTPS clients] -->|direct or Cloudflare proxy| P
  U --> CF[Cloudflare edge]
  CF <-->|outbound tunnel| T
  D1 -->|pull| REG
  D2 -->|pull| REG
  A1 <-->|Wire: pinned peer streams| A2
```

The two public paths are alternatives. With no `ingress`, the proxy and connector are absent. The agent is not a public API endpoint.

## Four separate decisions

1. **Placement:** the Manifest names Hosts for each Service and accessory. Sites and tags filter operator actions. They do not alter connectivity or confer access.
2. **Control:** how an operator reaches an agent. Direct Docker access is administrative. Remote iroh verifies a pinned endpoint and controller proof, Deploy token or GitHub OIDC grant. [Control and CI](control-and-ci.md)
3. **Wire:** how containers reach peers by Callsign. Each Host gets a Docker bridge, local forwarders for port-bearing workloads and a Switchboard based on the applied Manifest. Each remote peer has a Wire identity distinct from its control identity. [Networking](networking.md)
4. **Ingress:** which HTTP hostnames are public, where TLS terminates, and whether the proxy publishes TCP 443. Only named Services become public. [Ingress](ingress.md)

## What runs on the Host

`host setup` runs a one-time shell script over the existing SSH connection. For fresh supported machines this installs Docker Engine and containerd, not a basedef OS package or service. Enrollment imports the Linux binary into a Docker image. The agent container uses the Docker socket and a named volume. Restart policy `unless-stopped` lets Docker restore the agent after a reboot.

The proxy, Tunnel connector, forwarding helpers and managed adapters are containers. Selecting **host** Tailscale explicitly reuses your existing host installation; it isn't installed by basedef. The **container** mode avoids that dependency. Docker controls the lifetime of all basedef components even when a container shares a network namespace.

Inspect the target Engine (replace `demo` with your Base name):

```sh
docker ps --filter label=basedef.base=demo
docker inspect -f '{{.Config.Cmd}} {{.HostConfig.RestartPolicy.Name}}' bd-demo-agent
```

## What the agent retains

| Resource | Owner and recovery implications |
| --- | --- |
| `basedef.yml`, destination overlays | Application repository. These are desired state, not the live Release history. |
| `.basedef/<base>.pins.yml` | Public Host control and Wire keys. Review identity changes like SSH host-key changes. |
| `$HOME/.basedef/controller.key` | Private operator identity. Never share or commit it. |
| `bd-<base>-state` | Private agent volume mounted at `/state`. Includes enrollment policy, Host keys, approved Manifest, optional plaintext dotenv snapshot, Release journals, locks, audit, agent ACME state and optional Deadbolt unlock key. |
| Service and accessory containers | Labeled by Base, Host, component, workload, Callsign and Release. Stopped retained containers keep image IDs available for rollback. |
| Application volumes and binds | Defined by the operator. The same name on two Hosts is **not** replicated storage. |
| Per-Release secret volumes | Read-only in workloads; removed when that Release is discarded. |
| Optional companion volumes | Direct Caddy ACME storage (separate production/staging), Tailscale node state and Deadbolt vault state. |

At startup the agent restores local routes before processing control requests. It periodically probes current Releases and refreshes infrastructure. A CLI disconnect does not cancel an accepted remote rollout. Use [Status and audit](operations.md) before retrying. A lock is per Host, not a transaction spanning the entire Base.

## Security checklist

- Treat the agent, Docker socket, enrollment account and anyone with administrative Docker access as Host administrators. Never publish the Engine socket or mount it in an application. Review mounts, images, aliases, build context and executable hooks before trusting a Manifest.
- Use separate Bases, credentials and volumes for different trust domains. A Base is not a tenant isolation boundary against a Host administrator. Callsigns are routing names, not authorization policies. Authenticate databases and internal APIs even on an encrypted Wire.
- Limit controller grants, protect the registry and require approval on production CI environments. Someone who can choose running code may read all secrets available to that code.
- Keep real secrets out of Git, build contexts, `env.clear`, logs and command-line arguments. Protect private volumes and backups. Revoke compromised credentials at their issuer; deleting a container cannot revoke a leaked token.
- Decide inbound firewall rules separately for IPv4 and IPv6. Review Docker-published ports and cloud security groups. basedef does not close unrelated listeners or manage your firewall.

For source boundaries and the difference between local tests and provider verification, see [development](development.md).
