# Ingress and certificates

[Docs](README.md) · [Wire](networking.md) · [Secret references](secrets.md)

Omit `ingress` for private-only Services. Otherwise set `ingress.hosts` to a nonempty list of distinct **Host keys** and `routes` to a map of **public hostname → Service key**. A route cannot target an accessory, a URL or a portless worker. Names must be lowercase DNS names, not IPs, wildcards, paths or names with ports. Ingress configuration applies to the whole Base, not separately to each route.

| Use case | Host listener | Certificate management |
| --- | --- | --- |
| Direct, one Host | TCP 443 | Let's Encrypt TLS-ALPN-01 |
| Cloudflare DNS, proxied or DNS-only | TCP 443 | Agent-managed Let's Encrypt DNS-01 |
| Existing certificate | TCP 443 | You rotate the PEM chain and private key |
| Cloudflare Tunnel | Private loopback only | Cloudflare edge TLS and encrypted outbound connector |

Both `proxy: caddy` (default) and `proxy: haproxy` support these paths. The Service port is never published. WireGuard direct mode may separately require inbound UDP. An [experimental Alderson sidecar](#experimental-alderson) is off by default and works with either proxy on builds that include it.

**Choose by how traffic reaches the Host.** If Cloudflare can connect directly to your proxy on TCP 443, use [orange cloud](#cloudflare-proxy-orange-cloud). If the provider terminates TLS before your proxy or you want no inbound application ports, use [Tunnel](#cloudflare-tunnel). Both can use a proxied public hostname, but the origin connections and credentials differ.

Follow the full procedure for [issuing or rotating a certificate](certificates.md), [Cloudflare DNS-01 or Tunnel](cloudflare.md), or [running a dedicated load balancer](load-balancers.md).

## Direct HTTPS

```yaml
ingress:
  proxy: caddy
  hosts: [api]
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
  hosts: [api]
  routes: {api.example.org: api}
  tls:
    email: ops@example.org
    cloudflare:
      zone_id: 0123456789abcdef0123456789abcdef
      token: env://CF_API_TOKEN
      proxied: true
      set_strict: false
```

1. Substitute the zone's 32-digit hex ID and a token reference. [Scope the token to this zone](cloudflare.md#cloudflare-token-permissions) with **DNS Edit** for challenge records and **Zone Settings Read** for the SSL audit. The agent calls Cloudflare directly; it cannot use a CLI login on your workstation. For `env://CF_API_TOKEN`, pass `--env CF_API_TOKEN` on first enrollment of each ingress Host. Alternatively use `token: dotenv://CF_API_TOKEN` and supply the value in the [destination's secrets file](secrets.md#start-with-an-env-file) before Apply. Keep credentials available for renewals. Do not put this token in the Service environment.
2. The agent publishes temporary TXT records, checks propagation, completes DNS-01 and removes its proofs. Both engines use this same certificate path. Public A/AAAA records remain manual unless you explicitly enable [managed DNS](cloudflare.md#manage-public-dns-automatically) with `manage_dns: true`. No Caddy DNS plugin is required.
3. With `proxied: true` (default in `cloudflare`), the proxy restricts connections to Cloudflare addresses and checks visitor headers. The agent audits the zone's SSL mode after activation. That audit is not a public request or an origin handshake. Staging is rejected. Ensure the origin sees the Cloudflare source, not an intervening load balancer. Check any per-hostname SSL overrides separately.

**`set_strict: true` authorizes a zone-wide SSL change.** It needs Zone Settings Edit. Check every other origin first. By default basedef reports an unsafe mode rather than changing it. Cloudflare Flexible is not suitable for this HTTPS-only origin. Read [Full (strict) requirements](https://developers.cloudflare.com/ssl/origin-configuration/ssl-modes/full-strict/).

For a **DNS-only** Cloudflare record, set `proxied: false` and omit `set_strict`. The agent still uses DNS-01 but does not require Cloudflare visitor headers or audit the SSL setting. Use one zone that can serve all challenge names. `proxied` selects the proxy's trust policy. It also sets Cloudflare's record proxy status **only when `manage_dns: true`**. Don't turn it off to work around a rejected source or a certificate error.

## Use a supplied certificate

```yaml
ingress:
  proxy: haproxy
  hosts: [api]
  routes: {api.example.org: api}
  tls:
    certificate_pem: deadbolt://production/origin/fullchain
    private_key_pem: deadbolt://production/origin/key
```

Use **both** references, a leaf-first PEM chain and its unencrypted matching private key. Omit `email`, `staging` and `tunnel`. Wildcard SANs and additional names are allowed on the certificate, but every route must be covered. basedef checks the key, dates and names; client trust in the issuer is your responsibility.

For a Cloudflare Origin CA certificate, also retain `tls.cloudflare` with `proxied: true` and the SSL audit token. Custom PEMs bypass ACME and don't require DNS Edit unless you opt into address management. Browsers do not ordinarily trust that CA for direct requests.

You own renewal. Update both source values, apply changed references or dotenv snapshots, then run `basedef ingress sync`. A mismatched pair is rejected before replacing the serving certificate. Remove both references to return to automatic issuance.

## Cloudflare Tunnel

```yaml
ingress:
  hosts: [api]
  routes: {api.example.org: api}
  tunnel: dotenv://TUNNEL_TOKEN
```

Create a remotely managed tunnel in Cloudflare and set the public hostname's origin to **`http://127.0.0.1:8080`**, preserving the original Host. Put the connector token in the chosen secret source. Do not include `tls`. The connector joins the selected proxy's network namespace, so this loopback address is between containers, not the Host's loopback. The proxy still balances and checks the upstreams.

Use the **Tunnel connector token**, not a DNS API token. For the [production overlay](examples.md#add-a-production-destination), put `TUNNEL_TOKEN` in `basedef/secrets.prod` and use `-d prod` throughout. Allow [outbound TCP and UDP 7844](https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/configure-tunnels/tunnel-with-firewall/). Redirect HTTP visitors to HTTPS at the edge. Requests forwarded as HTTP are rejected with 403.

Don't point `cloudflared` at a `proxied: true` origin on port 443. The connection comes from the connector, not from a Cloudflare edge address, so the origin rejects it. A healthy connector alone doesn't prove the application route works.

## Placement, switching and verification

For a [dedicated HAProxy Host with two private API Hosts](load-balancers.md#haproxy-in-upstream-only-mode), set `ingress.upstream_only: true`, `ingress.proxy: haproxy` and keep all workloads off the ingress Hosts.

For a local backend on each ingress Host, a Service `port` is enough; a Callsign is optional. To use a **remote** backend, explicitly give the Service a Callsign and port on a [Wire](networking.md#addressing-and-traffic). For example, to dedicate `front` to ingress, set `ingress.hosts: [front]` and place `api` on `[api-1, api-2]` with `callsign: api` and `port: 3000` on the default Wire. Keep `routes: {api.example.org: api}`: the public hostname still maps to the **Service key**, not its Wire address.

The proxy reaches ready local replicas directly and remote placements through the agent. Configure a real HTTP health path so a probe tests the remote application, not just the local TCP listener. For multiple ingress Hosts use DNS-01, supplied PEMs or a tunnel. Provide external traffic steering or failover; the Manifest does not create an external load balancer.

After reviewing and applying the Manifest and deploying `api`, check the selected ingress Host (`api` in the examples above, or `front` for dedicated ingress). Use the same destination throughout. Replace the example hostname and health path with your own.

```sh
basedef status api
basedef --host api ingress sync
basedef --host api ingress logs --lines 50
curl -fsS https://api.example.org/health
```

`ingress sync` reconciles the installed configuration. It doesn't upload local edits or new dotenv values; those need `basedef manifest apply`. Check for the expected application response, not just a successful TLS handshake. For Tunnel, also inspect `basedef --host api ingress logs --tunnel --lines 50`.

With Cloudflare, the public client sees the **edge** certificate. For an orange-cloud origin check Full (strict), the Host's proxy logs and the public response together. A direct request from a laptop is expected to fail the source check. For a direct or DNS-only origin using a publicly trusted certificate, test a specific Host with `curl --resolve api.example.org:443:ORIGIN_IP https://api.example.org/health`. Substitute its actual IP. This preserves the hostname and TLS verification.

A normal change reloads checked configuration in place. Changing `ingress.proxy` or the port binding can interrupt traffic: only one container can own Host TCP 443. The agent retains the previous container until activation and tries to restore it on failure. Plan a maintenance window for provider switches, especially with fresh ACME issuance.

## Experimental Alderson

`ingress.alderson` runs one managed [Alderson](https://github.com/divergentlabsxyz/alderson) CPU ONNX sidecar per selected ingress Host to inspect request metadata before forwarding to a configured route. It is **off by default**: omit `ingress.alderson` and there is no sidecar container, no socket mount in the proxy, no scanning and no sidecar network.

**Availability.** Use v0.15.0 or newer on the CLI, agent and Switchboard of every Host receiving a Manifest with `ingress.alderson`, even if only an ingress Host will run the sidecar. Older agents and Switchboards reject that field. On existing Bases, follow the [coordinated upgrade](upgrading.md#from-v014x-to-v0150) before editing or applying the Manifest. `host upgrade` alone intentionally leaves a separate Switchboard in place.

Alderson upstream describes its model and sidecar as a research preview. It is **not a WAF and not an authentication or authorization boundary**. Keep application authentication, authorization, input validation, parameterized queries, TLS and any full WAF you rely on.

### Package a self-contained image

basedef does not publish a prebuilt Alderson image for this feature. Build your own from pinned upstream sources, push it to a trusted registry and pin the result by digest.

The image contract basedef relies on is:

- `/usr/local/bin/aldersond`: the native Rust sidecar binary, built for the ingress Host's Linux architecture (`amd64` or `arm64`).
- `/models/onnx`: the ONNX bundle **directly in this directory** — `manifest.json`, `tokenizer.json`, `encoder.onnx`, `encoder_int8.onnx` and `state_step.onnx` — so `manifest.json` is at `/models/onnx/manifest.json`, **not** `/models/onnx/onnx/manifest.json`.
- CPU ONNX Runtime dependencies: `libonnxruntime.so*` installed where the dynamic loader finds them (upstream installs into `/usr/local/lib`, runs `ldconfig` and sets `ORT_DYLIB_PATH=/usr/local/lib/libonnxruntime.so`).

Upstream's [`deploy/Dockerfile.rust`](https://github.com/divergentlabsxyz/alderson/blob/main/deploy/Dockerfile.rust) builds `aldersond` in release mode on `rust:1-bookworm` and produces a `debian:bookworm-slim` runtime with ONNX Runtime downloaded from GitHub releases at **image build time** (`ARG ORT_VERSION=1.22.0` in the Dockerfile). It supports both `linux/amd64` (`x64` runtime, `TARGETARCH=amd64`) and `linux/arm64` (`aarch64` runtime, `TARGETARCH=arm64`). Three gaps matter for packaging:

1. **Set `ORT_VERSION` explicitly for your pinned commit; do not assume the `1.22.0` Dockerfile default is compatible or incompatible.** At upstream commit `99fdfd34c02b822418860ffc4a9e75ec4c1eb10d`, `rust/aldersond/Cargo.toml` pins `ort = "2.0.0-rc.15"` with `default-features = false` and `features = ["load-dynamic", "std"]`: `aldersond` loads `libonnxruntime.so` dynamically at process start (`ORT_DYLIB_PATH`) rather than downloading or statically linking ONNX Runtime. `ort` rc.15's documentation targets ONNX Runtime 1.31 while `load-dynamic` may work with an older ONNX Runtime ABI, depending on which symbols and API version `aldersond` exercises. The example below uses **`ORT_VERSION="1.31.0"`**: `1.31.0` matches the ONNX Runtime target documented for `ort` rc.15 and its `microsoft/onnxruntime` GitHub release publishes both `onnxruntime-linux-x64-1.31.0.tgz` and `onnxruntime-linux-aarch64-1.31.0.tgz` (verified through the GitHub release API). Pass it explicitly via `--build-arg ORT_VERSION="$ORT_VERSION"` rather than relying on the `1.22.0` default. If you change `ALDERSON_GIT_REV` to a different upstream commit, re-check that commit's locked `ort` version and verify your chosen `ORT_VERSION` (numeric version without leading `v`) with the offline inference check in step 5 below.
2. `Dockerfile.rust` does **not** copy model files into `/models/onnx`; weights live separately in the Hugging Face repo [`divergentlabs/alderson`](https://huggingface.co/divergentlabs/alderson) under `onnx/`.
3. Its default `ENTRYPOINT` passes Envoy-oriented HTTP/gRPC port flags and optional alert webhooks exist upstream. basedef uses `/usr/local/bin/aldersond`, `/models/onnx` and the CPU ONNX libraries with its own seeded bridge invocation; it does not use Envoy, does not download models on the Host and configures no outbound alert hooks.

Transform the Hugging Face layout into `/models/onnx` by downloading only the five files from `onnx/` into a local `onnx/` folder and copying that folder's contents to `/models/onnx/` (skip `alderson-v1.safetensors` and repository documentation, which the Rust sidecar does not load).

#### Exact packaging example

Run this on your workstation (Linux shell, or equivalent environment with `git`, `curl`, `jq`, `sha256sum` and Docker Buildx; on macOS use GNU coreutils `gsha256sum` or `shasum -a 256 -c`). No Hugging Face or GitHub token is needed for the public downloads, and no secrets belong in this script. Build needs internet access for Rust crates and the ONNX Runtime tarball; the resulting image is self-contained.

First look up candidate revisions and review them, then pin the full commit IDs:

```sh
# Lookup only: review these moving branch heads, then pin full commit IDs below.
git ls-remote https://github.com/divergentlabsxyz/alderson.git refs/heads/main
curl -fsSL https://huggingface.co/api/models/divergentlabs/alderson | jq -r .sha
```

The example below already pins the upstream Git commit and Hugging Face weights commit observed when this guide was written; you can keep them for an exact reproduction or substitute newer commits you have reviewed (full 40-character hex IDs from the lookup above, never `main`). Keep `ORT_VERSION="1.31.0"` for the pinned commits above (or substitute another ONNX Runtime release you verified for a different Git commit), and set `REGISTRY` to a trusted registry you can push to and `PLATFORM` to your ingress Host CPU architecture (`linux/amd64` or `linux/arm64`):

```sh
set -eu
ALDERSON_GIT_REV="99fdfd34c02b822418860ffc4a9e75ec4c1eb10d"
MODEL_REV="a46d307c83140c455e5c640241f201c962e43689"
ORT_VERSION="1.31.0"                         # verified release for pinned commit; re-check if Git pin changes
REGISTRY="registry.example.org/security"     # trusted registry you control
PLATFORM="linux/amd64"                       # or linux/arm64, matching ingress Hosts

# 1. Upstream source at an exact Git commit; refuse if HEAD differs.
git clone https://github.com/divergentlabsxyz/alderson.git alderson-src
git -C alderson-src checkout --detach "$ALDERSON_GIT_REV"
test "$(git -C alderson-src rev-parse HEAD)" = "$ALDERSON_GIT_REV"

# 2. ONNX bundle at an exact weights revision, verified against manifest.json SHA-256.
#    Files land directly in bundle/onnx (the future /models/onnx contents).
mkdir -p bundle/onnx
for f in manifest.json tokenizer.json encoder.onnx encoder_int8.onnx state_step.onnx; do
  curl -fsSL "https://huggingface.co/divergentlabs/alderson/resolve/${MODEL_REV}/onnx/${f}" \
    -o "bundle/onnx/${f}"
done
(cd bundle/onnx && jq -r '.sha256 | to_entries[] | "\(.value)  \(.key)"' manifest.json | sha256sum -c -)
# Expect OK for encoder.onnx, encoder_int8.onnx, state_step.onnx and tokenizer.json.
# manifest.json itself is pinned by the Hugging Face commit above and carries the hashes.

# 3. Build upstream deploy/Dockerfile.rust unchanged (passing ORT_VERSION explicitly),
#    then layer /models/onnx on top.
docker buildx build --platform "$PLATFORM" \
  -f alderson-src/deploy/Dockerfile.rust \
  --build-arg ORT_VERSION="$ORT_VERSION" \
  -t alderson-base:local --load alderson-src

printf 'FROM alderson-base:local\nCOPY onnx/ /models/onnx/\n' > bundle/Dockerfile
TAGGED="$REGISTRY/alderson:preview-$ALDERSON_GIT_REV"
docker buildx build --platform "$PLATFORM" -t "$TAGGED" --load bundle

# 4. Check the three contract pieces exist where expected. Prints the binary, the
#    shared library, and the five bundle files directly inside /models/onnx.
docker run --rm --platform "$PLATFORM" --entrypoint /bin/ls "$TAGGED" -l \
  /usr/local/bin/aldersond /usr/local/lib/libonnxruntime.so /models/onnx

# 5. Offline smoke test: load ONNX Runtime and /models/onnx, verify SHA-256 and run
#    real ONNX inference (--bench runs before any port bind or hook setup and exits).
#    With --network none it cannot reach the network; nonzero exit stops the script.
docker run --rm --network none --platform "$PLATFORM" \
  --entrypoint /usr/local/bin/aldersond "$TAGGED" \
  --bundle /models/onnx --precision default --bench --bench-iters 5 --threads 1 --workers 1

# 6. Push (the tag is transport only) and read the immutable digest.
docker push "$TAGGED"
docker buildx imagetools inspect "$TAGGED"
docker inspect --format '{{index .RepoDigests 0}}' "$TAGGED"
```

Step 5 is what proves your chosen `ORT_VERSION` works with this `aldersond` build and bundle: it exits nonzero on a missing/incompatible `libonnxruntime.so` symbol or version, bad `/models/onnx` path, SHA-256 mismatch or ONNX session/inference failure, and only prints its benchmark JSON if all of those succeeded. Treat the timing numbers it prints as a smoke test on your workstation, not as production latency or throughput figures. If `arm64` is a target platform, run step 5 on an `arm64` Host (or with working binfmt/QEMU emulation) too, since cross-built `arm64` binaries cannot execute natively on an `amd64` workstation without emulation.

Copy the resulting `registry.example.org/security/alderson@sha256:<64 hex>` reference (repository plus `@sha256:` plus the 64 lowercase hex `Digest` from `imagetools inspect`, or the `RepoDigests` entry from `docker inspect`) into `ingress.alderson.image`. Never put `:preview-...` or `:latest` in the Manifest.

You now have four independent pins: upstream Git commit (`ALDERSON_GIT_REV`), weights revision (`MODEL_REV`), image digest (`@sha256:...`) and a registry namespace you trust (`REGISTRY`). Optionally also pin base image digests and `ORT_VERSION` inside your build for stricter build reproducibility; review upstream license notices when redistributing images.

`--load` loads a single platform into your local Docker Engine. If your selected `ingress.hosts` are all one architecture, one single-platform digest is enough because `ingress.alderson.image` is one value shared by all of them. For mixed `linux/amd64` and `linux/arm64` ingress Hosts, run the build steps sequentially per platform with distinct local base tags (for example `alderson-base:amd64` and `alderson-base:arm64`, updating the `FROM` line of `bundle/Dockerfile` to match each pass), distinct pushed tags and an offline step 5 run for each architecture, push both, then combine them into one multi-arch reference and pin the multi-arch digest:

```sh
docker buildx imagetools create -t "$REGISTRY/alderson:multi-$ALDERSON_GIT_REV" \
  "$REGISTRY/alderson:preview-$ALDERSON_GIT_REV-amd64" \
  "$REGISTRY/alderson:preview-$ALDERSON_GIT_REV-arm64"
docker buildx imagetools inspect "$REGISTRY/alderson:multi-$ALDERSON_GIT_REV"
```

At startup `aldersond` verifies bundle SHA-256 checksums from `manifest.json` (for the active precision's encoder plus `state_step` and `tokenizer`) and fails to start on mismatch. Keep `--skip-sha256` out of any custom invocation.

### Enable, switch mode or disable

Replace `<64 lowercase hex>` with your pushed 64-character lowercase hex digest (`0-9a-f`), not literal angle brackets:

```yaml
ingress:
  proxy: haproxy            # caddy (default) or haproxy
  hosts: [front]            # selected ingress Host keys
  routes:
    api.example.org: api
  alderson:
    image: registry.example.org/security/alderson@sha256:<64 lowercase hex>
    mode: shadow            # shadow (default) or enforce
```

- `image` is required whenever `alderson` is present. It must be an OCI digest-pinned reference: lowercase repository path components (a registry port such as `registry.example.org:5000/...` is fine), `@sha256:` and exactly 64 lowercase hex digits. Tag-only images, short digests or uppercase hex digests fail `manifest check`. Local `manifest check` checks this format only — it does not contact the registry, pull the image or inspect `/models/onnx` inside it.
- `mode` is optional and defaults to `shadow`. The only accepted values are `shadow` and `enforce` (`block` is rejected). Unknown keys under `alderson` are rejected. An empty `alderson: {}` is invalid because `image` is missing: omit the whole `alderson` key to disable.
- `ingress.alderson` applies to every configured hostname in `ingress.routes` on the selected `ingress.hosts`, like the rest of `ingress`; it is not configured per route. Remote backends still need a Callsign as described in [Placement](#placement-switching-and-verification).
- Supported combinations: `caddy` or `haproxy`; direct HTTPS, supplied PEM certificates, Cloudflare proxied DNS (`tls.cloudflare.proxied: true`) or Cloudflare Tunnel (`tunnel`); and `upstream_only: true` (which keeps its existing rules: iroh Wire transport and no Tunnel on that same ingress block).
- **Dedicated ingress Hosts:** a dedicated `front` Host — including `upstream_only: true` — can run managed Alderson alongside the agent, Switchboard and proxy (plus `cloudflared` when a Tunnel is configured) and still runs **no application Service or accessory containers**. The `upstream_only` placement guard continues to reject local workloads and Deadbolt companion requirements; the Alderson sidecar is a managed ingress component, not a workload, Callsign or Wire peer.
- **Container isolation and pull behavior:** the sidecar (`bd-<base>-alderson`) has **no Docker socket**, publishes **no host ports** and runs with Docker network **`none`** (loopback only), a **read-only root filesystem**, **all Linux capabilities dropped**, `no-new-privileges`, a **768 MiB memory limit** and a **128 PID limit**. Its container logs use Docker's `local` driver capped at three 10 MB files (`non-blocking`). It cannot reach the internet, Cloudflare, Wire peers or application containers over IP networking, and nothing needs to reach its IP. basedef overrides the image's `ENTRYPOINT` with its own staged bridge; upstream's `8080`/`50051` `EXPOSE` and `ENTRYPOINT` settings do not apply. Docker checks the Host Engine for the pinned `image` first and uses it directly if already present; otherwise Docker performs an **anonymous pull** (`docker pull` with no registry credentials) of a public digest. For a **private registry, pre-pull** the exact digest-pinned `image` on every selected ingress Host before Apply or sync (for example `docker login` and `docker pull` of that full `@sha256:...` reference with plain Docker on the Host) so it is already in the local Engine. basedef does not pass registry credentials or download models at run time.

Apply and reconcile commands have distinct jobs:

- `basedef manifest apply` uploads the complete local Manifest and dotenv values to the selected enrolled Hosts and sets desired configuration there, reconciling applicable ingress. Select the ingress Hosts you intend to update (for example `--host front` or `--host front-a,front-b`); Apply on a subset leaves other Hosts' installed Manifests untouched. Apply requires unscoped `admin` or Docker admin access.
- `basedef ingress sync` reconciles from the Manifest **already installed on the Host**. It never uploads local YAML edits. Use it after pre-pulling a private image on the Host, or to reconcile installed settings after an interrupted or drifted sync. It also requires administrative access.

Disruption and replacement rules:

| Change | Effect |
| --- | --- |
| First enable or final disable (or adding/removing `ingress` altogether) | Adds or removes the proxy's read-only `/basedef-inspect` socket-volume mount and can **replace the proxy container and briefly interrupt the Host listener** (TCP 443, or the loopback listener behind a Tunnel). Plan a maintenance window as you would for an `ingress.proxy` or port change. |
| `mode` toggle (`shadow` ↔ `enforce`) | **Hot-reloads** checked proxy configuration in place without replacing the proxy or dropping the listener, and leaves the running sidecar container (and its warm state) in place. |
| `image` digest change or agent upgrade (sidecar replacement) | Stops the old sidecar and starts a replacement sidecar container (an agent upgrade also re-stages the bridge binary from the new agent executable). Local per-Host model state **resets on replacement**. There is a brief sidecar gap while the new container loads its model; `enforce` fails open during it. If the candidate fails its readiness check, the previous sidecar container is restarted and the error is reported. |

**Model readiness gate before proxy switch.** On enable or sidecar replacement, `ingress.alderson` reconciles the sidecar *before* installing proxy changes: basedef stages the bridge from the enrolled agent binary into a sidecar-only runtime volume, starts the sidecar and polls its model health check (through `/basedef-inspect/check.sock` to `aldersond` loopback `/healthz`) for up to **30 seconds**. Only after the model is loaded and healthy does proxy configuration activation proceed. If the image is wrong (wrong CPU architecture, missing `/models/onnx` files, bad checksums or incompatible `ORT_VERSION` libraries), Apply or sync fails with `Alderson did not load its model; check the pinned image and sidecar logs` without switching proxy config onto a dead sidecar. Check `basedef --host front ingress logs --alderson -n 80` to read the underlying `aldersond`/bridge startup error.

### How checks, modes, state and privacy work

For client requests routed to a configured route backend, the proxy sends a separate `GET` request over the shared Unix socket `/basedef-inspect/check.sock` to the sidecar's bridge:

```text
GET /{shadow|enforce}?method=...&path=...&route=...&client=...
```

Each value (`method`, `path`, `route`, `client`) is URL-encoded individually. Exactly four pieces of request information cross the socket:

1. **`method`:** the HTTP method, such as `GET` or `POST`.
2. **`path`:** the request URL path **without the query string**.
3. **`route`:** the configured route hostname from `ingress.routes` (for example `api.example.org`), not an arbitrary caller-supplied Host header.
4. **`client`:** the already-normalized trusted direct or Cloudflare client IP from the proxy's existing client-IP rules (direct peer address on a direct origin, or the trusted Cloudflare client IP where Cloudflare proxy trust applies), not a raw untrusted header.

Privacy and isolation boundaries:

- **Path-only metadata, never payloads or credentials.** Query strings, headers (including `Authorization`), cookies, and request or response **bodies** never cross the socket to Alderson. Do not expect it to see credentials in query parameters or JSON bodies — they are deliberately excluded.
- **No change to the checked request.** The Unix-socket `GET` is a separate precheck. It does not rewrite the original client request. `enforce` can return a `403` instead of forwarding it to the application.
- **No external uploads and no outbound hooks.** Scores, decisions and entity state stay on that ingress Host. basedef passes no webhook URLs, hook config or alert-upload flags, and the sidecar's `network: none` namespace prevents outbound connections anyway. basedef exports no sidecar inputs or scores to external endpoints.
- **Narrow, immutable mount scope for the proxy.** basedef stages its bridge binary from the enrolled agent executable into a sidecar-only volume mounted at `/basedef-runtime` and sets the container `ENTRYPOINT` to that bridge. The bridge launches `/usr/local/bin/aldersond --bundle /models/onnx --threads 1 --workers 1` as a child process and talks to it over loopback (`127.0.0.1:8080`) **inside the sidecar's `network: none` namespace**. The only path shared between sidecar and proxy is a dedicated named Docker volume (`bd-<base>-alderson-check`) mounted at `/basedef-inspect`: read-write in the sidecar (the bridge binds `/basedef-inspect/check.sock` and sets mode `0666`) and **read-only** (`ro`, with `NoCopy`) in the proxy. The proxy cannot create, modify, rename or replace anything in that mount — its mount scope is narrow and immutable. The bridge binary (`/basedef-runtime`) and model bundle (`/models/onnx`) are **not mounted into the proxy at all**, so model files and bridge contents cannot be read from or altered through a proxy mount either. Only proxy and sidecar mount `/basedef-inspect`: application containers, Switchboard, `cloudflared` and the agent never mount it, and the sidecar never mounts `/var/run/docker.sock`. No Envoy container or configuration is deployed.
- **Local state per ingress Host.** Alderson's streaming per-entity state lives in memory in each `aldersond` process on each ingress Host (keyed per client entity from the normalized client IP, with `tenant_id` set to the route hostname). It is not shared between ingress Hosts (two `front` Hosts build independent state, and a client moving between them starts fresh on the second), is not synchronized over Wire, and **resets when the sidecar is replaced** (on an `image` change, an agent upgrade that re-stages the bridge and replaces the sidecar, a sidecar crash/restart or a disable/re-enable cycle — not on a `mode` toggle). Do not rely on warm state surviving maintenance or restarts.

Mode semantics and failure behavior:

| Mode | Blocking behavior | Queueing, waiting and failures | What gets logged |
| --- | --- | --- | --- |
| `shadow` (default) | **Never blocks.** Requests are always forwarded normally. | Queues blindly **without waiting on inference** (bridge returns immediately once queued into its bounded 128-job queue; scoring runs in one background worker). A slow, overloaded (queue full → non-204), timed-out or down sidecar never delays the request for inference and never denies it. | Shadow `auto_block`/`incident_page`/`verify` findings appear in sidecar logs (`alderson_finding` JSON with `"blocked":false`); HAProxy `alderson=` shows `checked` when queued and `unavailable` when not accepted; Caddy JSON access logs add `"alderson":"degraded"` (with `alderson_status`) or `"alderson":"unavailable"` on failed checks. |
| `enforce` | Denies **only** on an actual `403` verdict from the bridge (only an Alderson `auto_block` tier produces 403; `incident_page` and `verify` are logged in sidecar logs but never block). Proxy then returns HTTP 403 to the client. An application-generated 403 is still the application's own. | **Fails open** on timeout, overload (128-job queue full → non-204) or sidecar down/unavailable: the request is forwarded to the application instead of denied. Waits are strictly bounded (50 ms bridge-to-scorer timeout and 65 ms bridge verdict timeout inside the sidecar; proxy HTTP check timeout of 85 ms in `enforce` with 15 ms connect/dial timeout on HAProxy and 15 ms dial/header timeout on Caddy, and 15 ms check timeout in `shadow`, with no retries), so a slow sidecar can add up to tens of milliseconds of tail latency before failing open. | HAProxy `log-format` records `status=` and `alderson=` (`blocked` only on actual enforced block, `checked` on non-block verdict, `unavailable` on fail-open/error); Caddy JSON access logs add `"alderson"` on non-clean outcomes (`"blocked"`, `"degraded"` with `alderson_status`, or `"unavailable"`). Sidecar logs record `alderson_finding` (`"blocked":true` only when a verdict is enforced) and `alderson_score_unavailable`/`alderson_score_recovered` on scorer failure/recovery transitions. |

### Baseline performance, failure and security caveats

- **Baseline first, in `shadow`, on your own traffic.** Do not promise or assume latency figures, throughput or detection rates from upstream benchmarks. Upstream publishes research-preview benchmark numbers for its own test harness and inputs; your Host CPU, concurrency, proxy and path-only inputs differ, and model thresholds can change across weights revisions. Measure baseline request latency and Host CPU with Alderson disabled, then with `shadow` on disposable or canary traffic before considering `enforce`.
- **CPU and memory live on the ingress Host.** CPU ONNX inference consumes CPU and RAM on each ingress Host, competing with Caddy/HAProxy, the agent and `cloudflared` — especially on small dedicated `front` machines. `shadow` removes the inline *wait* for inference, not the *CPU cost* of running the model; under sustained load on that Host both proxy and sidecar compete for CPU. The managed sidecar runs `aldersond` with **1 ONNX intra-op thread and 1 worker** and one serialized scoring worker in the bridge (128-job queue, 64 concurrent socket connections, 768 MiB container memory cap). Requests still queued behind a slow scorer time out and fail open rather than piling up unbounded memory, and sustained overload shows up as `unavailable`/fail-open outcomes and dropped queue entries rather than rising request queues. If the model exceeds the 768 MiB limit and is OOM-killed, Docker's `unless-stopped` restart policy restarts the container (reloading the model from scratch and resetting state), and requests fail open while it reloads.
- **Fail-open is a safety default, not continued protection.** In `enforce`, timeouts, overload or a dead sidecar mean requests reach your application **unblocked**. A silent outage of inspection is still an outage of the control. Monitor `ingress logs` and `ingress logs --alderson` for error/fail-open reasons; treat repeated timeout, overload or connection errors as loss of enforcement until resolved.
- **Path-only limits what can be detected.** Because query strings, bodies, headers and cookies never leave the proxy, exploits carried in `?query=...`, POST bodies, JSON fields, cookies or custom headers are **invisible** to this integration. Only method, path, route hostname and client IP — plus the sidecar's per-IP local history — inform a score. Both false negatives and false positives remain possible; never assume a particular attack string will be blocked or that legitimate traffic can never be flagged.
- **Not an authentication boundary.** Anyone bypassing or overloading the sidecar, or sending payloads outside the path, is unaffected by blocking. Authentication, session validation, authorization checks, CSRF defenses and network/source restrictions must continue to enforce access on their own.

Only requests reaching a selected ingress Host's proxy for hostnames in `ingress.routes` are checked. **Nothing scans clients on private Wires**: Switchboard/Wire TCP traffic between Hosts, laptop Wire joins and direct container-to-container calls bypass the proxy and are never inspected. Likewise, **Cloudflare cached responses** served from Cloudflare's edge cache never reach your origin proxy and are not scanned. Proxy-generated backend health probes and requests rejected before a configured route backend (such as an unconfigured hostname returning 404) are not route-inspection events either.

### Verify logs and actual traffic

Use the same selectors and destination throughout. In this example `front` is the selected ingress Host (`ingress.hosts: [front]`) and `api.example.org` routes to an ordinary HTTP `api` Service with `/health` and `/items` endpoints. Replace the hostname and paths with your own.

```sh
# Local validation only (needs the real 64-hex digest, not the placeholder):
basedef manifest check

# Upload desired configuration and reconcile on the selected ingress Host (admin):
basedef --host front manifest apply

# Proxy logs and Alderson sidecar logs (protected read access):
basedef --host front ingress logs -n 80
basedef --host front ingress logs --alderson -n 80
basedef --host front ingress logs --alderson -f -t -n 50   # follow with timestamps; Ctrl-C stops
```

`ingress logs` flag rules:

- Default `ingress logs` reads Caddy or HAProxy. `--tunnel` selects `cloudflared`; `--alderson` selects the managed sidecar. **`--alderson` conflicts with `--tunnel`** and the CLI rejects combining them. Never combine either selector with the other.
- All three accept the normal [log options](commands.md#log-options) (`-f`, `-n`/`--lines`, `-t`/`--timestamps`, `--since` epoch seconds, `--grep` case-sensitive substring) and target selected `ingress.hosts`.
- All three use normal protected read access (`read` scope). As with the other `@...` component logs (`@ingress`, `@cloudflared`, `@switchboard`), a `read` grant must cover the internal component name: an unscoped `read` grant on the Host covers `@alderson`, whereas a grant scoped only to `service: api` or a Deploy-only credential does not. With SSH/Docker admin access on the Host you can also read logs directly through Docker.
- `--alderson` requires `alderson` in the local Manifest; otherwise the CLI fails with `no Alderson sidecar configured`. On an older CLI `--alderson` is an unknown argument.
- Logs stay bounded by what was emitted: because only path and metadata cross the socket, sidecar decisions are about those fields, not headers or bodies. Still treat logs as operational data and review before sharing.

Send real API traffic and compare results, not just TLS handshakes:

```sh
curl -fsS https://api.example.org/health
curl -fsS https://api.example.org/items
# For a direct or DNS-only origin, pin one ingress Host's IP while keeping SNI and Host:
curl -fsS --resolve api.example.org:443:FRONT_ORIGIN_IP https://api.example.org/health
```

- In `shadow`, responses (status codes and bodies) must match normal uninstrumented application behavior: no new 403 denials and no inline scoring wait. Check `ingress logs` for route activity and `ingress logs --alderson` for `aldersond` startup/checksum verification and `alderson_finding` JSON lines (`"tier": ...`, `"route": "api.example.org"`, `"blocked": false`). With HAProxy and Alderson enabled, `frontend web` logs include `status=%ST alderson=%[var(txn.alderson)]`, so each HTTP access line carries `status=` and an `alderson=` outcome token: `checked` (accepted by bridge), `blocked` (enforce denial only) or `unavailable` (check failed, refused or timed out). Where no route check runs (for example unknown-host rejections), HAProxy logs `alderson=-`. On **Caddy**, `ingress logs` emits JSON access entries: failed or refused shadow checks add `"alderson":"degraded"` (plus `"alderson_status"` for bridge non-204 status codes such as `503`, or `"alderson":"unavailable"` when the socket check itself fails/times out).
- In `enforce`, send normal API requests and confirm they still reach `api` and return the application's normal response (`alderson=checked` in HAProxy logs, or no error `alderson` value in Caddy JSON logs). A denial caused by Alderson happens **only** on an actual sidecar block: with HAProxy look for `status=403` together with `alderson=blocked`, and with Caddy look for a JSON access entry with HTTP `status: 403` and `"alderson":"blocked"`, plus a matching `alderson_finding` event with `"blocked":true` and `"tier":"auto_block"` in `ingress logs --alderson`. Other 403 responses can come from your application or existing ingress rules and will not carry the sidecar `blocked` outcome. Timeout/overload/down fail-opens show as `alderson=unavailable` (HAProxy) or `"alderson":"unavailable"`/`"alderson":"degraded"` (Caddy) while the client still gets the app's normal response. Do not use a canned payload and assume it must be blocked. Confirm expected outcomes from your shadow baseline first.
- To verify fail-open and its logging **on a disposable test Host only** (never as a production experiment), stop the sidecar container on the Host (`docker stop bd-<base>-alderson`, replacing `<base>`; `unless-stopped` leaves a manually stopped container stopped), repeat `curl` and confirm requests still succeed. Proxy logs record the failed/unavailable check (`alderson=unavailable` on HAProxy; `"alderson":"unavailable"` in Caddy JSON access logs). While the whole sidecar container is stopped, its bridge is stopped too, so new sidecar bridge logs resume only after restart. Restart on the Host with `docker start bd-<base>-alderson` (or run `basedef --host front ingress sync`, which restarts it and waits for readiness) and confirm sidecar logs show a clean model reload with checksum verification passing and traffic returning to `alderson=checked`.

Plain Docker checks on the ingress Host itself (no cloud provider changes needed) confirm container isolation. Replace `<base>` with your Base name:

```sh
docker ps --filter 'name=bd-<base>-alderson' --format '{{.Names}} {{.Status}} {{.Networks}}'
docker port 'bd-<base>-alderson'    # prints nothing: no host ports published
docker inspect -f '{{.HostConfig.NetworkMode}} rootfs-ro={{.HostConfig.ReadonlyRootfs}} caps={{.HostConfig.CapDrop}} mem={{.HostConfig.Memory}} {{range .Mounts}}{{.Destination}}(RW={{.RW}}) {{end}}' 'bd-<base>-alderson'
# Proxy mount scope (use 'bd-<base>-haproxy' when proxy: haproxy):
docker inspect -f '{{range .Mounts}}{{.Name}} -> {{.Destination}}(RW={{.RW}}) {{end}}' 'bd-<base>-caddy'
```

Expect a running sidecar, an empty `.Networks` column (`network: none` has no IP networks attached), empty `docker port` output, `NetworkMode` `none` and `rootfs-ro=true`. Sidecar mounts are limited to `/basedef-inspect(RW=true)` (the `bd-<base>-alderson-check` socket volume) and `/basedef-runtime(RW=true)` (the bridge volume) — never `/var/run/docker.sock` and never application volumes or `/state`. In the proxy's mount list, `bd-<base>-alderson-check -> /basedef-inspect(RW=false)` appears (read-only); `/basedef-runtime`, `/models` and `/state` are absent from the proxy.

### Remove or disable

To turn blocking off immediately while keeping shadow observation, change `mode: shadow` (or omit `mode`) and run `manifest apply`: this hot-reloads proxy configuration without replacing the listener.

To disable Alderson completely and remove the sidecar and socket mount, delete the entire `alderson:` block from `ingress` in your local Manifest (or from the overlay that set it — remember YAML maps merge across `-d` overlays, so override/remove it in the file that introduced it rather than leaving an empty `alderson: {}`):

```sh
# After removing ingress.alderson locally:
basedef manifest check
basedef --host front manifest apply
basedef --host front ingress logs -n 50
```

On each selected ingress Host the sidecar container is removed, its named socket volume (`bd-<base>-alderson-check`) and container bridge volume are removed, and the proxy mount/config entry is removed; local per-Host sidecar state is discarded with the container. Sidecar carries the labels `basedef.base=<base>` and `basedef.component=alderson`. The first disable can replace the proxy container and briefly interrupt the Host listener — plan a maintenance window on public production Hosts. Confirm removal on the Host with plain Docker and confirm normal API traffic still works:

```sh
# On the ingress Host: expect no container and no socket volume listed.
docker ps -a --filter 'name=bd-<base>-alderson'
docker volume ls --filter 'name=bd-<base>-alderson-check'

# From your workstation: expect the normal application response.
curl -fsS https://api.example.org/health
basedef --host front ingress logs --alderson -n 10   # now fails with "no Alderson sidecar configured" against local YAML without alderson
```

Keep `ingress.alderson` omitted to keep the feature off: there is no idle sidecar, socket mount, scanning or sidecar networking while it is omitted.
