# Author and review a Manifest

## Find the real application contract

Inspect the Dockerfile, entrypoint, package scripts, documented ports, probe handlers, required secrets and persistent data. Confirm architecture and registry repository. Don't infer a working HTTP endpoint solely from `EXPOSE`. An application must bind a container-reachable address. Determine which jobs are portless, which processes can overlap, and which need exclusive access to a volume.

Use a minimal private starting point for a disposable Linux Engine:

```yaml
base: demo
hosts:
  dev: {address: local}
services:
  web:
    hosts: [dev]
    artifact: nginx:alpine
    callsign: web
    port: 80
    health: {path: /}
```

`basedef manifest check` is local. If a live demo is explicitly requested on a disposable target, `basedef setup web -P` pulls the tagged image and creates the agent, Switchboard and two Docker bridges. Both containers mount the Docker socket and share private state. Only Switchboard needs `NET_ADMIN` in its own network namespace. Verify with `basedef status web` and `basedef service exec web wget -qO- http://web.wire:80/`. No Host port is published. Both containers and volumes remain until intentionally removed.

## Multiple applications

Prefer one Base per environment, with separate Services for independently released applications. One shared Manifest can put `api` and `inference` on the same Host or different Hosts. On the default Wire the API can dial `http://inference.wire:8000` when the receiver sets `callsign: inference` and `port: 8000`. Only receivers need names. Use a named Wire to narrow membership; identical Wire names in separate Bases don't connect them. See [cross-Base grants](traffic.md) if administration is independent.

For separate repositories, use one reviewed deployment checkout with public pins. Scope each CI grant and command to one Service, e.g. `basedef deploy api -P --version "$API_TAG" --skip-apply` for an image-only release. Deploy dependencies first. Never apply separate per-app fragments to the same Base: Apply installs a complete Manifest on each selected Host. An unqualified `deploy` selects all matching Services, not just the repository that changed.

## One Service on several Hosts

Use one `services.api` with `hosts: [api-1, api-2]`. A single Deploy targets both; `replicas` is per Host. Use `boot.limit: 1` for sequential rollout. With `callsign: api`, `port: 3000` and `health.path: /health`, set `ingress.hosts: [front]`, `ingress.routes: {api.example.org: api}`, `ingress.proxy: haproxy` and `ingress.upstream_only: true` to run the agent, Switchboard and HAProxy without workloads on `front`. Use an iroh Wire. Check for conflicting placements, Tunnel or local Deadbolt requirements. See [traffic](traffic.md) before publishing.

## Multi-Host pattern

Adapt this shape. Addresses and repositories are examples; never run it unmodified.

```yaml
base: shop
sites:
  cloud: {region: east}
  office: {}
hosts:
  api: {address: deploy@api.ssh.example.org, site: cloud}
  inference: {address: deploy@inference.ssh.example.org, site: office, tags: [compute]}
  db: {address: deploy@db.ssh.example.org, site: cloud}
services:
  api:
    hosts: [api]
    artifact: registry.example.org/team/api
    callsign: api
    builder: {context: ./api, dockerfile: ./api/Dockerfile}
    replicas: 2
    port: 3000
    health: {path: /health, timeout: 60, interval: 1, on_failure: restart}
    env:
      clear:
        INFERENCE_URL: http://inference.wire:8000
        REDIS_URL: redis://cache.wire:6379
      secret: [SESSION_KEY]
  inference:
    hosts: [inference]
    artifact: registry.example.org/team/inference
    callsign: inference
    port: 8000
    health: {path: /ready, timeout: 120, interval: 2}
accessories:
  redis:
    hosts: [db]
    callsign: cache
    artifact: redis:7-alpine
    port: 6379
    volumes: [shop-data:/data]
boot: {limit: 1, wait: 0, drain: 5, stop_timeout: 10, retain: 3}
wire: {transport: iroh}
```

An actual database needs application-level authentication and a backup plan. A tag named `compute` only filters Hosts; it does **not** grant GPU device access. Do not assume a GPU runtime or flags are supported just from placement.

## Field checklist

