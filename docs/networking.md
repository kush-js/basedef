# Wire, Callsigns and Switchboard

[Docs](README.md) · [Architecture](architecture.md) · [Ingress](ingress.md)

To **receive** private TCP connections, give a Service or accessory both a `callsign` and a `port`. To **call** it, join the same Wire. A caller can be a background worker with neither field.

In the [multi-Host example](examples/basedef.yml), `redis` is the accessory key, `cache` is its explicit Callsign and `6379` is its container port. The API uses `redis://cache.wire:6379`. To see the nearest address, the exact address on `db` and the routes on the caller's Host:

```sh
basedef callsign redis
basedef --host db callsign redis
basedef --host api switchboard routes
basedef status redis
basedef accessory exec redis redis-cli ping
```

The first two commands compute `cache.wire:6379` and `cache.db.wire:6379` from the local Manifest. `switchboard routes` shows the selected agent's installed directory, local ready targets and remote peer assignments. A peer entry isn't a reachability check. The last command tests Redis locally, not the hop from the API. Follow the [three-Host lab](multi-host.md) to test both an allowed and a denied connection from real callers.

To use these same names from local tools, [join from your laptop](wire-join.md) with `basedef wire join` or `basedef wire join --persist`. Laptop joins always use iroh, even if Hosts use WireGuard or Tailscale. Join those VPNs separately with their native clients; that alone doesn't configure `.wire` names or publish a container port. Joining a Wire is independent of SSH, deploying and application credentials.

## Addressing and traffic

There is no implicit Callsign. `port` alone can support readiness checks and local ingress; it doesn't create a Wire name. A Callsign without a port reserves the name on each joined Wire but has no DNS or TCP target. With `callsign: cache` on `redis`, use `cache.wire`, not `redis.wire`, `redis.db.wire` or bare `cache`. No application port is published on the Host.

### Join one or more Wires

`wire` (singular) sets the Base's transport. Top-level `wires` declares additional named Wires. `default` always exists; don't declare it. On **each** Service or accessory, omitting `wires` means `[default]`. An explicit list **replaces** that default. To disable Wire access in both directions, set `wires: []` and remove `callsign`. A Callsign with no memberships fails validation.

```yaml
base: shop
hosts:
  worker: {address: deploy@worker.ssh.example.org}
  db: {address: deploy@db.ssh.example.org}
wire:
  transport: iroh
wires:
  asia: {}
  africa: {}
services:
  worker:
    hosts: [worker]
    artifact: registry.example.org/shop/jobs:v42
    wires: [asia]
    env:
      clear:
        REDIS_URL: redis://cache.asia.wire:6379
accessories:
  redis:
    hosts: [db]
    artifact: redis:7-alpine
    callsign: cache
    port: 6379
    wires: [default, asia, africa]
```

| Wire | Nearest ready placement | Exact placement on `db` |
| --- | --- | --- |
| `default` | `cache.wire:6379` | `cache.db.wire:6379` |
| `asia` | `cache.asia.wire:6379` | `cache.db.asia.wire:6379` |
| `africa` | `cache.africa.wire:6379` | `cache.db.africa.wire:6379` |

The worker can use only the `asia` row. A named Wire doesn't search other Wires, even for the same Callsign. The default form has **no** extra `default` label. In an exact address the Host key comes **before** the Wire name.

```sh
basedef callsign redis
basedef callsign redis --wire africa
basedef --host db callsign redis --wire asia
```

These print all three nearest addresses, only `cache.africa.wire:6379`, and only `cache.db.asia.wire:6379`, respectively. Use the receiving **workload key** as the argument. `basedef callsign worker` fails because the worker has no explicit Callsign; that does not prevent it from connecting.

Run `basedef manifest check` before applying. Use lowercase DNS labels, not dotted names. `localhost`, `dns`, `switchboard` and the `bd-<base>-` prefix are reserved for Callsigns. Within **one Wire**, a Callsign can belong to only one Service, accessory or import, even if the ports differ. Multiple placements of one workload are fine. Different workloads can reuse a Callsign on disjoint Wires. Avoid collisions between Host and Wire names: `cache.asia.wire` cannot mean both an exact Host `asia` on `default` and the nearest `cache` on `asia`. Ambiguous addresses are rejected before deployment.

### How a connection is chosen

For each new connection to a **nearest** address, Switchboard prefers:

1. A ready replica on the caller's Host.
2. Another Host assigned to the **same named Site** as the caller.
3. Other Hosts with a placement of that workload.

Two Hosts with no `site` don't form a Site. Matching provider, region or tags doesn't make two distinct Sites equivalent. This is a placement preference, not a latency measurement. A failed connection attempt can try another eligible target. An **exact** address can select a ready replica on that Host only; if none can serve, the connection fails rather than falling back to another Host.

