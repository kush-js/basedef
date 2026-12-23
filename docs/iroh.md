# Connect Hosts and Bases with iroh

[Docs](README.md) · [Wire and Callsigns](networking.md) · [Control access](control-and-ci.md) · [Recovery](recovery.md)

How can an API on Host `api` reach a database on `db` when neither Host can accept a published port? Use an iroh Wire. By default the two Switchboards can use a direct QUIC path or communicate through a public relay. Use [private iroh](#use-your-own-relays) if they must use only relays you approve. In either mode the API opens an ordinary TCP connection to a Callsign. It gets no route to the other Host's network.

## Decide what needs connectivity

- **Enrollment:** prepare a separate [Linux Docker Engine](getting-started.md#prepare-a-remote-host) on each Host. Verify SSH host keys and Docker access from a trusted operator machine. Docker access is root-equivalent. Bootstrap creates the agent, Switchboard, their private state volume and both Docker bridges.
- **Application traffic:** in default mode, allow Switchboards outbound DNS, discovery and relay connectivity, and outbound UDP with return traffic for direct paths. Restrictive NAT can leave traffic on a relay. There is no fixed iroh listener to publish in Docker, no transport sidecar and no need to open the application ports or Wire DNS on the Host.
- **Commands:** `control.transport: iroh` uses a separate, relay-only connection from the CLI to the agent. It authenticates the control `endpoint`, not the Wire key. By default both ends need discovery and relay access. Working Status doesn't prove the application path works, and a direct Wire doesn't remove the control channel's relay dependency.

A same-Host route needs neither a relay nor another peer. Test across **different** Hosts to exercise iroh.

## Use your own relays

Private iroh requires matching basedef v0.14.0 or newer builds on the CLI (including CI and laptops), agents and Switchboards. Set top-level `iroh` to use **only** the configured HTTPS relays and verified Endpoint IDs. This disables public Pkarr/DNS endpoint discovery (publishing and lookup), n0 relays, direct UDP connections, hole punching and public connectivity probes for basedef iroh. Relay hostnames still use the system DNS settings, with no separate fallback resolver on failure. Any iroh HTTPS health probes target only the configured relays. Omit `iroh` to keep default behavior.

This applies to iroh control and all Switchboard iroh paths, including foreign peers, upstream-only ingress backends and [temporary and persistent laptop joins](wire-join.md). Use the same reachable relay set across all participating Hosts and linked Bases, with each side's verified pins. This does not change SSH, Pigeons, public ingress or same-Base WireGuard/Tailscale traffic. Join those VPNs with their own clients if needed; VPN membership alone doesn't set up `.wire` DNS or publish a container port.

### Run an HTTPS relay

Run a compatible [iroh-relay](https://github.com/n0-computer/iroh/tree/v1.7.0/iroh-relay) outside basedef. Provide DNS for its hostname, a certificate valid for that hostname and a full server chain. For example, give `iroh-relay -c /etc/iroh-relay/config.toml` this configuration, with your own hostname and certificate paths:

```toml
http_bind_addr = "127.0.0.1:8080"
enable_quic_addr_discovery = false
enable_metrics = false
relay_urls = ["https://relay.example.org/"]

[tls]
https_bind_addr = "[::]:443"
cert_mode = "Manual"
manual_cert_path = "/etc/iroh-relay/fullchain.pem"
manual_key_path = "/etc/iroh-relay/relay.key"
```

Keep the private key on the relay. Limit inbound HTTPS to approved client networks with firewall rules or private network ACLs. All clients, including runners and laptops, need ordinary DNS and TCP access to the HTTPS listener. Don't use `--dev` (HTTP only). If you proxy the relay, preserve the iroh HTTP upgrade on `/relay`.

basedef doesn't send relay bearer tokens or TLS client certificates. A static Endpoint ID allowlist based only on Host pins or controller IDs will reject clients: laptop sessions and control connections use fresh transport IDs. Use network admission or a relay policy that accommodates those IDs. basedef still enforces its own peer pins, controller grants and Wire import/export rules; relay access grants none of those. The relay can observe connection metadata and interrupt traffic, but pinned peers authenticate each other and encrypt the streams end to end.

### Configure the Manifest

Add `iroh` alongside `control` and `wire`. This example selects iroh for both paths; keep any existing `control.policy` and other Wire settings.

```yaml
iroh:
  relays:
    - https://relay.example.org/
control: {transport: iroh}
wire: {transport: iroh}
```

Specify at least one HTTPS relay URL, with an optional port and no userinfo, query, fragment or path other than `/`. For a private CA, add `ca_pem: |` under `iroh` and indent the full public `BEGIN CERTIFICATE` / `END CERTIFICATE` PEM blocks below it. The bundle **replaces** the embedded public roots for relay TLS; it isn't a file path, a private key, or trust for application TLS, registries or other integrations. Omit it to use the embedded roots. Rotate relay trust deliberately; private iroh makes no FIPS compliance claim.

### Enroll or migrate a Base

- **New Base:** Run `basedef manifest check` for the intended destination, then `basedef host bootstrap` through the verified Docker management path. Repeat `--env NAME` for every required exported variable on its intended Host. Verify both keys in `basedef/<base>.pins.yml` for all Hosts before `basedef manifest apply`. Boot dependencies before Services.
- **Existing Base:** Pause Deploys, back up the private state volumes and keep a working Docker management path that doesn't depend on iroh. Schedule an interruption: `--replace` recreates the agent and Switchboard, so existing iroh streams must reconnect and mixed-mode peers may be unavailable. Use the intended enrollment administrator and the same Base, destination and Host names. Run `basedef manifest check`, then `basedef --host api host bootstrap --replace` for each affected Host, using its actual name. Re-pass **every** required `--env NAME` with the value exported, even if unchanged. For example, if this Host uses `env://CF_API_TOKEN` and `env://REGISTRY_PULL_PASSWORD`, append `--env CF_API_TOKEN --env REGISTRY_PULL_PASSWORD`. An omitted variable is not inherited. Verify both unchanged pins after each replacement, then Apply on all affected Hosts, including both sides of any cross-Base Wire.

Switching mode, changing relay URLs or changing the CA bundle requires this re-enrollment. Apply, ordinary bootstrap reuse and `host upgrade` do not update enrolled relay settings. After all gateways are ready, distribute the approved Manifest and public pins. Stop old foreground joins; for each saved session run `basedef wire leave` (with the same Base and Wire), then `basedef wire join --persist` using the updated Manifest and CLI.

### Verify the private paths

From each participating network, check `curl --noproxy '*' --fail --show-error https://relay.example.org/healthz`; add `--cacert relay-ca.pem` if using your own CA. This checks DNS, TLS and relay HTTPS, not the iroh path. For a concrete test, use the [three-Host lab](multi-host.md) with `iroh` added and the `compute` Wire authorized for the laptop:

```sh
basedef --host inference status inference
basedef --host api service exec api wget -T 12 -qO- http://model.inference.compute.wire:80/
basedef --host api wire join --wire compute
# From another terminal on the laptop while joined:
curl --noproxy '*' --fail --max-time 15 http://model.inference.compute.wire:80/
```

Use explicit `control.transport: iroh` and read access for the first check. The second uses an exec-authorized controller to make an actual cross-Host HTTP request. In the third, the laptop uses its Wire grant and a native client. Expect the nginx page from both requests. For a migrated Base, also test any foreign peer, upstream and CI Deploy path you use. Deploy-only credentials can't run Status.

In an isolated test or approved maintenance window, enforce egress for the CLI/runner, agent, Switchboards and laptop worker on IPv4 and IPv6. Allow DNS to your resolver and HTTPS to the configured relays; deny public iroh/discovery and direct peer traffic, including UDP other than approved dependencies. The probes above should still succeed. Then block **all** configured relays, including existing relay connections, and retry fresh control, cross-Host and laptop connections: they should fail, with no public fallback. Use Docker to run the container probe independently of iroh control while the relays are blocked. Inspect egress and DNS logs, restore access and confirm recovery. A same-Host route and a route listing don't exercise the relay.

Private iroh doesn't make a Base offline. Provide [trusted CLI mirrors](getting-started.md#integrity-and-mirrors), [offline agent imports](upgrading.md#without-a-registry-pull) and mirrored workload or helper images where needed. GitHub OIDC, registry pulls, package installs and configured integrations have separate network requirements.

## Three-Host lab

Use the [three-Host lab](multi-host.md) for this walkthrough. It includes a downloadable `wirelab` Manifest, credential setup and exact startup commands using only public images. The API on Host `api` joins the `compute` and `state` Wires. The model on Host `inference` receives as `model` only on `compute`. Redis on `db` receives as `cache` only on `state`.

The same-Base transport and administrative channel happen to use the same protocol here. You can select them independently:

```yaml
control: {transport: iroh}
wire: {transport: iroh}
```

Review `basedef/wirelab.pins.yml` after enrolling all three Hosts. Each Host has a control `endpoint` and a different `wire` key for traffic between Switchboards. The CLI fills missing `hosts.<host>.endpoint` and `wire.peers.<host>` from this file. Explicit Manifest values win. Check `basedef manifest` locally if a new pin seems ignored. Never distribute private Host state.

A local check can pass before enrollment. Activating routes requires every same-Base Wire pin, including the applying Host's own matching key. Apply to all affected agents so each side knows the other.

## Probe the Wire

After the lab is running, compare each layer separately:

```sh
basedef callsign redis --wire state
basedef --host db callsign redis --wire state
basedef --host api switchboard routes
basedef --host db status redis
basedef --host api service exec api wget -T 12 -qO- http://model.inference.compute.wire:80/
basedef --host api service exec api sh -c 'printf "AUTH %s\r\nPING\r\nQUIT\r\n" "$REDIS_PASSWORD" | nc -w 12 cache.db.state.wire 6379'
```

1. The first two commands compute `cache.state.wire:6379` and `cache.db.state.wire:6379` locally. Here `--host db` chooses the destination, not a machine from which to dial.
2. `switchboard routes` on `api` should identify the remote placements. It doesn't attempt a connection. On `db` the local target can instead show `unavailable` when no replica is ready.
3. `status redis` uses the control path. A successful readiness check here still doesn't prove a caller can use Redis.
4. Only the last two checks exercise the actual application protocols across Hosts. Look for the nginx page and Redis `+OK` and `+PONG`. The command expands the password inside the container; never substitute it on the operator or enable shell tracing.

Now check a boundary. The following lookup **should fail** because `inference` isn't a member of `state`:

```sh
basedef --host inference service exec inference nslookup cache.db.state.wire switchboard.wire
```

The caller's Switchboard checks membership for both DNS and new TCP connections. Membership doesn't firewall direct Docker addresses. Keep application authentication and avoid sharing an Engine with untrusted workloads. `exec` grants access inside a container; give routine observers [read access](access-policy.md) instead.

## Grant one direction across Bases

Use the separate `shop` and `storage` projects in [Connect two Bases](networking.md#connect-two-bases). To let only `shop/api` call `storage/db1`, keep `imports: {cache: 6379}` under `shop`'s `wires.africa.peers.db1` and `exports: [cache]` under `storage`'s `wires.africa.peers.api`. Omit the reverse import and export. Exchange only those Hosts' verified public `wire` values. Never put a foreign Host in `wire.peers`.

Apply both Manifests. From `shop`, with the example workloads running:

```sh
basedef --host api service exec api sh -c 'printf "PING\r\nQUIT\r\n" | nc -w 12 cache.db1.africa.wire 6379'
```

The export authorizes **that calling Host**, so moving the caller needs a new grant. `db1` must serve the Callsign locally; it cannot forward to another Host. Remove the peer entries and apply on both sides to end the grant. Foreign traffic always uses iroh, even if either Base uses [Tailscale](tailscale.md) or [WireGuard](wireguard.md) internally. This doesn't enable iroh fallback between same-Base peers.

## Recover after a disconnect or a transport change

A routine [agent upgrade](upgrading.md#upgrade-an-enrolled-host) leaves a separate Switchboard and its iroh streams running. When Switchboard itself stops normally, it notifies its peers. A crash can leave a cached connection looking open. For a **new** route, Switchboard gives a cached stream up to four seconds, reserving time for a fresh authenticated connection within the eight-second **per-peer** setup deadline. An explicit rejection on a live connection isn't a stall. Check the final Host's readiness, membership, port and any foreign grant before blaming the relay.

Keepalives after three idle seconds and a requested ten-second QUIC idle timeout help detect lost peers. They aren't request deadlines. Discard broken application sessions, reconnect and check the outcome of interrupted writes before retrying. Switchboard never replays application bytes.

If control or Wire is offline, [inspect both containers and their state](recovery.md#when-the-agent-itself-is-offline). Stop on a changed pin. To change the same-Base Wire back to iroh, set `wire.transport: iroh`, remove obsolete Wire transport settings and preserve verified pins. Leaving Host Tailscale requires [removing Switchboard's binding](tailscale.md#reuse-host-nodes). Apply on every Host during a maintenance window and repeat the probes. To remove or change private iroh settings, [re-enroll](#enroll-or-migrate-a-base) instead of relying on Apply. An application rollback doesn't restore Wire configuration.
