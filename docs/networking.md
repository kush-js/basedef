# Wire, Callsigns and Switchboard

[Docs](README.md) · [Architecture](architecture.md) · [Ingress](ingress.md)

Use an internal address such as `http://inference.wire:8000` or `redis://cache.wire:6379` in the caller. A Callsign defaults to the workload key. In the [multi-Host example](examples/basedef.yml), the accessory `redis` overrides it with `callsign: cache`.

```sh
basedef callsign redis
basedef --host edge switchboard routes
basedef status redis
basedef accessory exec redis redis-cli ping
```

`callsign` computes the name locally. It does **not** prove reachability. The last command tests the database locally on its Host, not the network hop from the API. Also test from a client container using its own client or a known safe read-only request.

## Addressing and traffic

- A workload with `port` gets Docker DNS aliases `<callsign>` and `<callsign>.wire` on each Base bridge. They aren't public DNS records and do not automatically resolve on the operator laptop or Host OS. Two Services can use the same container port. Without a port there is no TCP route.
- The agent selects a placement and then a ready replica for each new connection, rotating across choices and trying alternatives on connection failure. An inbound peer can reach local placements only. The proxy can use local replica IPs and separate private forwarding addresses for remote Hosts.
- A route may show a remote forwarding socket even when its far end is down. Check the application protocol end to end. Existing TCP connections are not moved between replicas, and `boot.drain` can end before long sessions finish.
- This is TCP Service routing, not a general-purpose IP VPN, arbitrary UDP forwarding or an SSH service. `wire.transport` is independent of [control transport](control-and-ci.md#control-paths).

## Enroll first

`host bootstrap` records a control `endpoint` and separate `wire` identity in `.basedef/<base>.pins.yml`. Explicit `wire.peers` is a map from Host name to its Wire public key. Usually let the CLI fill it from the pins. Multi-Host routes need a complete set before they activate. A single Host can use Callsigns without running cross-Host transport sidecars.

To add a Host, define it, bootstrap it with `--host`, verify the new public identities, distribute the updated pins, and apply to **all** affected Hosts. Check both ends of new routes. Never copy a private Host identity to another machine. See [placement changes](operations.md#move-or-retire-a-workload).

## Choose one transport per Base

| Transport | Public inbound requirement | Credentials |
| --- | --- | --- |
| `iroh` (default) | No published Host port. Direct connectivity where possible, relay fallback. | Enrolled Wire pins |
| `tailscale`, userspace | No published Host port. Managed node, independent of Host Tailscale. | Auth key, node state, Wire pins |
| `tailscale`, host | Only on an existing tailnet IPv4 address. | Existing Host node, Wire pins |
| `wireguard`, direct | A reachable **UDP** endpoint on each Host. | Per-Host WireGuard keypairs, Wire pins |
| `wireguard`, hub | Outbound associations to an external reachable hub. | Private keys on Hosts and public hub key, Wire pins |

### iroh

```yaml
wire:
  transport: iroh
```

The agent accepts streams only from enrolled peers. Allow outbound connectivity to discovery and relay services. Restrictive NAT or egress filtering can affect latency or prevent a connection. No separate Tailscale login is required for application traffic.

### Tailscale

```yaml
wire:
  transport: tailscale
  tailscale:
    mode: userspace
    auth_key: env://TS_AUTHKEY
    port: 16421
```

`userspace` is the default Tailscale mode. Bootstrap each relevant Host with `--env TS_AUTHKEY` or use another [secret adapter](secrets.md). Use keys suitable for the intended nodes and tightly scoped ACLs. The sidecar has persistent state, a private SOCKS listener and TCP forwarding. It does not require `/dev/net/tun` or `NET_ADMIN`. Peer names normally use `bd-<base>-<host>` through MagicDNS. Set `addresses` to override names with known tailnet IPv4 addresses. The agent still needs to resolve the auth-key reference on reconciliation.

To reuse existing Host nodes instead:

```yaml
wire:
  transport: tailscale
  tailscale:
    mode: host
    addresses:
      edge: 100.90.0.1
      gpu: 100.90.0.2
      data: 100.90.0.3
```

Omit `auth_key` and map **every** Host to its own live `tailscale0` IPv4 in `100.64.0.0/10`. A small forwarding container uses Host networking and binds only that address and interface. basedef does not install, authenticate or change Host Tailscale. In either mode, allow the selected TCP port (default `16421`, minimum `1024`) between nodes. Wire pins authenticate both sides with mutual TLS in addition to the tailnet policy.

### WireGuard

A userspace `wireproxy` container handles the tunnel. Define exactly one entry under `wire.wireguard.hosts` for each Manifest Host. Use distinct private IPv4 addresses and valid WireGuard keys. Keys in the example are **public key placeholders**; replace them with actual base64-encoded 32-byte public keys before validation. Supply private keys only by reference.

```yaml
wire:
  transport: wireguard
  wireguard:
    hosts:
      edge:
        address: 10.73.0.1
        private_key: env://WG_PRIVATE_KEY
        public_key: <edge-public-key>
        endpoint: edge.example.org:51820
      gpu:
        address: 10.73.0.2
        private_key: env://WG_PRIVATE_KEY
        public_key: <gpu-public-key>
        endpoint: gpu.example.org:51820
```

Use this fragment for a two-Host Base. If you use the same `env://` variable name on different machines, bootstrap them separately with **different values**. The endpoint's UDP port is published on that Host and maps to container UDP 51820. Cloudflare HTTP proxying cannot carry these packets. A Cloudflare Tunnel for public web traffic does not remove this WireGuard exception.

For strictly outbound Hosts, configure `wire.wireguard.hub` with `endpoint` and `public_key`, remove every Host `endpoint`, and omit per-Host `public_key` from the Manifest if desired. Keep every `address` and `private_key`. The external hub must already know each peer's public key, route its `/32`, and forward traffic between peers. basedef does not provision the hub. Peer authentication still uses the separate enrolled Wire identities.