Once data is flowing, Switchboard doesn't move the connection or replay bytes after a failure. `boot.drain` can expire before long sessions finish. A DNS answer or an open local listener doesn't prove a remote application is ready. Check the application protocol end to end.

### PostgreSQL over TCP

For a primary on `db1` with `callsign: orders`, `port: 5432` and `wires: [asia]`, a client on `asia` can connect to `orders.db1.asia.wire:5432`. For example, with a trusted CA configured in the client:

```sh
psql "host=orders.db1.asia.wire port=5432 dbname=shop user=app sslmode=verify-full"
```

Configure PostgreSQL authentication and TLS; the server certificate must cover the **name the client uses**. Peer authentication between Switchboards doesn't replace database security. Switchboard doesn't inspect SQL, distinguish a writer from a read replica, replicate data, elect a primary or provide live session failover. Use a nearest name only for interchangeable targets. On disconnect, discard the broken connection and reconnect. If the response to `COMMIT` was lost, the transaction might have committed. Check the outcome before retrying; never blindly replay writes.

### What runs on each Host

One `bd-<base>-switchboard` per Host owns Wire DNS, TCP listeners, peer connections and any transport helpers for that Base. There is no container per Callsign. Switchboard, Services and accessories join two Docker bridges:

- `bd-<base>` is the ordinary Base network, including outbound access. This is the **only** network the control agent (`bd-<base>-agent`) joins.
- `bd-<base>-wire` is an `--internal` bridge. Docker allocates workload addresses from the upper half of the subnet. The lower half is reserved for Switchboard's fixed `.2` address and virtual route addresses. Switchboard has a stable MAC and uses `NET_ADMIN` **in its own network namespace** to assign distinct addresses so routes can share a TCP port.

Docker's embedded resolver (`127.0.0.11` inside the workload) uses `.2` as its DNS server. `dns.wire` and `switchboard.wire` point to Switchboard's **UDP/TCP port 53**, not an administrative RPC endpoint. Switchboard answers `.wire` locally, including misses; it never forwards those questions to public DNS. Other names use Docker's normal DNS path. No public DNS records or Host resolver changes are needed. Test from a managed caller or a [joined laptop](wire-join.md). A normal Host shell does not inherit container DNS.