- `base` is a lowercase DNS label up to 50 characters. Use distinct Bases and independent storage per environment. Hosts, workloads, Wire names and Callsigns use lowercase DNS labels up to 63 characters. No duplicate workload names across `services` and `accessories`. Reject overlapping Callsigns on the same Wire, ambiguous Host-qualified names, `localhost`, `dns`, `switchboard` or the `bd-<base>-` Callsign prefix.
- Every workload needs unique, nonempty `hosts` and an `artifact`. Only **explicit** `callsign` plus `port` enables receiving TCP over Wire. Omit `callsign` for outbound-only access. A port alone can serve local ingress and health checks. Set `wires: [default, asia]` to join the default and a named Wire declared under top-level `wires: {asia: {}}`. Lists replace, not append. Specify `cmd` as a list, `volumes` as Docker bind strings, `labels` as string values outside `basedef.*`, numeric `cpus`, bytes in `memory`, Docker `user`, `logging.driver` and string `logging.options`. No arbitrary `docker run` option map.
- `--manifest basedef/basedef.prod.yml` selects that full file only; `-d prod` merges an overlay and selects `basedef/secrets.prod`. Never infer the environment from a filename. Keep secrets, hooks and pins under the project root’s `basedef/` even with custom YAML. Protect both Git and Docker build contexts.
- Top-level `iroh` opts into [private iroh](traffic.md#private-iroh) on matching v0.14.0 or newer builds. Require nonempty `relays` of HTTPS origins (optional port, no credentials, non-root path, query or fragment). Optional inline `ca_pem` replaces relay TLS trust with a public CA PEM bundle. It is not an application CA or a private key. This applies to iroh connections regardless of `wire.transport`; it doesn't change pins or grants. Review the effective destination before explicitly re-enrolling affected Hosts to change these settings.
- `logging.otel: {endpoint: https://logs.example.org/otlp, headers: {Authorization: "dotenv://LOGS_AUTH"}}` exports application stdout/stderr via OTLP/HTTP protobuf. Set top-level `logging` for Services or per workload. A workload block fully replaces the default; `{}` opts out. Accessories require explicit opt-in. With no driver the Engine chooses; `options` requires `driver`, and `none` cannot forward. `output.otel` is the separate CLI exporter.
- `ingress.alderson` (`{image, mode?}`) is experimental since v0.15.0 and off by default (omit the whole key). The CLI, agent and Switchboard need v0.15.0 or newer on every Host receiving the Manifest. `image` must be a digest-pinned OCI reference with a lowercase repository path and `@sha256:` followed by 64 lowercase hex digits. `mode` defaults to `shadow` and accepts only `shadow` or `enforce`. Works with Caddy or HAProxy, including `upstream_only` and the supported TLS and Tunnel configurations. The sidecar runs only on ingress Hosts, without network access, a Docker socket or published ports. The proxy supplies method, path without query, configured route hostname and trusted client IP through a Unix socket. `shadow` does not block or wait for inference; `enforce` denies only a sidecar 403 and fails open when unavailable. See [traffic](traffic.md#experimental-alderson) for upgrading, packaging, verification and removal.
- `health.timeout` defaults to 60 seconds for candidate readiness and continuous live failure. `health.interval` (1 second) is for candidate probes. Services default to `on_failure: restart` for one failing replica; `rollback` affects the whole Service on that Host; `none` monitors only. Accessories allow only `none`.
- `replicas` is per Host. Accessories have one per Host, no transparent replication. `health.path` requires `port` and an absolute, encoded path. No path means TCP when a port is set. In all cases Docker must report running and healthy if the image has a health check.
- `builder` supports `context`, `dockerfile`, `platforms`, `args`, `target`, `remote` (existing Buildx builder name), `cache_from`, `cache_to`. Never put sensitive data in `args`. The operator controls the build; the installed Host Manifest controls the repository used for a pull.
- `boot.limit` = parallel Hosts, not containers. `wait`, `drain`, `stop_timeout` are seconds. `retain` includes the current Release; `1` prevents local rollback.
- `aliases` maps a name to argument strings. Use built-in commands rather than aliases when the expansion has not been reviewed. Hooks are executable files under `basedef/hooks/` named `pre-build`, `pre-deploy`, `post-deploy` on the operator. Review for inherited credentials and side effects.

## Destinations and changes

`-c config/app.yml -d prod` reads `config/app.yml` then `config/app.prod.yml`. Maps merge recursively; lists and scalars replace. `x-` extension anchors work within one file. Paths for builds, pins, hooks and dotenv use the working directory. Check the final Base, registry, ingress routes, secrets references, named volumes and placement, not just the overlay. `-d` alone does not isolate anything.

For migrations from Kamal: map `image` to `artifact`, `servers` to explicit Hosts plus per-Service `hosts`, role commands to distinct Services, `proxy` to `ingress`, and databases to separately managed `accessories`. Replace inline Ruby and shell expansion with static YAML and secret references. Do not copy unsupported fields. Flag missing functionality explicitly instead of inventing options or dropping constraints.
