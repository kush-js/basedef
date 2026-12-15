# Ingress and certificates

[Docs](README.md) · [Wire](networking.md) · [Secret references](secrets.md)

Omit `ingress` for private-only Services. Otherwise set `ingress.hosts` to a nonempty list of distinct **Host keys** and `routes` to a map of **public hostname → Service key**. A route cannot target an accessory, a URL or a portless worker. Names must be lowercase DNS names, not IPs, wildcards, paths or names with ports. Ingress configuration applies to the whole Base, not separately to each route.

| Use case | Host listener | Certificate management |
| --- | --- | --- |
| Direct, one Host | TCP 443 | Let's Encrypt TLS-ALPN-01 |
| Cloudflare DNS, proxied or DNS-only | TCP 443 | Agent-managed Let's Encrypt DNS-01 |
| Existing certificate | TCP 443 | You rotate the PEM chain and private key |
| Cloudflare Tunnel | Private loopback only | Cloudflare edge TLS and encrypted outbound connector |

Both `proxy: caddy` (default) and `proxy: haproxy` support these paths. The Service port is never published. WireGuard direct mode may separately require inbound UDP.

## Direct HTTPS

```yaml
ingress:
  proxy: caddy
  hosts: [edge]
  routes:
    api.example.org: api
  tls:
    email: ops@example.org
    staging: true
```

Point all public A and AAAA records to the one ingress Host. Permit TCP 443. Port 80 is not published, including for redirects. The ACME challenge must reach the proxy without an intervening TLS terminator. `email` is optional. The example uses Let's Encrypt **staging**, whose certificates browsers do not trust. After testing, set `staging: false` or omit it and apply again. Automatic issuance supports up to 100 distinct route names.

Caddy handles direct issuance and renewal itself. Preserve `bd-<base>-caddy-production` and, if used, `bd-<base>-caddy-staging`. With HAProxy the agent stores the ACME account and certificates in its state volume and serves TLS-ALPN proofs through HAProxy. Switching providers may require fresh issuance. See [Let's Encrypt challenge types](https://letsencrypt.org/docs/challenge-types/).

## Cloudflare proxy (orange cloud)

Keep the DNS record proxied. Set the zone to **Full (strict)** and redirect HTTP to HTTPS at the edge. Use this instead of the direct `tls` settings above:

```yaml
ingress:
  hosts: [edge]
  routes: {api.example.org: api}
  tls:
    email: ops@example.org
    cloudflare:
      zone_id: 0123456789abcdef0123456789abcdef
      token: env://CF_API_TOKEN
      proxied: true
      set_strict: false
```

1. Substitute the zone's 32-digit hex ID and a token reference. Use **DNS Edit** for challenge records and **Zone Settings Read** for the SSL audit, scoped to this zone. Make the token available on every ingress agent, e.g. `basedef --host edge host bootstrap --env CF_API_TOKEN` on first enrollment. Keep credentials available for renewals. Do not give the token to the application.
2. The agent publishes temporary TXT records, checks propagation, completes DNS-01 and removes its records. Both engines use this same certificate path. The agent does not create or switch your public A/AAAA records. No Caddy DNS plugin is required.
3. With `proxied: true` (default in `cloudflare`), the proxy restricts requests to Cloudflare addresses, checks visitor headers and verifies secure origin mode. Staging is rejected. Ensure the origin sees the Cloudflare source, not an intervening untrusted load balancer. Check any per-hostname SSL overrides separately.

**`set_strict: true` authorizes a zone-wide SSL change.** It needs Zone Settings Edit. Check every other origin first. By default basedef reports an unsafe mode rather than changing it. Cloudflare Flexible is not suitable for this HTTPS-only origin. Read [Full (strict) requirements](https://developers.cloudflare.com/ssl/origin-configuration/ssl-modes/full-strict/).

For a DNS-only Cloudflare record, set `proxied: false` and omit `set_strict`. The agent still uses DNS-01 but does not require Cloudflare visitor headers or audit the SSL setting. Use one zone that can serve all challenge names.

## Use a supplied certificate

```yaml
ingress:
  proxy: haproxy
  hosts: [edge]
  routes: {api.example.org: api}
  tls:
    certificate_pem: deadbolt://production/origin/fullchain
    private_key_pem: deadbolt://production/origin/key
```

Use **both** references, a leaf-first PEM chain and its unencrypted matching private key. Omit `email`, `staging` and `tunnel`. Wildcard SANs and additional names are allowed on the certificate, but every route must be covered. basedef checks the key, dates and names; client trust in the issuer is your responsibility.

For a Cloudflare Origin CA certificate, also retain `tls.cloudflare` with `proxied: true` and the SSL audit token. Custom PEMs bypass ACME and don't require DNS Edit. Browsers do not ordinarily trust that CA for direct requests.

You own renewal. Update both source values, apply changed references or dotenv snapshots, then run `basedef ingress sync`. A mismatched pair is rejected before replacing the serving certificate. Remove both references to return to automatic issuance.

## Cloudflare Tunnel

```yaml
ingress:
  hosts: [edge]
  routes: {api.example.org: api}
  tunnel: dotenv://TUNNEL_TOKEN
```

Create a remotely managed tunnel in Cloudflare and set the public hostname's origin to **`http://127.0.0.1:8080`**, preserving the original Host. Put the connector token in the chosen secret source. Do not include `tls`. The connector joins the selected proxy's network namespace, so this loopback address is between containers, not the Host's loopback. The proxy still balances and checks the upstreams.

Allow [outbound TCP and UDP 7844](https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/configure-tunnels/tunnel-with-firewall/). Route HTTPS visitors only. The connector is checked for readiness; that alone does not prove your public hostname or application works.

## Placement, switching and verification

For a local backend on each ingress Host, a Service `port` is enough; a Callsign is optional. To use a **remote** backend, explicitly give the Service a Callsign and port on a [Wire](networking.md#addressing-and-traffic). For example, to dedicate `edge` to ingress, set `ingress.hosts: [edge]` and place `api` on `[api-1, api-2]` with `callsign: api` and `port: 3000` on the default Wire. Keep `routes: {api.example.org: api}`: the public hostname still maps to the **Service key**, not its Wire address.

The proxy reaches ready local replicas directly and remote placements through the agent. Configure a real HTTP health path so a probe tests the remote application, not just the local TCP listener. For multiple ingress Hosts use DNS-01, supplied PEMs or a tunnel. Provide external traffic steering or failover; the Manifest does not create an external load balancer.

```sh
basedef manifest check
basedef manifest apply
basedef ingress sync
basedef ingress logs --lines 50
basedef ingress logs --tunnel --lines 50
```

Use `--tunnel` only for connector logs. `sync` uses the installed configuration; it does not upload local changes. Check both `basedef status api` and an HTTPS request to the configured hostname. With Cloudflare, the browser sees the **edge** certificate; verify origin settings and proxy logs separately.

A normal change reloads checked configuration in place. Changing `ingress.proxy` or the port binding can interrupt traffic: only one container can own Host TCP 443. The agent retains the previous container until activation and tries to restore it on failure. Plan a maintenance window for provider switches, especially with fresh ACME issuance.