With a separate Switchboard, [host upgrade](upgrading.md#upgrade-an-enrolled-host) swaps only the agent. Existing TCP sessions, new lookups and new calls keep working. The one-time migration from a combined agent and an explicit `host bootstrap --replace` both interrupt private traffic. Plan a maintenance window for either.

Membership controls Wire DNS and TCP routes. It is **not** layer-2 isolation or a firewall for direct Docker addresses. Don't treat workloads sharing an Engine as mutually untrusted tenants. Wire is not a general IP VPN, arbitrary UDP forwarding or SSH. Application traffic is independent of [control transport](control-and-ci.md#control-paths) and [public ingress](ingress.md).

## Enroll first

`host bootstrap` records a control `endpoint` and separate `wire` identity for each Host in `basedef/<base>.pins.yml`. `wire.peers` maps **this Base's** Host names to Wire public keys. Usually let the CLI fill it from the pins. Multi-Host routes need a complete set before they activate. A single Host can use local Callsigns without a transport sidecar.

To add a Host, define it, bootstrap it with `--host`, verify the new public identities, distribute the updated pins, and apply to **all** affected Hosts. Check both ends of new routes. Never copy a private Host identity to another machine. See [placement changes](operations.md#move-or-retire-a-workload).

`manifest apply` installs Wire configuration. An operator `deploy` applies it automatically on the selected Hosts. `--skip-apply` and Deploy-only token or OIDC jobs keep the installed Wire configuration. Only the [migration from v0.1.0](upgrading.md#from-v010-to-v02x) requires recreating workloads to add the Wire bridge and DNS settings.

## Connect two Bases

Separate applications don't require separate Bases. For one environment, [put the API and inference Services on one Wire](multiple-apps.md). Use the peer configuration below when the Bases have separate administration or configuration.

A named Wire is private to its Base until both operators explicitly connect their Hosts. Giving two Wires the same name doesn't connect them. Foreign peers use **iroh only**, never `default`, and grant no Deploy or other control access. For [private iroh](iroh.md#use-your-own-relays), coordinate a reachable relay set across both Bases as well as the peer pins.

Here `shop` on `api` calls Redis in `storage` on `db1`. In the reverse direction `db1` can reach the `shop` API. Both join `africa` only. This example uses a disposable nginx server and Redis instance; add application credentials, storage and backups before using real data.

1. Prepare one project directory per Base. Use the Manifests below with your SSH destinations and initially replace the entire `africa` mapping in each with `africa: {}`. Run `basedef host bootstrap` in each project once Docker is ready.
2. Exchange and verify **only the public Wire pins** through a trusted channel. In `basedef/storage.pins.yml` read `wire` under `db1`; in `basedef/shop.pins.yml` read `wire` under `api`. Never use `endpoint`, `basedef auth id`, a controller key or a private agent key.
3. Add the `peers` mappings below. **Replace both illustrative `key` values** with the verified foreign pins. The key under `peers` is the remote **Host name**, and `base` is the remote **Base name**.

**`shop/basedef/basedef.yml`** — use the public `wire` value for `db1` from the storage pins file:

```yaml
base: shop
hosts:
  api: {address: deploy@api.ssh.example.org}
wire: {transport: iroh}
wires:
  africa:
    peers:
      db1:
        base: storage
        key: fcebbbc343846bd1cc4d524319a219b13054ac6862265afc2aed66c13458d2c8
        imports: {cache: 6379}
        exports: [api]
services:
  api:
    hosts: [api]
    artifact: nginx:alpine
    callsign: api
    port: 80
    wires: [africa]
```

**`storage/basedef/basedef.yml`** — use the public `wire` value for `api` from the shop pins file:

```yaml
base: storage
hosts:
  db1: {address: deploy@db1.example.org}
wire: {transport: iroh}
wires:
  africa:
    peers:
      api:
        base: shop
        key: f4c2b4f7aa9ea132ca0ac5ec52a6d62a0e5dbc93424fc4ca29f22f27e83a3a70
        imports: {api: 80}
        exports: [cache]
accessories:
  redis:
    hosts: [db1]
    artifact: redis:7-alpine
    callsign: cache
    port: 6379
    wires: [africa]
```

`imports` maps a remote **Callsign** to its actual TCP port. The other side must list that name in `exports` for this specific pinned peer. Both the caller and the receiving workload must join the named Wire. Only a local placement with an explicit Callsign and port can serve; the peer cannot forward to a third Host or re-export an import. To allow only `shop` → `storage`, omit `exports: [api]` in `shop` and `imports: {api: 80}` in `storage`. Keep both pins.

Run `basedef manifest check` and `basedef manifest apply` in **both** projects. Each check is local; it can't verify the other operator's configuration. Then start and test the two ends:

```sh
# In storage/
basedef accessory boot redis
basedef --host db1 switchboard routes

# In shop/
basedef deploy api -P
basedef --host api switchboard routes
basedef service exec api sh -c 'printf "PING\r\nQUIT\r\n" | nc -w 3 cache.africa.wire 6379'

# Back in storage/ for the reverse direction
basedef accessory exec redis wget -qO- http://api.api.africa.wire:80/
```

Look for `+PONG` and the nginx page. To test the exact storage Host, repeat the first request with `cache.db1.africa.wire`. To revoke the connection, remove the grants and peer entries and apply on both sides. A change of Host identity requires a newly verified pin, not a DNS change.

## Choose one transport per Base

This choice governs **same-Base** traffic. Foreign peers always use iroh, even if the two Bases use different internal transports. For enrollment, switching and failure diagnosis see [iroh](iroh.md), [WireGuard mesh and hub](wireguard.md) or [Tailscale and Headscale](tailscale.md).

| Transport | Public inbound requirement | Credentials |
| --- | --- | --- |
| `iroh` (default) | No published Host port. Direct connectivity and relay fallback by default; [relay-only with private iroh](iroh.md#use-your-own-relays). | Enrolled Wire pins |
| `tailscale`, userspace | No published Host port. Managed node, independent of Host Tailscale. | Auth key, node state, Wire pins |
| `tailscale`, host | Only on an existing tailnet IPv4 address. | Existing Host node, Wire pins |
| `wireguard`, direct | A reachable **UDP** endpoint on each Host. | Per-Host WireGuard keypairs, Wire pins |
| `wireguard`, hub | Outbound associations to an external reachable hub. | Private keys on Hosts and public hub key, Wire pins |

### iroh

```yaml
wire:
  transport: iroh
```

Switchboard accepts streams only from pinned peers. By default allow outbound connectivity to discovery and relay services; restrictive NAT or egress filtering can affect latency or prevent a connection. To use only approved HTTPS relays, opt into [private iroh](iroh.md#use-your-own-relays) at enrollment. No separate Tailscale login is required for iroh itself, but clients must already be on any private network that carries their relay connection.

When Switchboard stops normally, it notifies peers that its iroh connections are closing. A sudden outage can leave a cached connection looking live. If a new route stalls, Switchboard can open a fresh authenticated connection within the original setup deadline. This happens **before** any application bytes are forwarded. An explicit refusal is not a timeout, and established TCP sessions are never replayed.

Wire sends keepalives after 3 seconds of inactivity and requests a 10-second QUIC idle timeout. Quiet applications can keep their connections open while both Switchboards respond. A network interruption long enough to lose the session requires a new application connection. Configure request deadlines and discard broken database connections; the transport timeout isn't a request deadline.

### Tailscale

```yaml
wire:
  transport: tailscale
  tailscale:
    mode: userspace
    auth_key: env://TS_AUTHKEY
    port: 16421
```

`userspace` is the default Tailscale mode. Bootstrap each relevant Host with `--env TS_AUTHKEY` or use another [secret adapter](secrets.md). Use keys suitable for the intended nodes and tightly scoped ACLs. The sidecar shares Switchboard's network namespace and has persistent state, a private SOCKS listener and TCP forwarding. It does not require `/dev/net/tun` or `NET_ADMIN`. Peer names normally use `bd-<base>-<host>` through MagicDNS. Set `addresses` to override names with known tailnet IPv4 addresses. The auth-key reference must still resolve on reconciliation.

For **Headscale** in v0.2.1 and later, use a key from your Headscale server. The following fragment replaces the userspace example above:

```yaml
wire:
  transport: tailscale
  tailscale:
    mode: userspace
    login_server: https://headscale.example.org
    auth_key: dotenv://HEADSCALE_AUTH_KEY
```

Supply `HEADSCALE_AUTH_KEY` in the [operator's dotenv file](secrets.md#start-with-an-env-file). The same file sends the same key to each selected Host that needs it. For single-use keys, use [per-Host enrollment](tailscale.md#join-with-managed-userspace-nodes) instead. Use a canonical HTTPS origin without credentials, a path, query, fragment or extra CLI flags. For isolated labs only, HTTP is allowed on a literal private or loopback IPv4 address. Set `addresses` if MagicDNS cannot resolve the generated names. Changing servers selects separate node state; it doesn't revoke the old node.

To reuse existing Host nodes instead:

```yaml
wire:
  transport: tailscale
  tailscale:
    mode: host
    addresses:
      api: 100.90.0.1
      inference: 100.90.0.2
      db: 100.90.0.3
```

Omit `auth_key` and `login_server`. Map **every** Host to its own live tailnet IPv4 in `100.64.0.0/10`. Docker publishes Switchboard's TCP peer port `16421` **only** on the configured tailnet address and port. For example, `api` uses `100.90.0.1:16421` by default. No basedef container uses Host networking for this. basedef doesn't install, authenticate or change Host Tailscale.

Docker sets the binding when creating Switchboard. Neither Apply nor a routine agent upgrade changes it. To add, change or remove it, schedule [re-enrollment](tailscale.md#reuse-host-nodes) with `host bootstrap --replace` on each affected Host, repeat all required `--env NAME` options, then apply the Manifest.

In either mode, allow the selected TCP port (default `16421`, minimum `1024`) between nodes. Wire pins authenticate both sides with mutual TLS in addition to the tailnet policy.

### WireGuard

A userspace `wireproxy` container handles the tunnel. Define exactly one entry under `wire.wireguard.hosts` for each Manifest Host. Use distinct private IPv4 addresses and valid WireGuard keys. Keys in the example are **public key placeholders**; replace them with actual base64-encoded 32-byte public keys before validation. Supply private keys only by reference.

```yaml
wire:
  transport: wireguard
  wireguard:
    hosts:
      api:
        address: 10.73.0.1
        private_key: env://WG_PRIVATE_KEY
        public_key: <api-public-key>
        endpoint: api.vpn.example.org:51820
      inference:
        address: 10.73.0.2
        private_key: env://WG_PRIVATE_KEY
        public_key: <inference-public-key>
        endpoint: inference.vpn.example.org:51820
```

Use this fragment for a two-Host Base. If you use the same `env://` variable name on different machines, bootstrap them separately with **different values**. The endpoint's UDP port is published on that Host and maps to container UDP 51820. Cloudflare HTTP proxying cannot carry these packets. A Cloudflare Tunnel for public web traffic does not remove this WireGuard exception.

For strictly outbound Hosts, configure `wire.wireguard.hub` with `endpoint` and `public_key`, remove every Host `endpoint`, and omit per-Host `public_key` from the Manifest if desired. Keep every `address` and `private_key`. The external hub must already know each peer's public key, route its `/32`, and forward traffic between peers. basedef does not provision the hub. Peer authentication still uses the separate enrolled Wire identities.
