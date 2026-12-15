# Diagnose and configure traffic

## Identify the connection

Separate the operator-to-agent **control** channel from container-to-container **Wire** and public **ingress**. Tailscale for SSH can coexist with an iroh Wire and a Cloudflare public route. A public web proxy cannot carry arbitrary database or WireGuard traffic.

1. Use `basedef callsign redis` to get the intended address. If `redis` overrides `callsign: cache`, clients use `cache.wire:6379`, but CLI operations still use `redis`.
2. For authorized live checks, compare `basedef --host edge switchboard routes`, `basedef status redis` and the backing workload logs. Docker DNS aliases are valid inside the Base bridge, not automatically on the operator machine. Two workloads can share a port. No `port` means no TCP route.
3. Probe the actual protocol from the caller with an existing, safe client if `exec` is authorized. An agent listener being reachable does not prove a remote replica is available. New connections can select different Hosts and replicas. Existing connections are not moved.

## Wire transport

All port-bearing multi-Host deployments require all Host Wire pins. Enroll all Hosts before applying, and apply route changes on callers and destinations. Do not replace pins automatically.

| Selection | Required fields and risks |
| --- | --- |
| `wire.transport: iroh` | Default; direct streams and relay fallback. No public port publishing. Check outbound connectivity. |
| `wire.transport: tailscale` | `wire.tailscale.mode: userspace` by default. Supply `auth_key` as a reference. Agent manages a separate node and persistent state. MagicDNS names normally follow `bd-<base>-<host>` or use explicit `addresses`. |
| Tailscale Host mode | Set `wire.tailscale.mode: host`, omit `auth_key` and specify `addresses` for **every** Host with live `tailscale0` IPv4 in `100.64.0.0/10`. The bind-only helper uses Host networking. In both modes authorize the chosen tailnet TCP `port` (default `16421`, minimum `1024`). |
| `wire.transport: wireguard` | `wire.wireguard.hosts` must match all Hosts. Each has a unique private IPv4 `address` and `private_key` reference. Direct mode also needs unique `public_key` and reachable `endpoint: host:port` on every Host. This **publishes UDP**. |
| WireGuard outbound only | Set `wire.wireguard.hub` with `public_key` and `endpoint`, omit each Host endpoint. The operator must provision hub peer keys, forwarding and `/32` routes. |

## Choose an ingress path

No `ingress` means no public web routing. One proxy per Base: `proxy: caddy` (default) or `proxy: haproxy`. `ingress.hosts` names the ingress machines, possibly separate from the Service Hosts. `routes` maps lowercase DNS hostnames to Service keys with ports; no URL, port, wildcard route, path prefix or accessory target. Use a real HTTP health path for remote pools.

**Direct:** one ingress Host, TCP 443. Set public A/AAAA records to that Host. Do not open port 80. Use `tls.email` if desired and `tls.staging: true` for an unproxied test. Caddy manages direct Let's Encrypt TLS-ALPN-01 itself. HAProxy forwards the challenge to the agent. Their storage differs, so a switch can reissue and briefly interrupt the public listener.

**Orange cloud:** keep proxying enabled. Use this fragment after replacing the sample domain and zone ID:

```yaml
ingress:
  hosts: [edge]
  routes: {api.example.org: api}
  tls:
    cloudflare:
      zone_id: 0123456789abcdef0123456789abcdef
      token: env://CF_API_TOKEN
      proxied: true
      set_strict: false
```

The agent handles DNS-01 and cleanup for both engines. For proxied DNS use zone-scoped DNS Edit and Zone Settings Read, Full (strict), edge HTTPS enforcement and a trusted Cloudflare source path. Staging is rejected. Never enable `set_strict: true` without approval to change the **whole zone** and checking other origins; it also needs Zone Settings Edit. For DNS-only records set `proxied: false`, not Flexible mode. Multi-ingress setups need DNS-01, supplied certs or Tunnel plus independent traffic steering.

**Custom PEM:** use both `ingress.tls.certificate_pem` and `private_key_pem` as secret references. Omit email and staging. Use a leaf-first chain, matching unencrypted key and SANs covering every route. Wildcard SANs are allowed. For Cloudflare Origin CA keep the proxied block; browser trust is different from edge-to-origin trust. Renew manually, refresh the source, Apply updated references or dotenv snapshots and run `basedef ingress sync` if authorized. Never paste the private key.

**Tunnel:** set `ingress.tunnel` to a connector token reference, omit `tls`, retain `hosts` and `routes`. Cloudflare's remotely managed hostname must point at `http://127.0.0.1:8080` and preserve Host. cloudflared and the proxy share a network namespace. Outbound TCP/UDP 7844; no public proxy port. A direct WireGuard transport would still require UDP ingress.

## Verify or recover

`basedef ingress sync` reconciles **installed** settings. Use an authorized `manifest apply` for changed YAML. Check `ingress logs -n 40`, `ingress logs --tunnel -n 40` when applicable, and a real client request. Missing SNI or mismatched Host can be rejected intentionally. A proxied browser handshake verifies the edge certificate only. For 526, inspect strict mode, origin trust, SANs, validity and challenge permissions. Don't disable verification or spoof trust headers. Rejected updates should preserve the serving configuration; confirm actual traffic before reporting recovery.
