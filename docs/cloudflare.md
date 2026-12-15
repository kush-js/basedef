# Publish an API through Cloudflare

[Docs](README.md) · [Ingress](ingress.md) · [Certificates](certificates.md) · [Secrets](secrets.md)

Can Cloudflare reach `edge` on TCP 443? If so, keep the DNS record **proxied** (orange cloud) and give the origin its own certificate. Otherwise use a **remotely managed Tunnel**: a connector on `edge` opens the connection out. Both routes can look identical in a browser, but the credentials and the last hop are different.

Choose **one** runbook. Each starts from a separate copy of the [example project](examples.md). Replace sample addresses, domains, Artifacts and build paths. Use an administrator for Apply. Store dotenv assignments in an owner-only file (`0600`) outside Git and all build contexts. Apply sends only referenced keys to each Host, where the agent keeps a private plaintext snapshot. Never put Cloudflare credentials in the Service environment, command arguments or the Manifest.

## Orange cloud: prepare the zone and origin

Start with the [Base Manifest](examples/basedef.yml) as `basedef/basedef.yml`, no destination overlay, and [a working private Deploy](getting-started.md#staged-enrollment-for-multiple-hosts). Keep `SESSION_KEY` in `basedef/secrets`.

1. Use one authoritative Cloudflare zone for all route names and their `_acme-challenge` records. Copy the **Zone ID**, not the Account ID. Create an API token restricted to that zone with **Zone → DNS → Edit** and **Zone → Zone Settings → Read**. Save its value as `CF_API_TOKEN` in `basedef/secrets`. Keep it available for renewals. A workstation login doesn't authorize the agent.
2. Allow Cloudflare edge addresses to reach `edge` on TCP 443. The proxy must see a Cloudflare source IP, not a connection re-originated by a local load balancer. Allow outbound HTTPS from the agent to Let's Encrypt, `api.cloudflare.com` and `cloudflare-dns.com`.
3. Review **every origin in the zone** before selecting [Full (strict)](https://developers.cloudflare.com/ssl/origin-configuration/ssl-modes/full-strict/) under SSL/TLS Overview. Check hostname-specific rules too. Configure an HTTP-to-HTTPS redirect at Cloudflare: Full (strict) can still use HTTP for HTTP visitors, and basedef doesn't publish port 80.
4. Add this top-level block to `basedef/basedef.yml`. Replace the quoted 32-digit hexadecimal ID. This requests a **production** certificate.

```yaml
ingress:
  hosts: [edge]
  routes: {api.example.org: api}
  tls:
    email: ops@example.org
    cloudflare:
      zone_id: "0123456789abcdef0123456789abcdef"
      token: dotenv://CF_API_TOKEN
      proxied: true
      set_strict: false
```

For a rehearsal use a **separate** Base and DNS-only test name, set `tls.staging: true` and `tls.cloudflare.proxied: false`, and omit `set_strict`. This disables both the Cloudflare source requirement and SSL audit; the origin accepts direct connections. Staging is rejected with `proxied: true`. Neither value changes a DNS record's proxy status.

## Issue with DNS-01 and check Full (strict)

```sh
basedef manifest check
basedef --host edge status api
basedef manifest apply
basedef --host edge secrets check
basedef --host edge host logs -n 50
basedef --host edge ingress logs -n 50
```

For both Caddy and HAProxy, the agent creates temporary TXT records for pending authorizations, waits for public visibility via DNS over HTTPS, completes validation and removes its records. No Caddy plugin is needed. If propagation times out, check delegation and the Zone ID. During issuance, `dig +short TXT _acme-challenge.api.example.org` can help; an empty answer after cleanup is normal. The agent journals a unique record comment for interrupted cleanup. Restore DNS permissions and reconcile the same zone; don't delete other orders' TXT records.

After proxy activation the agent reads the zone's `settings/ssl`. It accepts `strict` and `origin_pull`. Off, Flexible and plain Full fail the audit by default; an unknown mode fails too. This is a settings check, not an origin request. A failed audit triggers an attempt to restore the previous proxy configuration if it changed.

**Only with explicit zone-wide approval:** `set_strict: true` plus **Zone Settings Edit** lets the agent change Off, Flexible or Full to Full (strict) and check the returned value. This can affect unrelated sites. A local rollback won't undo the provider change. Return to `set_strict: false` and a read-only settings grant after the approved change; keep DNS Edit for ACME.

For a new name, now create a **proxied** A record pointing to `edge` and a proxied AAAA only if that path works. For an existing name, keep it proxied throughout. basedef doesn't create or switch those records. Wait for edge certificate coverage, then run the visitor checks below.

## Tunnel: connect without an inbound application port

Use the unmodified ingress structure from [basedef/basedef.prod.yml](examples/basedef.prod.yml) beside a separate [basedef/basedef.yml](examples/basedef.yml) with **no** `ingress`. Maps merge; the orange-cloud `tls` block must not be inherited. The production overlay selects a different Base, Hosts and Redis volume. Its top-level block is:

```yaml
ingress:
  hosts: [edge]
  routes: {api.example.org: api}
  tunnel: dotenv://TUNNEL_TOKEN
```

1. In Cloudflare [Networking → Tunnels](https://developers.cloudflare.com/tunnel/get-started/), create a remotely managed tunnel. Take **only the connector token** from the setup instructions. Don't run the installation command: basedef runs `cloudflared`. This isn't a DNS API token, tunnel ID or certificate.
2. Store `TUNNEL_TOKEN` and `SESSION_KEY` in `basedef/secrets.prod`, not `basedef/secrets`. Allow DNS and [outbound UDP and TCP 7844](https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/configure-tunnels/tunnel-with-firewall/) from `edge`. Don't publish 8080 or 443 for this route.
3. On fresh Hosts with Docker prepared, enroll, review pins, apply and deploy in dependency order. For an already deployed private production Base, just check and apply the changed Manifest and verify Status.

```sh
basedef -d prod manifest check
basedef -d prod host bootstrap
basedef -d prod manifest
basedef -d prod manifest apply
basedef -d prod --host edge secrets check
basedef -d prod accessory boot redis
basedef -d prod deploy inference
basedef -d prod deploy api
basedef -d prod status api
basedef -d prod --host edge ingress logs --tunnel -n 50
basedef -d prod --host edge ingress logs -n 50
```

4. Confirm the connector is healthy. In the tunnel's **Routes**, add a **Published application** for `api.example.org` with Service URL **`http://127.0.0.1:8080`**. Preserve the incoming `Host`; don't override it with `localhost`. The dashboard normally creates the DNS record. Resolve any conflict with an existing record before cutover. Redirect HTTP visitors to HTTPS at Cloudflare.

Cloudflare terminates visitor TLS. The encrypted Tunnel ends at the connector, which shares the proxy's network namespace. That final HTTP hop is **their** loopback, not the Host's, not `api:3000` and not an orange-cloud HTTPS listener. The agent supplies a private token file and waits up to 30 seconds for connector readiness. This doesn't test the hostname or backend.

## Verify through Cloudflare

```sh
curl -sS -o /dev/null -w '%{http_code} %{redirect_url}\n' http://api.example.org/health
curl -fsS -w '\nHTTP %{http_code}\n' https://api.example.org/health
```

Expect a redirect to the HTTPS URL, then `200` and the API's response. Use an uncached path and correlate the request with application logs. The public certificate is **Cloudflare's edge certificate**. For orange cloud, check the SSL audit, proxy logs and public response together. A direct laptop request to the origin should fail the source check. Don't forge headers or disable proxying to test it.

## Isolate a failed hop

- **400:** check for a missing, duplicate or malformed `CF-Connecting-IP`. Both paths strip untrusted forwarding headers and set `X-Real-IP` and `X-Forwarded-For` from the verified visitor address.
- **403:** the proxy requires `X-Forwarded-Proto: https`. Redirect HTTP at Cloudflare, not in the app. Check header transforms and Cloudflare security events too: a block at the edge never reaches the proxy.
- **404 or 421:** check the published hostname, `ingress.routes`, Host overrides and, for HTTPS origins, SNI. The route accepts the name alone or with `:443`.
- **1033 or 502:** [check the connector](https://developers.cloudflare.com/tunnel/troubleshooting/). No healthy connector suggests token or egress problems. A connected tunnel reporting an unreachable origin suggests the wrong scheme, address or port. If the request reached the proxy, check [backend health](load-balancers.md).
- **[525](https://developers.cloudflare.com/support/troubleshooting/http-status-codes/cloudflare-5xx-errors/error-525/) or [526](https://developers.cloudflare.com/support/troubleshooting/http-status-codes/cloudflare-5xx-errors/error-526/):** distinguish a failed origin TLS handshake (source, listener, SNI) from a rejected certificate (dates, trust, intermediates, SAN). Fix the origin, not the zone's verification policy.

## Rotate or withdraw

After replacing a dotenv token, apply again with the same destination. `ingress sync` only retries installed settings. A changed connector token replaces the connector; plan for interruption. Check public traffic before retiring old access. If Apply failed, correct the problem and repeat Apply: the previous Manifest may still be installed.

To withdraw, first steer traffic elsewhere or remove the public route and its DNS record. Finish pending TXT cleanup. Remove the entire `ingress` block and run `basedef manifest apply` (Tunnel example: `basedef -d prod manifest apply`) while `edge` is still enrolled. This removes managed proxy and connector containers, not the Cloudflare tunnel, zone settings or external rules. Verify withdrawal, then retire unused provider resources, credentials and local secret entries.
