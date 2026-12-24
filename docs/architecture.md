# Architecture and trust boundaries

[Docs](README.md) · [Manifest](manifest.md) · [Access](control-and-ci.md)

The operator runs `basedef` on a workstation or in CI. The same executable runs in **two containers per Base on each enrolled Host**. The agent handles commands, Releases, health checks, secrets and ingress configuration. Switchboard serves private DNS and routes TCP. Keeping Switchboard running lets the agent [upgrade](upgrading.md#upgrade-an-enrolled-host) without dropping Wire connections. There is no leader, central database or container per Callsign.

Here an HTTPS request reaches the API on Host `api`. The API reads from the `redis` accessory on `db` using its Callsign, `cache`. Solid arrows trace the request and cache lookup. Dashed arrows show how the operator and agents manage the deployment, with one exception: the labeled optional Unix-socket dashed link inside Host `api` is an opt-in request-metadata check from the proxy to the experimental Alderson sidecar, not an admin channel. Arrows between iroh peers show logical connections: with [private iroh](iroh.md#use-your-own-relays) they traverse only the enrolled HTTPS relays, with no public discovery or direct path. Relay TLS trust is separate from the peer pins and grants, which still control access.

```mermaid
flowchart TD
  M[Manifest and pins] -.-> CLI[Operator CLI or CI]
  CLI -.->|Buildx push| REG[Image registries]
  subgraph H1[Host: api]
    T[Optional cloudflared] -->|loopback| P[Caddy or HAProxy]
    P -.->|Optional Unix socket| AL[Optional Alderson sidecar]
    P -->|HTTP| API[api Service]
    API -->|cache.wire:6379| B1[Switchboard]
    S1[Private state] -.-> A1[Agent]
    S1 -.-> B1
    A1 -.->|socket| D1[Docker Engine]
    B1 -.->|socket| D1
  end
  A1 -.->|Opt-in A and AAAA updates| DNS[Cloudflare DNS]
  subgraph H2[Host: db]
    S2[Private state] -.-> A2[Agent]
    S2 -.-> B2[Switchboard]
    B2 -->|TCP 6379| DB[redis accessory]
    A2 -.->|socket| D2[Docker Engine]
    B2 -.->|socket| D2
  end
  U[HTTPS client] -->|Direct TLS on 443| P
  U -->|HTTPS| CF[Cloudflare edge]
  CF -->|Proxied TLS on 443| P
  CF -->|Encrypted Tunnel| T
  CLI -.->|Deploy and Status| A1
  CLI -.->|Boot and Status| A2
  Dev[Joined laptop] -->|Authorized TCP over iroh| B1
  B1 -->|Encrypted Wire| B2
  D1 -.->|pull| REG
  D2 -.->|pull| REG
```

## Follow a request

1. **Ingress.** The agent configures Caddy or HAProxy to route a public hostname to ready `api` replicas. The proxy can terminate TLS on Host TCP 443, directly or behind the Cloudflare proxy. Alternatively, Cloudflare terminates TLS at its edge and `cloudflared` opens an outbound encrypted Tunnel, handing HTTP to the proxy over shared loopback. With the Tunnel, the proxy publishes no Host port. Omit [ingress](ingress.md) for a private Base. When `ingress.alderson` is enabled (experimental since v0.15.0), the proxy makes separate `GET` checks over `/basedef-inspect/check.sock` to a local sidecar for configured routes. Only method, path without query string, configured route hostname and normalized trusted client IP cross that socket. The check does not rewrite the application request. `shadow` (default) never blocks or waits on inference; `enforce` denies only on a sidecar 403 and fails open on timeout, overload or unavailability. See the [Alderson sidecar guide](ingress.md#experimental-alderson).
2. **DNS.** The API connects to `redis://cache.wire:6379`. Docker's embedded resolver forwards the lookup to Switchboard on `api`. `switchboard.wire` is that local DNS server (UDP and TCP 53), not an administrative endpoint. The answer directs the API's TCP connection to a local Switchboard listener.
3. **Routing.** Switchboard uses the applied Manifest and public peer pins to choose a placement. Only `db` hosts `redis`, so Switchboard opens an encrypted [Wire](networking.md) stream to its pinned peer on `db`. That Switchboard connects to a healthy local Redis container on port 6379. Neither Host publishes the database port.

The caller chooses how much freedom to give Switchboard:

- **Nearest:** `cache.wire:6379` tries healthy replicas on the caller's Host, then other Hosts in the same named Site, then the remaining Hosts. A local connection needs no remote peer.
- **Exact Host:** `cache.db.wire:6379` selects only healthy replicas on `db`. No other Host will receive that connection. The key `redis` is not an additional address.

Only managed Services and accessories with both an explicit Callsign and a TCP port receive Wire traffic. A caller needs membership, not a Callsign. Switchboard checks that membership on DNS lookup and again on connection. The Wire does not move open connections or provide general access to a Host's network.

A [dedicated upstream proxy](load-balancers.md#haproxy-in-upstream-only-mode) instead runs on a Host without any workload containers. The proxy balances across per-Host listeners in its local Switchboard; each remote Switchboard selects a healthy replica. [Managed public DNS](cloudflare.md#manage-public-dns-automatically) points to the ingress Host, never the API replicas or the SSH destination.

[Developer sessions](wire-join.md) connect to a pinned Switchboard over iroh. Each authorized TCP name gets a machine-wide loopback listener on the laptop. These sessions do not advertise a new Host, publish a Callsign or grant access to the Docker socket.

## Named Wires and separate Bases

An application can belong to more than one named Wire. In this example, a caller on `asia` and `africa` reaches two independent databases. The remote path needs a peer contract on both sides.

```mermaid
flowchart TD
  subgraph Apps[Base: apps]
    Client[Host: api] -->|PostgreSQL over TCP| Local[Local Switchboard]
    Local -->|db.asia.wire:5432| LocalDB[Postgres on asia]
    Imports[Imports db on africa] -.-> Local
  end
  subgraph Storage[Base: storage]
    Exports[Exports db to Host api] -.-> Remote[Remote Switchboard]
    Remote -->|Declared port 5432| RemoteDB[Postgres on africa]
  end
  Local -->|db.africa.wire via pinned iroh| Remote
```

Within a Base, `wire.transport` selects iroh, WireGuard or Tailscale. Across Bases, the two Switchboards authenticate with **Wire public keys**, not controller keys, deploy tokens or shared credentials. Imports declare the name and port. Exports grant a specific peer access to a local Callsign on that Wire. An import cannot be exported again. A missing membership, wrong pin, wrong port or absent grant cannot select another database. See [Wire configuration and examples](networking.md).

## From enrollment to a Release

1. **Enroll.** On a fresh supported Linux Host, `host setup` can install Docker Engine and containerd over SSH. With Docker already available, use `host bootstrap`. Enrollment pulls the versioned image for that Engine (or imports the bundled Linux payload), starts both containers and records separate public control and Wire identities. There is no basedef OS package or system service on the Host.
2. **Apply.** Enroll all peers first, then run `manifest apply` on all affected Hosts. Each agent stores the approved Manifest and its scoped dotenv snapshot, then uses infrastructure credentials as needed. A successful Apply doesn't prove all workload credentials resolve. `secrets check` checks installed references; the agent resolves application values when it creates a Release. See [secret delivery](environment.md). Sites and tags filter actions, not permissions.
3. **Build and deploy.** In this example `basedef accessory boot redis` starts a prebuilt image on `db`. `basedef deploy api --skip-apply` reuses the configuration from step 2 and uses Buildx to push the API image, then requests a Release on `api`. The agent uses the Docker Unix socket to pull the image and start replicas with the **already approved** configuration. Without `--skip-apply`, an operator `deploy` performs step 2 automatically first. The Deploy RPC itself still carries no replacement configuration.
4. **Check health.** The agent checks container state, image health checks and configured TCP or HTTP readiness before switching Service traffic. It keeps probing live replicas. `basedef status api` reports the Release and ready versus desired replicas. Check the actual HTTPS and cache paths too: a DNS answer or healthy connector alone does not prove the request works.

[Control](control-and-ci.md) carries commands and Status, not application traffic. Local Docker and Docker over SSH (including over Tailscale) give administrative access. With iroh the operator verifies the pinned control endpoint and the agent checks a controller proof, scoped Deploy token or GitHub OIDC grant. Deploy-only credentials cannot read Status. Registry push and pull credentials are separate from these grants.

## What runs on the Host

- `bd-<base>-agent` joins only the ordinary Base network. It manages Docker and accepts administrative requests.
- `bd-<base>-switchboard` joins that network and the internal Wire bridge. It owns the fixed Wire IP and MAC, DNS, TCP listeners, peer endpoints and transport helpers. `NET_ADMIN` lets it assign virtual route addresses **in its own network namespace**, even for routes sharing a port. DNS binds only to the Wire bridge.
- Both run `/basedef`, mount the Docker socket and share the enrolled environment and private `/state` volume. Neither the socket nor that volume belongs in an application.
- With `ingress.alderson` enabled, `bd-<base>-alderson` runs as one managed container on each selected ingress Host. It mounts **no Docker socket**, publishes **no host ports**, uses Docker network **`none`** (loopback only), drops all Linux capabilities, sets `no-new-privileges` and runs a **read-only root filesystem** with bounded resources (768 MiB memory limit, 128 PID limit, `local` container logs capped at 3×10 MB). Only the socket volume (`bd-<base>-alderson-check` at `/basedef-inspect`) is shared with the proxy, and **the proxy mounts that volume read-only** (`ro`, `NoCopy`): `/basedef-inspect/check.sock` is the only shared endpoint, and the proxy cannot write to or replace files in that directory. basedef stages the bridge binary from its own enrolled agent executable into a separate sidecar-only runtime volume (`/basedef-runtime`), never mounted into the proxy. No Envoy is deployed and no external uploads or outbound hooks are configured. Sidecar model state is memory-local to each ingress Host and resets on replacement rather than being stored in `bd-<base>-state`.

Each Service replica and accessory has its own container on both bridges. The proxy, Tunnel connector, optional Alderson sidecar and optional integrations such as Deadbolt and userspace Tailscale run in separate containers. Host Tailscale instead reuses an installation that you manage. A dedicated or `upstream_only: true` ingress Host can run the managed Alderson sidecar and still runs **no application Service or accessory containers**.

Inspect the target Engine (replace `demo` with your Base name):

```sh
docker ps --filter label=basedef.base=demo --format '{{.Names}} {{.Label "basedef.component"}} {{.Networks}}'
docker inspect -f '{{.Name}} {{.Config.Cmd}} {{.HostConfig.RestartPolicy.Name}}' bd-demo-agent bd-demo-switchboard
```

## What the agent retains

| Resource | Owner and recovery implications |
| --- | --- |
| `basedef/basedef.yml`, destination overlays | Application repository. These are desired state, not the live Release history. |
| `basedef/<base>.pins.yml` | Public Host control and Wire keys. Review identity changes like SSH host-key changes. |
| `$HOME/.basedef/controller.key` or `%USERPROFILE%\.basedef\controller.key` on Windows | Private operator identity. Never share or commit it. |
| `bd-<base>-state` | Private volume shared by the agent and Switchboard at `/state`. Includes enrollment policy and relay settings, Host keys, approved Manifest, optional plaintext dotenv snapshot, Release journals, locks, audit, agent ACME state and optional Deadbolt unlock key. |
| Service and accessory containers | Labeled by Base, Host, component, workload, Callsign and Release. Stopped retained containers keep image IDs available for rollback. |
| Application volumes and binds | Defined by the operator. The same name on two Hosts is **not** replicated storage. |
| Per-Release secret volumes | Read-only in workloads; removed when that Release is discarded. |
| Optional companion volumes | Direct Caddy ACME storage (separate production/staging), Tailscale node state and Deadbolt vault state. |

## Restarts and outages

- **Unhealthy running container.** The agent removes unhealthy targets, times each failing Service replica independently and applies the [installed recovery policy](health.md). No separate watchdog container or central coordinator is required. Accessories are monitored only.
- **Agent upgrade.** With a separate Switchboard, `host upgrade` swaps only the agent. Control may briefly disconnect; established Wire streams, new lookups and connections, workloads and public proxies stay live. [Migrating a combined agent or replacing Switchboard](upgrading.md#upgrade-an-enrolled-host) requires a maintenance window.
- **Local restart.** Docker's `unless-stopped` policy restarts the agent, Switchboard and running workloads **once the Engine starts**. Socket activation alone can leave everything offline after a reboot. Check [Docker startup at boot](getting-started.md#prepare-a-remote-host). Switchboard restores routes from local state. Back up that state separately from application data. Never clone a live Host identity.
- **Interrupted Wire.** A new iroh route can reconnect before forwarding application data. A broken TCP stream cannot resume on another connection. Discard stale pooled connections and [check transaction outcomes](networking.md#postgresql-over-tcp) before retrying writes.
- **Lost Host.** Surviving Switchboards keep routing independently. A nearest-name call can use another healthy placement if one already exists. In the example, losing Host `db` leaves the API without its cache. No agent provisions a replacement Host, migrates workloads or copies volumes. Plan [placement and data recovery](operations.md#move-or-retire-a-workload) and external ingress failover separately.
- **Interrupted rollout.** The CLI coordinates [Deploy batches](deployments.md), but disconnecting does not cancel an accepted remote rollout. Locks and Release journals are per Host. There is no Base-wide transaction or automatic distributed rollback. Check [Status and audit](operations.md) on each Host before retrying.

## Security checklist

- Treat both the agent and Switchboard, the enrollment account and anyone with Docker socket access as Host administrators. Never publish the Engine socket or mount it in an application. Review mounts, images, aliases, build context and executable hooks before trusting a Manifest.
- Use separate Bases, credentials and volumes for different trust domains. Wire membership limits paths through Switchboard, not direct IP access between containers on the same Docker bridge. A Base is not a tenant isolation boundary against a Host administrator. Authenticate databases and internal APIs even on an encrypted Wire.
- Limit controller grants, protect the registry and require approval on production CI environments. Someone who can choose running code may read all secrets available to that code.
- Do not treat the optional Alderson sidecar as authentication, authorization or a full WAF. It sees only path and metadata (no query strings, headers, cookies or bodies), fails open in `enforce` on timeout, overload or outage, and does not scan Wire traffic or Cloudflare cached responses. Run only digest-pinned images you packaged and trust from a trusted registry, and monitor proxy and `ingress logs --alderson` output for fail-open reasons.
- Keep real secrets out of Git, build contexts, `env.clear`, logs and command-line arguments. Protect private volumes and backups. Revoke compromised credentials at their issuer; deleting a container cannot revoke a leaked token.
- Decide inbound firewall rules separately for IPv4 and IPv6. Review Docker-published ports and cloud security groups. basedef does not close unrelated listeners or manage your firewall.

For source boundaries and the difference between local tests and provider verification, see [development](development.md).
