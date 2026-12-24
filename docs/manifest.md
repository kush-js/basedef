# Manifest reference

[Docs](README.md) · [Example Base](examples/basedef.yml) · [Example overlay](examples/basedef.prod.yml)

Read from `basedef/basedef.yml` by default. Run commands from the project root: [`--manifest PATH` / `-c`](project-layout.md) changes the Manifest path, not the working directory used for builds, hooks, pins and dotenv files. `basedef manifest check` validates the merged structure. `basedef manifest` prints the normalized local configuration, **not** the live Host snapshot. Clear values, addresses and secret reference names are visible.

For a working project, start with [init and Apply](project.md). For less obvious merge behavior, compare the [two destination files](destinations.md) and their effective values before changing a Host.

## Validate before deploying

`basedef manifest check` is the built-in linter. Run it from the project root or as a CI step. Choose the command that matches how you deploy:

Default `basedef/basedef.yml`:

```sh
basedef manifest check
```

Default file plus the `prod` overlay:

```sh
basedef -d prod manifest check
```

Independent production file, with no merge:

```sh
basedef --manifest basedef/basedef.prod.yml manifest check
```

Success prints `<base>: valid Manifest` and exits zero. On failure the command reports an error and exits nonzero. Fix the reported problem and run the check again. Validate each [destination or standalone file](project-layout.md) you intend to ship; the CLI doesn't scan unrelated YAML files.

**You don't have to remember to run it first.** Commands that use a Manifest, including `deploy`, `setup` and `manifest apply`, validate the entire selected configuration before running hooks, building images or changing Hosts. Naming one Service or Host doesn't skip errors elsewhere. The agent validates the Manifest again on Apply. `init` and `auth id` don't require an existing Manifest.

| Check | What it establishes |
| --- | --- |
| `manifest check` | Local YAML, merged fields and types, Host placement, Callsign conflicts, health timers, secret reference syntax and ingress rules. No Host connection, vault unlock or registry login. |
| `secrets check` | The selected agents can resolve their **installed** references. It doesn't check unapplied edits or test an external login. |
| `status api` | Current replica readiness. Read the counts and test a real request; a successful query can still report a degraded Service. |

A valid Manifest isn't a dry run. It doesn't prove an image exists, a Host is reachable or your application will start. For example, `deadbolt://prod/Session/credential` can pass before the vault exists. [Pair the Host](deadbolt.md) before testing the value with `secrets check`.

## Minimal shape

```yaml
base: shop
hosts:
  api: {address: local}
services:
  api:
    hosts: [api]
    artifact: nginx:alpine
    port: 80
```

`base` and a nonempty `hosts` map are required. YAML field names are strict. Unknown keys are errors except for top-level `x-` extensions, which are removed after YAML merges. Use lowercase DNS labels (letters, digits, internal hyphens) for the Base, Hosts, workload names, Callsigns, named Wires and destination. The Base is limited to 50 characters; other labels to 63.

Here `port` enables TCP readiness, not a Wire address. Add `callsign: api` to receive at `api.wire:80` and `api.api.wire:80`. The Service can already call other receivers on the default Wire.

## Top-level keys

