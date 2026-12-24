# Run a dedicated load balancer

[Docs](README.md) · [Ingress](ingress.md) · [Wire](networking.md) · [Certificates](certificates.md)

How do you keep the public listener off your application Hosts? Place the proxy with `ingress.hosts` and the replicas with `services.api.hosts`. These are independent decisions. A second API Host gives the proxy another backend. A second **ingress** Host gives clients another way in only if something outside basedef sends traffic to it.

## HAProxy in upstream-only mode

Use **three Hosts and one Service**. The `front` Host runs the basedef agent, Switchboard and HAProxy for this Base. HAProxy terminates public TLS, checks the two independent HTTP paths and sends traffic through local Switchboard listeners. Switchboard connects to the selected backend over the encrypted iroh Wire. Neither API Host publishes its application port.

```mermaid
flowchart TD
    subgraph F[Host: front]
        H[HAProxy] -->|per-Host listeners| B[basedef agent]
    end
    C[HTTPS client] -->|TCP 443| H
    B -->|iroh| A1[Agent on api-1]
    B -->|iroh| A2[Agent on api-2]
    A1 -->|private HTTP| S1[api replica on api-1]
    A2 -->|private HTTP| S2[api replica on api-2]
```

Save the following as `basedef/basedef.yml`. Replace the SSH destinations, domain, email and registry repository. The SSH names can be private Tailscale names; they need to work for bootstrap, not public HTTPS. The same `api` image must serve HTTP on `0.0.0.0:3000` and return 200 on `/health` on both machines.

[Download upstream.yml](examples/upstream.yml)

`upstream_only: true` is a placement guard. `manifest check` rejects any Service or accessory on an ingress Host, a missing backend Callsign, non-iroh Wire transport, a Tunnel connector or an effective Deadbolt dependency on the ingress Host. Use `dotenv://` for a Cloudflare token on that Host. Backend Hosts can still use Deadbolt. The guard doesn't delete old containers or police unrelated Docker projects. Omit it for mixed placement or companion containers.

