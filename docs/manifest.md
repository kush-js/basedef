# Manifest reference

[Docs](README.md) · [Example Base](examples/basedef.yml) · [Example overlay](examples/basedef.prod.yml)

Read from `basedef.yml` by default. Run commands from the project root: `-c` changes the Manifest path, not the working directory used for builds, hooks, pins and dotenv files. `basedef manifest check` validates the merged structure. `basedef manifest` prints the normalized local configuration, **not** the live Host snapshot. Clear values, addresses and secret reference names are visible.

## Minimal shape

```yaml
base: shop
hosts:
  edge: {address: local}
services:
  api:
    hosts: [edge]
    artifact: nginx:alpine
    port: 80
```

`base` and a nonempty `hosts` map are required. YAML field names are strict. Unknown keys are errors except for top-level `x-` extensions, which are removed after YAML merges. Use lowercase DNS labels (letters, digits, internal hyphens) for the Base, Hosts, workload names, Callsigns and destination. The Base is limited to 50 characters; other labels to 63.

## Top-level keys

| Field | Purpose and default when omitted |
| --- | --- |
| `base` | Environment identifier. Namespaces agent resources and selects the public pin file. |
| `sites` | Map of Site names to optional `provider` and `region` strings. Descriptive grouping, not scheduling. |
| `hosts` | Map of logical Host names to the connection/placement settings below. |
| `services` | Application and worker map. Empty by default. |
| `accessories` | Independently managed workload map. Empty by default. Names cannot overlap Services. |
| `env` | Defaults inherited by Services only. See [secret sources](secrets.md). |
| `boot` | Host batching, drain, stop and retention settings. |
| `registry` | Optional `server` (hostname with optional port, no scheme), `username` and `password` reference. All three required together. [Registry behavior](deployments.md#registry-access). |
| `control` | `transport` and `policy.controllers` / `policy.github`. [Access reference](control-and-ci.md). |
| `wire` | Private transport and peer identities; defaults to `iroh`. [Wire fields](networking.md). |
| `ingress` | Optional public routing. No ingress by default. Once enabled, defaults to Caddy. [TLS and tunnel fields](ingress.md). |
| `secrets` | Optional `env_file`, `provider`, `onepassword`. No default manager. [Reference syntax](secrets.md). |
| `aliases` | Map of command names to argument lists. See [CLI aliases](commands.md#aliases). |

### Hosts and placement

| Field | Meaning |
| --- | --- |
| `hosts.<host>.address` | `local` for the operator's Docker context, otherwise an SSH destination such as `deploy@edge.example.org`. Needed for bootstrap and Docker-based control. An enrolled iroh client can use pins alone. |
| `site` | Existing key in `sites`; filter with `--site`. |
| `tags` | List of strings; filter with `--tag`. Default `[]`. |
| `endpoint` | Pinned iroh control public key. Normally filled from `.basedef/<base>.pins.yml`; do not reuse a Wire key. |

Explicit `endpoint` and `wire.peers` entries win over the corresponding saved pins. Filters intersect: `--host edge,worker --site west --tag gpu` selects only Hosts satisfying all three predicates. A Service is deployed only on the intersection with its `hosts` list. `manifest apply` sends a complete Manifest to that subset, not a stripped-down Manifest.

### Services and accessories

Use these fields under `services.<name>` or `accessories.<name>`. No shorthand `host:` or `image:` keys. A Service can be a background worker without a `port`.

| Field | Type and behavior |
| --- | --- |
| `hosts` | Required nonempty list of distinct known Hosts. Order determines a workload's rollout batches. |
| `artifact` | Required repository, optionally tagged or pinned by digest. Include the registry host in the image path; `registry.server` is not prepended. |
| `callsign` | Defaults to the workload key. Must be unique across both maps. `localhost` and the prefix `bd-<base>-` are reserved. |
| `port` | Container TCP port `1–65535`. Enables `<callsign>.wire:<port>`. Does not publish the port on the Host. |
| `replicas` | Positive number **per Host**; default `1`. Accessories must use `1`. |
| `cmd` | List of arguments replacing Docker `Cmd`, not the entrypoint. Use an explicit shell only if the image provides it. |
| `user` | Docker user string such as `"1000:1000"`. Use a numeric UID for mounted secrets. |
| `cpus` / `memory` | Optional positive CPU count (fractional allowed) and memory limit in **bytes**. Docker may enforce further minimums. |
| `volumes` | List of Docker bind specifications, e.g. `shop-data:/data` or `/srv/assets:/assets:ro`. Host paths refer to each target, not the operator. |
| `labels` | String map. `basedef.*` is reserved. |
| `logging` | Docker `driver` and optional `options` string map. Example: `{driver: json-file, options: {max-size: "10m", max-file: "3"}}`. Use a driver supporting Docker log reads. |
| `health` | Optional HTTP path and readiness timing below. |
| `env` | `clear` string map, `secret` list or reference map, `files` reference map. Local entries override inherited names in the same map. Do not mix clear and secret definitions for the same variable. |
| `builder` | Buildx settings below. Accessories use prebuilt images; the `build` commands target Services. |

### Readiness and rollout

| Field | Default | Meaning |
| --- | --- | --- |
| `health.path` | omitted | Check HTTP GET for 2xx without following redirects. Must start with `/` and requires `port`. Without a path, use TCP if a port is set. |
| `health.timeout` | `30` | Positive seconds for all candidates on a Host to pass. |
| `health.interval` | `1` | Positive seconds between readiness attempts. |
| `boot.limit` | `1` | Maximum parallel Hosts per rolling batch; positive integer. |
| `boot.wait` | `0` | Seconds between batches. |
| `boot.drain` | `5` | Seconds after routing away before stopping old Service containers. Not a guarantee that long requests have finished. |
| `boot.stop_timeout` | `10` | Seconds allowed for Docker to stop a container. |
| `boot.retain` | `3` | Releases retained per workload per Host, **including the current one**. `1` removes rollback history. |

A container must also be running, not restarting, and healthy if its image declares a Docker health check. A worker without a port or image health check has only the running-state gate. A successful `manifest check` is not a readiness check.

### Builder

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