| Field | Purpose and default when omitted |
| --- | --- |
| `base` | Environment identifier. Namespaces agent resources and selects the public pin file. |
| `sites` | Map of Site names to optional `provider` and `region` strings. Nearest Wire routes prefer the same named Site after local replicas. Does not schedule workloads. |
| `hosts` | Map of logical Host names to the connection/placement settings below. |
| `services` | Application and worker map. Empty by default. |
| `accessories` | Independently managed workload map. Empty by default. Names cannot overlap Services. |
| `env` | Defaults inherited by Services only. See [secret sources](secrets.md). |
| `output` | Operator only. `file.path` names a directory for deployment logs. `otel` sends Deploy output to an OTLP/HTTP receiver. Both default off. [Configuration](telemetry.md). |
| `logging` | Service default for Docker `driver` and `options`, and agent `otel` forwarding. A workload's own block replaces the whole default. Accessories don't inherit it. |
| `boot` | Host batching, drain, stop and retention settings. |
| `registry` | Optional `server` (hostname with optional port, no scheme), `username` and `password` reference. All three required together. [Registry behavior](deployments.md#registry-access). |
| `control` | `transport` and `policy.controllers` / `policy.github`. For [laptop access](wire-join.md#give-a-developer-access), a controller can use `scopes: [wire]` with optional `wire`, `service` and `expires`. [Access reference](control-and-ci.md). |
| `iroh` | Optional [private iroh relay settings](#iroh-relay-settings) for control, Switchboard and laptop iroh connections. Omit to keep public discovery and relay defaults. |
| `wire` | Common transport for the Base (default `iroh`) and same-Base `peers` pins. [Wire fields](networking.md). |
| `wires` | Map of additional named Wires, e.g. `{asia: {}, africa: {}}`. The implicit `default` Wire must not be declared here. Named Wires can have [foreign peers](networking.md#connect-two-bases). |
| `ingress` | Optional public routing. No ingress by default. Once enabled, defaults to Caddy. [TLS, tunnel and Alderson fields](ingress.md). |
| `secrets` | Optional `env_file`, `provider`, `onepassword`. No default manager. [Reference syntax](secrets.md). |
| `aliases` | Map of command names to argument lists. See [CLI aliases](commands.md#aliases). |

### Log destinations

`output.otel` and `logging.otel` each take an `endpoint` and optional `headers` map. Use an HTTP(S) base or full `/v1/logs` URL, without credentials, query or fragment. The transport is OTLP/HTTP binary protobuf. Each header value is a reference to the complete value: `env://` or `dotenv://` for CLI output, any [Host secret reference](secrets.md) for application logs. An OTLP-only block leaves the Engine driver unchanged. See [examples and delivery guarantees](telemetry.md).

## Hosts and placement

See [Hosts, Sites and SSH](hosts.md) for inventory examples, privileges and checking a Docker context before bootstrap.

| Field | Meaning |
| --- | --- |
| `hosts.<host>.address` | `local` for the operator's Docker context, otherwise an SSH destination such as `deploy@api.ssh.example.org`. Needed for bootstrap and Docker-based control. An enrolled iroh client can use pins alone. |
| `public_ips` | Only used for [managed Cloudflare records](cloudflare.md#manage-public-dns-automatically). Defaults to `[auto4]`. Supply a nonempty list of public IP literals, `auto4` or `auto6`, at most one source per family. Never inferred from the SSH address. |
| `site` | Existing key in `sites`; filter with `--site`. |
| `tags` | List of strings; filter with `--tag`. Default `[]`. |
| `endpoint` | Pinned iroh control public key. Normally filled from `basedef/<base>.pins.yml`; do not reuse a Wire key. |

Explicit `endpoint` and `wire.peers` entries win over the corresponding saved pins. Filters intersect: `--host api,inference --site lab --tag compute` selects only Hosts satisfying all three predicates. A Service is deployed only on the intersection with its `hosts` list. `manifest apply` sends a complete Manifest to that subset, not a stripped-down Manifest.

## Services and accessories

Examples: [one image with web and worker commands](services.md), [Redis and PostgreSQL](accessories.md), [environment overrides and file mounts](environment.md) and [Docker log rotation](logging.md#set-a-rotation-policy).

Use these fields under `services.<name>` or `accessories.<name>`. No shorthand `host:` or `image:` keys. A Service can be a background worker without a `port`.

| Field | Type and behavior |
| --- | --- |
| `hosts` | Required nonempty list of distinct known Hosts. Order determines a workload's rollout batches. |
| `artifact` | Required repository, optionally tagged or pinned by digest. Include the registry host in the image path; `registry.server` is not prepended. |
| `callsign` | Optional explicit receiving name. Reserves the name on every joined Wire, even without a `port`. Requires at least one Wire and a `port` to create DNS and TCP routes. No automatic workload-key alias. |
| `port` | Container TCP port `1–65535`. Used for readiness, ingress and opted-in Wire routes. Does not publish the port on the Host. |
| `wires` | List of distinct memberships for calling and receiving. Omit for `[default]`; `[asia]` joins only `asia`, `[default, asia]` joins both. To join none, set `[]` **and omit `callsign`**. No Callsign or port is needed to call. |
| `replicas` | Positive number **per Host**; default `1`. Accessories must use `1`. |
| `cmd` | List of arguments replacing Docker `Cmd`, not the entrypoint. Use an explicit shell only if the image provides it. |
| `user` | Docker user string such as `"1000:1000"`. Use a numeric UID for mounted secrets. |
| `cpus` / `memory` | Optional positive CPU count (fractional allowed) and memory limit in **bytes**. Docker may enforce further minimums. |
| `volumes` | List of Docker bind specifications, e.g. `shop-data:/data` or `/srv/assets:/assets:ro`. Host paths refer to each target, not the operator. |
| `labels` | String map. `basedef.*` is reserved. |
| `logging` | Optional Docker `driver`, driver-specific `options` string map and [OTLP](telemetry.md) destination `otel`. An empty `logging: {}` opts out of the Base default. `options` requires a driver. Use a driver supporting Docker log reads. |
| `health` | Optional HTTP path and readiness timing below. |
| `env` | `clear` string map, `secret` list or reference map, `files` reference map. Local entries override inherited names in the same map. Do not mix clear and secret definitions for the same variable. |
| `builder` | Buildx settings below. Accessories use prebuilt images; the `build` commands target Services. |

## iroh relay settings

| Field | Meaning |
| --- | --- |
| `iroh.relays` | Required when `iroh` is present. Nonempty list of HTTPS relay origins, optionally with a port, e.g. `[https://relay.example.org/]`. No userinfo, query, fragment or path other than `/`. |
| `iroh.ca_pem` | Optional inline public CA certificate PEM bundle. Replaces the embedded public roots for relay TLS, rather than adding to them. Not a path, secret reference or private key. |

This block enables strict relay-only iroh without public endpoint discovery or direct paths. It doesn't select a control or same-Base Wire transport and doesn't replace pins. Install changes at enrollment, not with Apply. See [private iroh](iroh.md#use-your-own-relays) for compatible versions, setup and migration.

## Wire transport

`wire.transport` selects `iroh` (default), `wireguard` or `tailscale` for same-Base traffic. It does not select how the CLI reaches agents. See [transport examples and port requirements](networking.md#choose-one-transport-per-base).

| Field | When to use it |
| --- | --- |
| `wire.peers` | Same-Base Host keys mapped to public Wire pins. Normally populated by bootstrap. |
| `wire.wireguard.hosts` / `hub` | Per-Host key references and addresses, with direct UDP peers or an external hub. |
| `wire.tailscale.mode` | `userspace` (default) runs a managed container. `host` reuses an existing node. |
| `wire.tailscale.auth_key` / `login_server` | Userspace requires a key reference. Optional `login_server` selects a Headscale origin. Omit both in Host mode. |
| `wire.tailscale.addresses` / `port` | Host-to-tailnet IPv4 map, required for every Host in Host mode. The peer TCP port defaults to `16421`. |

## Wire names and peers

Use `<callsign>.wire` or `<callsign>.<host>.wire` on `default`. Insert the named Wire just before `.wire` for other memberships, e.g. `cache.asia.wire` or `cache.db1.asia.wire`. The Host form is exact. See [addressing and traffic](networking.md#addressing-and-traffic).

`manifest check` rejects malformed names, unknown Wires, duplicate Callsigns within a Wire (including imports) and ambiguous DNS addresses. `localhost`, `dns`, `switchboard` and the `bd-<base>-` prefix are reserved for Callsigns. Check the merged destination: an overlay list replaces, rather than extends, the original memberships.

For a foreign Host use `wires.<wire>.peers.<remote-host>` on a named Wire with iroh. Do not add that Host to `hosts` or `wire.peers`.

| Peer field | Meaning |
| --- | --- |
| `base` | Foreign Base name. The peer map key is the foreign Host name. |
| `key` | That Host's **public** `wire` pin from the foreign `basedef/<base>.pins.yml`, not its control `endpoint` or a controller identity. |
| `imports` | Map of remote Callsign to TCP port, e.g. `{cache: 6379}`. Omit if not calling this peer. |
| `exports` | List of local receiving Callsigns offered to this specific peer, e.g. `[api]`. Omit if not serving this peer. |

Both sides must pin each other and match imports to exports. The caller and receiver must belong to the named Wire. No forwarding through a third Host. See [complementary Manifests](networking.md#connect-two-bases).

## Public ingress

Omit `ingress` for private-only Services. Otherwise set `ingress.hosts`, `ingress.routes` (hostname to **Service key**) and optionally `ingress.proxy` (`caddy` or `haproxy`). Choose one path:

- **Host TCP 443:** use automatic TLS, `ingress.tls.cloudflare` for DNS-01 or `ingress.tls.certificate_pem` and `private_key_pem` for a supplied certificate.
- **Outbound Cloudflare Tunnel:** set `ingress.tunnel` to the connector token reference and omit `ingress.tls`. A DNS API token is not a connector token.

`ingress.upstream_only: true` reserves each ingress Host for the agent and a proxy, with remote HTTP backends over iroh. It rejects local workloads and companion requirements. Basedef's managed [Alderson sidecar](#alderson-fields) is an ingress component rather than a workload and may run on an `upstream_only: true` Host while that Host still runs no application containers. Use `proxy: haproxy` for the [two-backend example](load-balancers.md#haproxy-in-upstream-only-mode). Omission preserves mixed placement.

`ingress.tls.cloudflare.manage_dns: true` opts into creating and updating public A/AAAA records for route hostnames. It defaults to `false`, independently of `proxied` and `set_strict`. Read [address discovery, ownership and cleanup](cloudflare.md#manage-public-dns-automatically) before enabling it. A local check doesn't inspect provider records.

### Alderson fields

`ingress.alderson` is experimental since v0.15.0 and **off by default**: omit the whole block to disable it. The CLI, agent and Switchboard must be v0.15.0 or newer on every Host receiving the Manifest, even if that Host does not run ingress. [Upgrade existing Hosts before Apply](upgrading.md#from-v014x-to-v0150).

| Field | Type, default and behavior |
| --- | --- |
| `ingress.alderson.image` | Required string when `alderson` is present. OCI digest-pinned reference such as `registry.example.org/security/alderson@sha256:<64 lowercase hex>` (replace `<64 lowercase hex>` with 64 real lowercase hex digits `0-9a-f`). Repository path components must be lowercase (a registry port such as `:5000` is fine); tag-only references, short digests or uppercase hex fail `manifest check` with `ingress.alderson.image must be pinned to an OCI sha256 digest`. The image must contain `/usr/local/bin/aldersond`, `/models/onnx` (bundle files directly inside) and CPU ONNX Runtime libraries. Public or already-preloaded pinned images come from the Host Engine; private registries must be pre-pulled on every selected ingress Host. |
| `ingress.alderson.mode` | `shadow` (default when omitted) or `enforce`. Any other value (including `block`) or unknown keys under `alderson` fail validation. |

- **Supported ingress paths:** `proxy: caddy` or `haproxy`; direct HTTPS, supplied PEM certificates, Cloudflare proxied DNS (`tls.cloudflare.proxied: true`) or Cloudflare Tunnel (`tunnel`); and `upstream_only: true` (which still requires iroh Wire and no Tunnel on that ingress block). Applies to all hostnames in `ingress.routes` on selected `ingress.hosts`, not per route.
- **Placement and isolation:** one sidecar container per selected ingress Host. Dedicated or `upstream_only: true` ingress Hosts can run it and still run **no application Service or accessory containers**. The sidecar has no Docker socket, no published host ports and Docker network `none` (loopback only). basedef stages its bridge binary from the enrolled agent into a sidecar-only runtime volume and mounts only the socket volume (`bd-<base>-alderson-check` at `/basedef-inspect`) **read-only** into the proxy; only proxy and sidecar share `/basedef-inspect/check.sock`. Sidecar rootfs is read-only with all Linux capabilities dropped and a 768 MiB memory limit. No Envoy is deployed.
- **Input scope and privacy:** the proxy sends `GET /{shadow|enforce}?method=...&path=...&route=...&client=...` over the Unix socket with individually URL-encoded values: HTTP method, URL path **without query string**, configured route hostname and already-normalized trusted direct/Cloudflare client IP. No headers, cookies, bodies or query strings cross; the check never modifies the application request. Scores and state stay on the Host with no external uploads or outbound hooks. Wire traffic, non-proxy traffic and Cloudflare edge-cached responses are not scanned.
- **Modes, failures and state:** `shadow` queues blindly without waiting on inference and never blocks. `enforce` denies only an actual sidecar HTTP 403 and **fails open** (forwards the request) on timeout, overload or sidecar down, recording the error reason in proxy and sidecar logs. Entity state is local to each sidecar on each ingress Host and resets when the sidecar container is replaced (on an `image` change or agent upgrade that re-stages the bridge, or disable/re-enable), not on a `mode` toggle.
- **Apply, sync and disruption:** `manifest apply` on selected ingress Hosts sets desired config; `ingress sync` reconciles installed config without uploading local YAML. First enable or disable adds/removes the proxy's read-only mount and can replace the proxy and briefly interrupt the Host listener. `mode` toggles hot-reload.
- **Not an auth boundary:** neither a WAF nor an authentication/authorization substitute. Path-only metadata cannot see query strings, bodies or headers, and timeout/overload failures let requests through. No latency, throughput or detection-rate guarantees. Pin upstream Git commit, weights revision, image digest and trusted registry; package and evaluate in `shadow` first.

See [Ingress and certificates](ingress.md) for remote backends, Cloudflare source checks, certificate renewal and the full [Alderson packaging, verification and removal procedure](ingress.md#experimental-alderson).

## Readiness and rollout

| Field | Default | Meaning |
| --- | --- | --- |
| `health.path` | omitted | Check HTTP GET for 2xx without following redirects. Must start with `/` and requires `port`. Without a path, use TCP if a port is set. |
| `health.timeout` | `60` | Positive seconds for all candidates on one Host to pass. Also the continuous failure window for a running Service replica. |
| `health.interval` | `1` | Positive seconds between candidate readiness attempts, not the live polling schedule. |
| `health.on_failure` | `restart` for Services, `none` for accessories | [Live recovery](health.md): `restart` the failed replica, `rollback` the Service on this Host, or `none` to monitor only. Accessories allow only `none`. |
| `boot.limit` | `1` | Maximum parallel Hosts per rolling batch; positive integer. |
| `boot.wait` | `0` | Seconds between batches. |
| `boot.drain` | `5` | Seconds after routing away before stopping old Service containers. Not a guarantee that long requests have finished. |
| `boot.stop_timeout` | `10` | Seconds allowed for Docker to stop a container. |
| `boot.retain` | `3` | Releases retained per workload per Host, **including the current one**. `1` removes rollback history. |

A container must also be running, not restarting, and healthy if its image declares a Docker health check. A worker without a port or image health check has only the running-state gate. A successful `manifest check` is not a readiness check.

## Builder

For a monorepo Dockerfile, remote builder and registry cache, see [Buildx examples](builders.md). For placement order, downtime and probe timing, see [rollouts](rollout.md).

```yaml
builder:
  context: ./api
  dockerfile: ./api/Dockerfile
  platforms: [linux/amd64, linux/arm64]
  target: runtime
  remote: multiarch
  args: {PROFILE: production}
  cache_from: type=registry,ref=registry.example.org/team/api:buildcache
  cache_to: type=registry,ref=registry.example.org/team/api:buildcache,mode=max
```

`context` defaults to `.`. `dockerfile`, `target`, `remote` (an existing Buildx builder name), `cache_from` and `cache_to` map to `--file`, `--target`, `--builder`, `--cache-from` and `--cache-to`. `platforms` becomes a comma-separated `--platform`; `args` becomes repeated `--build-arg`. Do not pass secrets through build arguments. The builder must already support the requested platforms.

## Destinations and YAML reuse

`basedef -c config/app.yaml -d prod manifest check` requires `config/app.yaml` and `config/app.prod.yaml`. The second file recursively merges mappings and **replaces lists and scalar values**. A missing overlay is an error. YAML anchors and `<<` merges are evaluated separately inside each file; they cannot cross files. Use `x-` sections to share settings, as in the example Base.

An overlay that changes only `base` still inherits addresses, registry paths and explicit volume names. Set those intentionally. `-d` selects a file, not an access boundary. Before any remote change, check the effective Base, placements and routes with the exact `-c` and `-d` you intend to use.