Since v0.15.0, `upstream_only` also supports the experimental [Alderson sidecar](ingress.md#experimental-alderson). The sidecar runs alongside HAProxy without network access, Host ports or the Docker socket. `front` still runs **no application containers** and follows the same metadata-only and fail-open rules.

**Bring up the backends first.** With Docker installed, SSH destinations verified and `v42` pushed to the registry, enroll every Host and review the public pins. Keep credentials for pulling private images on the backend Hosts.

```sh
basedef manifest check
basedef host bootstrap
basedef --host api-1,api-2 manifest apply
basedef deploy api -P --version v42 --skip-apply
basedef status api
```

Keep `--skip-apply` on this first Deploy: otherwise the CLI would also configure `front` before the backends are ready. Check for one ready `v42` replica on **each** API Host. For direct Let's Encrypt validation, point public DNS to `front` and allow TCP 443 before applying ingress. Alternatively enable [automatic Cloudflare records](cloudflare.md#manage-public-dns-automatically) in the commented block and allow Cloudflare to reach `front` on 443. Never point public records at the application Hosts.

```sh
basedef --host front manifest apply
basedef --host front switchboard routes
basedef --host front ingress logs -n 20
curl -fsS https://api.example.org/health
```

A subsequent `basedef deploy api -P --version v43 --skip-apply` rolls the same image across `api-1` and `api-2`, one Host at a time. It doesn't deploy anything on `front`. For a canary, use `basedef --host api-1 deploy api -P --version v43 --skip-apply` and verify before updating `api-2`. `replicas` is **per Host**: set it to `2` for four containers total. HAProxy still sees two remote Host targets.

During a backend outage, allow time for health checks to remove the failing path. Requests in flight can fail. The remaining healthy Host continues serving new requests; the recovered one rejoins after a successful check. A single `front` is still one point of failure for public traffic. [Add a second ingress Host](#add-a-second-public-entry-point) if needed.

## Start with the pool you need

In the [example Manifest](examples/basedef.yml), the API runs on Host `api`. Put ingress on that Host too and set `services.api.replicas: 2` for a simple local pool. Apply, then deploy `api` to create the extra replica. Caddy or HAProxy dials each ready container directly on port `3000`. A port suffices for local ingress; removing the Callsign would also remove the API's inbound Wire route.

For a dedicated proxy, use two API Hosts, `api-1` and `api-2`, and run only ingress on `front-a`. This is a variation of the example, not the production overlay. The `inference` Host still runs the model and `db` still runs the `redis` accessory as `cache`.

Start with the example saved as `basedef/basedef.yml`. Before enrollment, change the Host key `api` to `api-1` and set `services.api.hosts: [api-1]`. [Deploy privately](getting-started.md#staged-enrollment-for-multiple-hosts). If the Host is already enrolled as `api`, use that name instead of `api-1` below rather than renaming it.

**Merge** these entries into the existing top-level maps. Replace only `services.api.hosts`, add `replicas`, and keep the Artifact, `callsign: api`, `port: 3000`, environment, builder and inherited `/health` check. Add the whole `ingress` block. Replace the sample addresses and public name.

```yaml
hosts:
  front-a: {address: deploy@front-a.example.org, site: cloud}
  api-2: {address: deploy@api-2.example.org, site: cloud}
services:
  api:
    hosts: [api-1, api-2]
    replicas: 2
ingress:
  hosts: [front-a]
  proxy: caddy
  routes: {api.example.org: api}
  tls:
    certificate_pem: file:///state/api-chain.pem
    private_key_pem: file:///state/api-key.pem
```

`routes` selects a **Service key**, not a Callsign, URL, accessory or imported peer. Each target needs a port and must speak HTTP. If any ingress Host lacks that Service locally, an explicit Callsign and Wire membership are required. If every ingress Host has a local placement and the Service has no Callsign, each proxy uses **only local** replicas.

## Bring up the dedicated Host before moving DNS

Use separate prepared Docker Engines. Leave `front-a` out of public traffic until tested. Apply can publish TCP 443 and configure a remote pool **before** its applications are ready; restrict test access with your firewall.

```sh
basedef manifest check
basedef --host front-a,api-2 host bootstrap
basedef manifest
```

Verify both new Hosts' public control and Wire pins. Provision a [validated, publicly trusted chain and matching key](certificates.md) as owner-only regular files at the paths shown **inside the `front-a` agent**. They aren't paths on the operator's machine. Alternatively use your existing secret provider. Keep `SESSION_KEY` available to Apply for both API Hosts.

Apply to **all** Hosts so both ends know the placements and pins. This example assumes the intended `v42` Artifact already exists in your registry. Deploy to the new placement first; check it before recreating the original one.

```sh
basedef manifest apply
basedef --host api-2 deploy api -P --version v42 --skip-apply
basedef --host api-2 status api
basedef --host api-1 deploy api -P --version v42 --skip-apply
basedef status api
basedef --host front-a switchboard routes
basedef --host front-a ingress logs -n 50
```

Expect two ready replicas **per API Host**, four total. `status api` selects the application Hosts, not the dedicated proxy. `switchboard routes` on `front-a` should identify `api.api-1.wire:3000` and `api.api-2.wire:3000` as remote placements. A listed peer isn't proof that a request gets through.

## Understand which backend receives a request

Each proxy builds a round-robin pool per public hostname. On `front-a` the pool has **two entries, not four**: one private TCP listener on the local Switchboard for each remote API Host. Each listener opens a Wire stream to that specific peer. The receiving agent selects a ready local replica for each new connection. It won't forward the request on to another Host.

If you instead colocate the proxy on `api-1` with the same API placements, it sees **three** entries: two local replica addresses and one listener for `api-2`. That isn't equal weighting per replica. Connection reuse, failures and in-flight requests also affect distribution. The nearest-Callsign preference for local and same-Site targets doesn't govern this pool. Neither engine offers Manifest settings for sticky sessions, custom weights or path-based traffic splits.

## Check both layers of health

Have `/health` return a quick unauthenticated `200` without redirecting, both by container address and for the public hostname. Bind the app to its container interface, not just loopback.

- **Agent:** gates Deploy on every candidate replica. With a path it performs an HTTP GET to the container address and requires 2xx without following redirects. Without a path it probes TCP. Docker's own health check must also pass if present. `health.timeout` controls rollout readiness and [live recovery](health.md). `health.interval` controls rollout polling. Neither sets the proxy timers.
- **Proxy:** with a path, both engines send HTTP checks with the public `Host` and `X-Forwarded-Proto: https`, including across each remote Wire path. Checks run every two seconds with a five-second timeout, two failures to mark down and one pass to recover. Caddy expects 2xx; HAProxy accepts 200–399, but a redirect still fails agent readiness. Without a path, HAProxy checks `/` and accepts 200–499; Caddy uses passive failure tracking (two failures in five seconds). A successful TCP connection to a local Wire listener alone cannot verify the far end.

Test the **direct** listener with the real `front-a` IP before publishing DNS. The example query distinguishes your requests from periodic probes if the application logs the query string.

```sh
for n in 1 2 3 4; do
  curl --noproxy '*' --resolve api.example.org:443:192.0.2.10 \
    -fsS -w '\nHTTP %{http_code}\n' "https://api.example.org/health?probe=ingress-$n"
done
basedef logs api --grep 'probe=ingress-' -n 100
```

Require the expected body and status. Compare application logs on both Hosts, not a particular order. If the proxy returns `502` or `503`, check `status api`, `basedef --host front-a host logs` and each receiving Host's routes. No ready local targets and no remote entries leave an empty pool. Fix a missing Wire route with the correct pins and Apply, not a published Service port.

Plan for connection limits too. A Switchboard shares 4,096 stream slots across Wire listeners, remote ingress connections and inbound peer streams; excess streams can be dropped. These aren't requests per second or a limit on direct local proxy connections. Long-lived connections can outlast `boot.drain` and aren't migrated on failure.

## Add a second public entry point

Add `front-b` under `hosts` with its own SSH address, change `ingress.hosts` to `[front-a, front-b]`, then check, bootstrap `front-b`, verify its pins, provision its certificate files and apply to all Hosts. Repeat the pinned HTTPS checks for its own IP. Keep backend ports private.

- **Direct HTTPS:** use certificates covering the same names on both Hosts, or [Cloudflare DNS-01](cloudflare.md). Automatic TLS-ALPN-01 requires exactly one ingress Host. Automatic issuance is capped at 100 route names.
- **External steering:** point a health-aware TCP load balancer at both Hosts on 443, passing TLS through unchanged. Probe HTTPS with the correct SNI, `Host` and `/health`, not just an open socket. Alternatively use managed DNS failover. Multiple static A/AAAA answers alone don't withdraw a failed Host, and clients can cache old answers.
- **Cloudflare:** an orange-cloud origin must still see a Cloudflare source address. For [Tunnel](cloudflare.md), let Cloudflare route to connected replicas of the same tunnel instead of pointing DNS at Host IPs.

Confirm normal public requests work with each entry point independently drained from external traffic. Two ingress Hosts don't replicate `redis`, protect the lone `inference` Host or guarantee an application response.

## Change proxy engines safely

Ordinary changes are validated and reloaded in place; the agent checks the worker's active configuration revision. Changing `ingress.proxy` to `haproxy` or back is a container handoff. Only one engine can own Host TCP 443. Direct ACME storage also differs, so a switch may require fresh issuance.

Drain `front-a` externally, edit the shared Manifest, then run `basedef manifest check` and `basedef --host front-a manifest apply`. Check logs and the real request path before readmitting it. Repeat for `front-b`, then bring the remaining agents' approved Manifests up to date. With one Host, schedule downtime. `ingress sync` uses installed settings; it won't install the edit.

The agent retains the old container during handoff and attempts to restart it if activation fails. Keep the affected Host drained until verified. To undo, restore the earlier Manifest and secret references and apply again. A Service rollback doesn't change the proxy.
