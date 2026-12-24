# Diagnose and configure traffic

## Identify the connection

Separate the operator-to-agent **control** channel from container-to-container **Wire** and public **ingress**. `bd-<base>-agent` uses only the Base bridge. `bd-<base>-switchboard` joins both bridges and owns Wire DNS, listeners, peers and transport helpers. Only Switchboard needs `NET_ADMIN` in its namespace. A routine [agent upgrade](operations.md#agent-upgrades) leaves it running. Tailscale for SSH can coexist with an iroh Wire and a Cloudflare public route. A public web proxy cannot carry arbitrary database or WireGuard traffic.

1. Only explicit `callsign` and `port` enable inbound Wire traffic. With `redis` and `callsign: cache`, `basedef callsign redis` gives `cache.wire:6379`; `basedef --host db callsign redis` gives `cache.db.wire:6379`. No bare alias or `redis.*` fallback. Unqualified addresses try local, same named Site, then other Hosts. Exact addresses never change Hosts.
2. Callers don't need a Callsign. Check both memberships. `wires` defaults to `[default]`; `[asia, africa]` replaces it. With `wires: []`, omit `callsign`. A portless Callsign still reserves its name. `basedef callsign redis --wire asia` prints `cache.asia.wire:6379` if Redis joins `asia`. Use `cache.db.asia.wire` for the `db` placement. The local Switchboard checks membership for DNS and TCP. `switchboard.wire` and `dns.wire` serve private DNS, not an admin API.
3. Separate Bases need matching named Wires and explicit iroh contracts. On each side pin the other Host's **public Wire key** in `wires.<scope>.peers.<host>.key` and set `base` to the remote Base. Declare `imports: {cache: 6379}` on the caller side and `exports: [cache]` on the serving side. Do not share controller credentials, export imports, bypass conflicts or change trust without approval.
4. For authorized live checks compare `basedef --host api switchboard routes`, `basedef status redis` and workload logs. Probe the real protocol from a member container. DNS alone doesn't prove reachability. Use a single writer placement for writable databases. Broken sessions are not moved or replayed.
5. When upgrading from 0.1, explicitly add Callsigns where inbound access is intended. Replace agents, re-pass required `--env` names, apply on all affected Hosts, then recreate workloads for the new Docker network and DNS. Get approval for downtime. Wire membership doesn't isolate arbitrary same-bridge IP traffic.

## Join from a laptop

- Check CLI and selected **Switchboard** are v0.13.1 or newer. [Operator instructions](https://basedef.sh/docs/wire-join/). Do not change a Host just to investigate. `host upgrade` preserves Switchboard; older gateways or changed grants require separately approved re-enrollment, planned interruption and all `--env` names.
- Verify the Base, Wire, public pins, issuer ID (`basedef auth id`) and enrollment. Prefer `scopes: [wire]`, `wire: default` or a declared name, `service: redis` (workload key) and a Unix `expires`. Use separate grants for other actions. CI tokens and GitHub OIDC cannot join. Never request a controller key, database password or stored profile.
- Only with explicit permission to change machine-wide name mappings and expose authorized listeners to **all local users**: `basedef --host api wire join` until Ctrl-C, or `basedef --host api wire join --wire asia --persist` to install a startup worker and reconnect. Preserve original names and TCP ports; choose only one mode per Base/Wire. No general VPN or inbound developer services. Local administrator access is required; `--yes` is approval, not elevation. On Unix invoke as the developer and let the CLI elevate the helper. On Windows use the developer's elevated terminal.
- `basedef --json wire status` is local. Use `--jsonl` for an authorized foreground join, `--json` for a persistent one. Inspect reported routes, then test the actual application protocol using normal credentials. For a conflict, stop rather than overwriting another session or unrelated hosts entries. `basedef wire leave --base shop --wire asia` closes the session, removes its mappings and disables persistence. Confirm removal. Don't stop unrelated sessions.
- Both join modes use iroh, even on a Base with WireGuard or Tailscale between Hosts. Join those VPNs separately with native clients if needed. This alone doesn't configure `.wire` DNS or publish container ports. For a private relay Base, follow the requirements below.

## Private iroh

Use matching basedef v0.14.0 or newer builds on every participating operator, runner, agent, Switchboard and laptop. Omit top-level `iroh` for default n0 behavior. When present, all basedef iroh (control, Switchboards including foreign and upstream peers, and laptop joins) uses the configured HTTPS relays and existing pins only: no public endpoint record lookup or publishing, n0 relays, direct UDP, hole punching or public probes. Relay DNS uses system settings without a separate fallback, and any HTTPS health probes target only configured relays.

1. Provision [iroh-relay](https://github.com/n0-computer/iroh/tree/v1.7.0/iroh-relay) separately. Run `iroh-relay -c /etc/iroh-relay/config.toml` with a `[tls]` section containing `https_bind_addr`, `cert_mode = "Manual"`, `manual_cert_path` (the server chain) and `manual_key_path` (the relay's private key). Use a DNS name matching the certificate. No `--dev` or QUIC address discovery is needed. Limit inbound HTTPS with network ACLs or a compatible relay policy. basedef doesn't supply bearer tokens or TLS client certificates. Laptop sessions and control connections have fresh Endpoint IDs; don't restrict admission to a static list of Host pins or controller IDs.
2. Add this top-level block, retaining existing control and Wire settings:

   ```yaml
   iroh:
     relays: [https://relay.example.org/]
   ```

   Require at least one HTTPS origin (optional port; no userinfo, query, fragment or non-root path). Optional `ca_pem: |` contains the indented public CA PEM certificate bundle, not a path or private key. It **replaces** the embedded public roots for relay TLS; omit it to use them. Retain all existing pins and grants. Use a common reachable relay set across linked Bases. SSH/Pigeons and non-iroh transports are separate; this is not a FIPS claim.
3. Check the merged Manifest with `basedef manifest check`. On a new Base, `basedef host bootstrap` through trusted Docker access, verify both keys for every Host in `basedef/<base>.pins.yml`, then `basedef manifest apply`. On an existing Base, get approval, pause Deploys, back up state, use a maintenance window and keep the verified Docker management path. For each affected Host run `basedef --host api host bootstrap --replace` with its actual name and **all** required `--env NAME` options (values exported). This preserves state and pins, enrolls the operator as admin and interrupts streams. Verify both pins then Apply on all affected Hosts. Adding, changing or removing relay settings can't be done with Apply, ordinary bootstrap reuse or `host upgrade`. Once all gateways are ready, distribute the new Manifest and verified public pins, then leave and rejoin persistent laptops.
4. On authorized targets, confirm Status with explicit iroh control and a read grant, an actual TCP request from a member container to a different Host, and an authorized laptop join followed by the real client using the same `.wire` name and port. Check cross-Base, upstream and scoped CI paths where used. Successful DNS or a route listing alone isn't proof. In a lab or approved maintenance window restrict IPv4 and IPv6 egress from each iroh process to approved DNS and relay HTTPS (plus separate dependencies). Verify those paths work, then block all configured relays and confirm fresh attempts fail without public traffic. Use Docker for the container probe while iroh control is down. Inspect egress logs, restore relay access and recheck.

This is not an offline mode: stage trusted CLI and image mirrors and use `host bootstrap --offline` or a matching static Linux `BASEDEF_AGENT_BINARY` to skip GHCR for the agent. Plan separately for workload and helper images, OIDC, package installs and integrations. See the [private iroh guide](https://basedef.sh/docs/iroh/#use-your-own-relays) for a complete relay configuration and worked probes.

## Wire transport

Active multi-Host Wires require all Host Wire pins. Enroll all Hosts before applying, and apply route changes on callers and destinations. Do not replace pins automatically.

| Selection | Required fields and risks |
| --- | --- |
| `wire.transport: iroh` | Default; direct streams and relay fallback unless [private iroh](#private-iroh) is enrolled. No public port publishing. A stalled cached route can reconnect before application bytes are forwarded. After a Switchboard restart, check new TCP sessions separately from old database pools. The 10-second QUIC idle timeout isn't an application deadline. Never replay unknown-outcome writes. |
| `wire.transport: tailscale` | `wire.tailscale.mode: userspace` by default. Supply `auth_key` as a reference. For Headscale use `wire.tailscale.login_server` with a trusted HTTPS origin and that server's key. Node state is separate per server. MagicDNS names normally follow `bd-<base>-<host>` or use explicit `addresses`. |
| Tailscale Host mode | Set `wire.tailscale.mode: host`, omit `auth_key` and `login_server`, and specify `addresses` for **every** Host with live `tailscale0` IPv4 in `100.64.0.0/10`. Docker binds Switchboard's peer port to that address. Changing the binding requires [approved re-enrollment](access.md#enrollment), not `host upgrade`. In both modes authorize the chosen tailnet TCP `port` (default `16421`, minimum `1024`). |
| `wire.transport: wireguard` | `wire.wireguard.hosts` must match all Hosts. Each has a unique private IPv4 `address` and `private_key` reference. Direct mode also needs unique `public_key` and reachable `endpoint: host:port` on every Host. This **publishes UDP**. |
| WireGuard outbound only | Set `wire.wireguard.hub` with `public_key` and `endpoint`, omit each Host endpoint. The operator must provision hub peer keys, forwarding and `/32` routes. |

## Choose an ingress path

No `ingress` means no public web routing. Select one proxy engine per Base: `proxy: caddy` (default) or `proxy: haproxy`. Each ingress Host runs its own proxy. `ingress.hosts` can be separate from the Service Hosts. `routes` maps lowercase DNS hostnames to Service keys with ports; no URL, port, wildcard route, path prefix or accessory target. Remote backends need an explicit Callsign and Wire membership. Use a real HTTP health path for remote pools.

**Upstream-only:** enroll all Hosts before Apply. Keep a Tailscale SSH `address` for enrollment and `control.transport: iroh` for CI. With the [two-backend pattern](manifest.md#one-service-on-several-hosts), Apply first on `--host api-1,api-2`, deploy `api` with `--skip-apply` to avoid configuring ingress prematurely, check each Host's Status, then Apply on `--host front`. Verify HTTPS reaches both backends using logs or a read-only diagnostic response. A declared Switchboard route is not a health check. This tolerates a backend failure, not loss of `front`. Do not simulate outages on production without specific authorization.
**Direct:** one ingress Host, TCP 443. Set public A/AAAA records to that Host. Do not open port 80. Use `tls.email` if desired and `tls.staging: true` for an unproxied test. Caddy manages direct Let's Encrypt TLS-ALPN-01 itself. HAProxy forwards the challenge to the agent. Their storage differs, so a switch can reissue and briefly interrupt the public listener.

**Orange cloud:** keep proxying enabled. Use this fragment after replacing the sample domain and zone ID:

```yaml
ingress:
  hosts: [api]
  routes: {api.example.org: api}
  tls:
    cloudflare:
      zone_id: 0123456789abcdef0123456789abcdef
      token: env://CF_API_TOKEN
      proxied: true
      set_strict: false
```

The agent handles DNS-01 and cleanup for both engines. Use Full (strict), edge HTTPS enforcement and direct TCP 443 from Cloudflare edge addresses. Staging is rejected. `proxied` controls origin trust and only changes records when `manage_dns` is enabled. Use `proxied: false` only for DNS-only origins. Multi-ingress setups need DNS-01, supplied certs or Tunnel plus independent traffic steering.

**Automatic addresses:** `ingress.tls.cloudflare.manage_dns: true` is a separate opt-in. Confirm approval for DNS writes, target zone and names, ownership, inbound reachability and [token permissions](#cloudflare-token-permissions). It defaults to discovering the agent's egress IPv4, never the SSH address. Use `hosts.front.public_ips` for explicit public IPs or `[auto4, auto6]` for dual stack. Check NAT or exit nodes. DNS-only exposes the origin. Keep unowned records manual. Never remove a conflict or forge a `basedef:` comment. Inspect provider state after uncertain writes. Disabling, rollback or removal doesn't delete DNS. `ingress sync`, Apply and reconciliation can change records, including with custom PEMs.

**Custom PEM:** use both `ingress.tls.certificate_pem` and `private_key_pem` as secret references. Omit email and staging. Use a leaf-first chain, matching unencrypted key and SANs covering every route. Wildcard SANs are allowed. For Cloudflare Origin CA keep the proxied block; browser trust is different from edge-to-origin trust. Renew manually, refresh the source, Apply updated references or dotenv snapshots and run `basedef ingress sync` if authorized. Never paste the private key.

**Tunnel:** set `ingress.tunnel` to a connector token reference, omit `tls`, retain `hosts` and `routes`. Cloudflare's remotely managed hostname must point at `http://127.0.0.1:8080` and preserve Host. `cloudflared` and the proxy share a network namespace. Allow outbound TCP/UDP 7844. No public proxy port is needed. Forwarded HTTP visitors get 403; redirect at the edge. A connector dialing a `proxied: true` listener on 443 is not a Cloudflare edge IP and can cause 502. Do not disable verification to fix it. Direct WireGuard still needs UDP ingress.

### Experimental Alderson

Experimental, off by default, and available since v0.15.0. Before applying `ingress.alderson`, require v0.15.0 or newer on the CLI, agent and Switchboard of every Host receiving that Manifest. Older Switchboards reject the field, including on non-ingress Hosts. `host upgrade` alone leaves them running. With explicit approval and a maintenance window, use the existing Manifest and `host bootstrap --replace` one Host at a time, verifying both pins and repeating all required `--env NAME` options. This interrupts Wire connections on that Host. Check Status and traffic before enabling the feature. See the [upgrade procedure](https://basedef.sh/docs/upgrading/#from-v014x-to-v0150).

```yaml
ingress:
  proxy: haproxy            # caddy (default) or haproxy
  hosts: [front]
  routes: {api.example.org: api}
  alderson:
    image: registry.example.org/security/alderson@sha256:<64 lowercase hex>
    mode: shadow            # shadow (default) or enforce
```

Field and placement rules:

- Replace `<64 lowercase hex>` with 64 real lowercase hex digits (`0-9a-f`). `image` is required and must be digest-pinned: lowercase repository path (registry port `:5000` allowed), `@sha256:` and exact 64 lowercase hex. Tags, short digests or uppercase hex fail `manifest check`. `manifest check` is local format validation only — it never pulls the image or checks `/models/onnx` inside it.
- `mode` defaults to `shadow` and accepts only `shadow` or `enforce` (`block` and unknown keys are rejected). Omit the entire `alderson` key to disable: `alderson: {}` is invalid without `image`. Disabled means **no sidecar container, no socket mount, no scanning and no sidecar network**.
- Supported on Caddy and HAProxy with direct HTTPS, supplied PEMs, Cloudflare proxied DNS (`proxied: true`) or Cloudflare Tunnel (`tunnel`), and `upstream_only: true` (`upstream_only` still requires iroh Wire and no Tunnel on that block). Applies to every route in `ingress.routes` on selected `ingress.hosts`.
- Runs **one sidecar container per selected ingress Host** with **no Docker socket**, **no published host ports** and Docker network **`none`** (loopback only). Dedicated and `upstream_only: true` ingress Hosts can run it alongside agent, Switchboard and proxy and still run **no application Service or accessory containers**.
- basedef stages its bridge binary from the enrolled agent executable into a sidecar-only volume (`/basedef-runtime`, never mounted into proxy) and overrides the image `ENTRYPOINT` with it. The bridge runs `/usr/local/bin/aldersond --bundle /models/onnx --threads 1 --workers 1` (default precision `encoder.onnx`) and talks to it over loopback `127.0.0.1:8080` inside the sidecar's `network: none` namespace. Only the socket volume (`bd-<base>-alderson-check` at `/basedef-inspect`) is shared with the proxy, mounted **read-only** (`ro`, `NoCopy`) into proxy — narrow, immutable mount scope; only `/basedef-inspect/check.sock` is shared (socket mode `0666`). Sidecar also has read-only rootfs, `CapDrop ALL`, `no-new-privileges`, 768 MiB memory limit, 128 PID limit and `local` logs capped at 3×10 MB. No Envoy is deployed.

Package from pinned sources — basedef publishes **no** Alderson image, and upstream `deploy/Dockerfile.rust` does **not** bake in model weights:

- Image contract: `/usr/local/bin/aldersond`, CPU ONNX Runtime libraries (`libonnxruntime.so*` in `/usr/local/lib`, `ldconfig` run and `ORT_DYLIB_PATH=/usr/local/lib/libonnxruntime.so` set) and the ONNX bundle **directly in `/models/onnx`** (`manifest.json`, `tokenizer.json`, `encoder.onnx`, `encoder_int8.onnx`, `state_step.onnx` — not `/models/onnx/onnx/...`).
- Upstream `deploy/Dockerfile.rust` is Debian-based (`debian:bookworm-slim` on `rust:1-bookworm`), supports **both `linux/amd64` (`x64`) and `linux/arm64` (`aarch64`)** via `TARGETARCH`, and downloads `onnxruntime-linux-${ARCH}-${ORT_VERSION}.tgz` from GitHub at build time. Its Dockerfile default `ORT_VERSION=1.22.0` must **not** be assumed to work or fail: at observed commit `99fdfd34c02b822418860ffc4a9e75ec4c1eb10d` `aldersond` locks `ort = "2.0.0-rc.15"` with `load-dynamic` (docs target ORT 1.31; older ABI floor may work). Pass `--build-arg ORT_VERSION=...` explicitly (use `1.31.0` for the pins below — Linux x64 and aarch64 `1.31.0` release assets verified in `microsoft/onnxruntime` release API; re-verify if you change Git commit pin) and prove it with an offline `--bench` run.
- Compact exact recipe (needs `git`, `curl`, `jq`, `sha256sum`, Buildx on the operator workstation; public downloads need no token; build uses network, resulting image is self-contained). Pin upstream Git commit, weights revision, pushed image digest and a trusted registry:

```sh
set -eu
ALDERSON_GIT_REV="99fdfd34c02b822418860ffc4a9e75ec4c1eb10d"  # observed commit; or your reviewed pin
MODEL_REV="a46d307c83140c455e5c640241f201c962e43689"          # observed HF commit; or your reviewed pin
ORT_VERSION="1.31.0"               # verified for pinned commit below; re-check if Git pin changes
REGISTRY="registry.example.org/security"   # trusted registry you control
PLATFORM="linux/amd64"             # or linux/arm64; match ingress Host CPUs

# SHA lookup (inspect before pinning a different commit):
# git ls-remote https://github.com/divergentlabsxyz/alderson.git refs/heads/main
# curl -fsSL https://huggingface.co/api/models/divergentlabs/alderson | jq -r .sha

git clone https://github.com/divergentlabsxyz/alderson.git alderson-src
git -C alderson-src checkout --detach "$ALDERSON_GIT_REV"
test "$(git -C alderson-src rev-parse HEAD)" = "$ALDERSON_GIT_REV"

mkdir -p bundle/onnx
for f in manifest.json tokenizer.json encoder.onnx encoder_int8.onnx state_step.onnx; do
  curl -fsSL "https://huggingface.co/divergentlabs/alderson/resolve/${MODEL_REV}/onnx/${f}" -o "bundle/onnx/${f}"
done
(cd bundle/onnx && jq -r '.sha256 | to_entries[] | "\(.value)  \(.key)"' manifest.json | sha256sum -c -)

docker buildx build --platform "$PLATFORM" -f alderson-src/deploy/Dockerfile.rust \
  --build-arg ORT_VERSION="$ORT_VERSION" -t alderson-base:local --load alderson-src
printf 'FROM alderson-base:local\nCOPY onnx/ /models/onnx/\n' > bundle/Dockerfile
TAGGED="$REGISTRY/alderson:preview-$ALDERSON_GIT_REV"
docker buildx build --platform "$PLATFORM" -t "$TAGGED" --load bundle

# Offline proof of ABI/bundle/checksum/inference: loads ORT + /models/onnx, verifies SHA-256,
# runs inference before any port bind or hook setup, exits nonzero on failure. Timings here are not prod SLAs.
docker run --rm --network none --platform "$PLATFORM" --entrypoint /usr/local/bin/aldersond "$TAGGED" \
  --bundle /models/onnx --precision default --bench --bench-iters 5 --threads 1 --workers 1

docker push "$TAGGED"
docker buildx imagetools inspect "$TAGGED"
docker inspect --format '{{index .RepoDigests 0}}' "$TAGGED"
```

Pin the resulting `...@sha256:<64 lowercase hex>` digest (never the `preview-...` tag) in `ingress.alderson.image`. `image` is one value for all `ingress.hosts`: single-arch digest works when all ingress Hosts share that architecture; for mixed `amd64`/`arm64` Hosts push per-arch images (distinct local base tags per arch), combine with `docker buildx imagetools create` and pin the multi-arch digest. Docker uses public or already-preloaded pinned images on the Host; for a **private registry, pre-pull** the exact `@sha256:...` reference with plain Docker on every selected ingress Host before Apply/sync. No models are downloaded at run time.

Mode semantics, privacy, state and limits:

- The proxy sends `GET /{shadow|enforce}?method=...&path=...&route=...&client=...` over `/basedef-inspect/check.sock`, with each value URL-encoded individually. Only **method**, **path without query string**, **configured route hostname** and **already-normalized trusted direct/Cloudflare client IP** cross. **No query strings, headers, cookies or request/response bodies** cross. The `GET` check never changes the original application request. No external uploads and no outbound hooks: state and scores stay local.
- `shadow` (default): queues blindly **without waiting on inference** and **never blocks**. `enforce` (must be explicit): denies **only** on an actual sidecar HTTP 403; **timeout, overload or sidecar down fail open** (request forwarded) and the error reason is recorded in proxy and sidecar logs. Only `auto_block` tier maps to 403 in `enforce` (`incident_page`/`verify` are logged in sidecar, never block). Bridge waits are bounded (50 ms scorer timeout, 65 ms verdict timeout; 85 ms proxy check timeout in enforce / 15 ms in shadow, 128-job queue). HAProxy `log-format` includes `status=` and `alderson=` (`blocked` = sidecar denial, `checked` = bridge accepted/non-block, `unavailable` = failed check, `-` = no route check). Caddy JSON access logs add `alderson` on non-clean outcomes (`blocked`, `degraded` with `alderson_status`, or `unavailable`). Sidecar logs carry `aldersond` startup and bridge JSON `alderson_finding` (`"blocked":true` only when enforced) and `alderson_score_unavailable`/`alderson_score_recovered` events.
- Per-entity state is **local to each ingress Host's sidecar container**, not shared across Hosts and **resets on sidecar replacement** (`image` change, agent upgrade re-staging bridge, sidecar crash/restart or disable/re-enable — **not** on `mode` toggle). `manifest apply` on selected ingress Hosts sets desired config (uploads YAML); `ingress sync` reconciles installed config on the Host (never uploads local YAML).
- **Not a WAF and not an auth boundary.** Path-only inputs cannot see payloads in query strings, headers or bodies. Baseline Host CPU, request latency and benign traffic in `shadow` first: sidecar CPU inference consumes ingress Host CPU/RAM even when shadow never waits inline. Never promise upstream benchmark timings or detection rates (research preview). In `enforce`, fail-open means an overloaded or dead scorer silently stops blocking while requests still succeed — monitor logs.
- **Not scanned:** private Wire traffic (Switchboard, Host-to-Host Wire, laptop Wire joins), direct non-proxy container calls, proxy-generated backend health probes, unknown-host rejections and Cloudflare edge-cached responses.

Lifecycle and verification commands (use same selectors; replace `front` and `api.example.org`):

- `basedef manifest apply` on selected ingress Hosts uploads local YAML and sets desired config (needs unscoped `admin` or Docker admin). `basedef ingress sync` reconciles the **installed** Manifest on selected ingress Hosts without uploading local edits — use after pre-pulling a private image or to heal drift.
- Sidecar reconciles **before** proxy switch on enable/replacement: stages bridge, starts sidecar and polls model health up to 30 s; failure aborts with `Alderson did not load its model; check the pinned image and sidecar logs` (restarts previous sidecar on failed replacement; leaves proxy unswitched). First enable/disable adds/removes the proxy's read-only `/basedef-inspect` mount and can **replace the proxy and briefly interrupt the Host listener** (plan maintenance window). `mode` toggles (`shadow` ↔ `enforce`) **hot-reload** in place without restarting sidecar. Disabling removes sidecar container, socket volume `bd-<base>-alderson-check` and mount, discarding local sidecar state.
- Read logs: `basedef --host front ingress logs -n 80` (proxy) and `basedef --host front ingress logs --alderson -n 80` (sidecar). `--alderson` **conflicts with `--tunnel`**. All log options apply (`-f`, `-n`, `-t`, `--since` epoch, `--grep`). Needs normal protected read access: `read` covering `@alderson` (an unscoped `read` grant covers it; `service: api` scoped or Deploy-only does not). `--alderson` fails locally with `no Alderson sidecar configured` if omitted from local Manifest.
- Verify with **actual requests and logs**, not assumptions: `curl -fsS https://api.example.org/health` and a normal API path (for example `/items`) must return normal app responses in `shadow` and for benign traffic in `enforce`. Confirm sidecar/proxy log activity and absence of unexpected timeout/overload fail-open errors; never assume a canned attack string must return 403. On disposable Hosts only, `docker stop bd-<base>-alderson` proves fail-open: requests still succeed and HAProxy logs `alderson=unavailable` (bridge is stopped too, so bridge logs resume after `docker start bd-<base>-alderson` or `ingress sync`).
- Remove it: delete the whole `alderson:` block from local YAML (including overlays that set it), run `basedef manifest check`, then authorized `basedef --host front manifest apply`, then `curl` and on the Host `docker ps -a --filter 'name=bd-<base>-alderson'` and `docker volume ls --filter 'name=bd-<base>-alderson-check'` (expect no container, no socket volume and normal API responses). Expect possible brief listener interruption on first disable. Use plain Docker on the Host and make no cloud provider changes.

## Cloudflare token permissions

Read the effective `ingress` settings before recommending [token permissions](https://basedef.sh/docs/cloudflare/#cloudflare-token-permissions). For `ingress.tunnel`, use **only the tunnel connector token**. Direct HTTPS without Cloudflare, SSH and Wire need no Cloudflare token.

For `ingress.tls.cloudflare`, use **Create token → Start from scratch → Zone** and **Include → Specific zone** for the zone matching `zone_id`. Combine only these permissions:

- **Zone → DNS → Edit** for Let's Encrypt DNS-01 **or** `manage_dns: true`. No DNS grant for supplied PEMs with manual records. DNS Edit covers record reads and [zone lookup by ID](https://developers.cloudflare.com/api/resources/zones/methods/get/); don't request separate DNS Read or Zone Read.
- **Zone → Zone Settings → Read** for `proxied: true` (default). Omit it for DNS-only. Only with explicit approval to change the entire zone and after reviewing all origins, use **Edit** instead of Read for `set_strict: true`.

Never ask for the token value or a Global API Key. Use `dotenv://CF_API_TOKEN` with the destination's secrets file, or `env://CF_API_TOKEN` with `--env CF_API_TOKEN` at enrollment. A workstation Cloudflare login does not authorize the Host agent.

## Verify or recover

`basedef ingress sync` reconciles **installed** settings. Use an authorized `manifest apply` for changed YAML. Check `ingress logs -n 40`, `ingress logs --tunnel -n 40` when applicable, and a real client request. Missing SNI or mismatched Host can be rejected intentionally. A proxied browser handshake verifies the edge certificate only. For 526, inspect strict mode, origin trust, SANs, validity and challenge permissions. Don't disable verification or spoof trust headers. Rejected updates should preserve the serving configuration; confirm actual traffic before reporting recovery.
