# Connect Hosts and Bases with iroh

[Docs](README.md) · [Wire and Callsigns](networking.md) · [Control access](control-and-ci.md) · [Recovery](recovery.md)

How can an API on `edge` reach a database on `data` when neither Host can accept a published port? Use the default iroh Wire. The two Switchboards can use a direct QUIC path or communicate through a relay. The API still opens an ordinary TCP connection to a Callsign. It gets no route to the other Host's network.

## Decide what needs connectivity

- **Enrollment:** prepare a separate [Linux Docker Engine](getting-started.md#prepare-a-remote-host) on each Host. Verify SSH host keys and Docker access from a trusted operator machine. Docker access is root-equivalent. Bootstrap creates the agent, Switchboard, their private state volume and both Docker bridges.
- **Application traffic:** allow Switchboards outbound DNS, discovery and relay connectivity, and outbound UDP with return traffic for direct paths. Restrictive NAT can leave traffic on a relay. There is no fixed iroh listener to publish in Docker, no transport sidecar and no need to open the application ports or Wire DNS on the Host.
- **Commands:** `control.transport: iroh` uses a separate, relay-only connection from the CLI to the agent. It authenticates the control `endpoint`, not the Wire key. Both ends need discovery and relay access. Working Status doesn't prove the application path works, and a direct Wire doesn't remove the control channel's relay dependency.

A same-Host route needs neither a relay nor another peer. Test across **different** Hosts to exercise iroh.

## Three-Host lab

Use the [three-Host lab](multi-host.md) for this walkthrough. It includes a downloadable `wirelab` Manifest, credential setup and exact startup commands using only public images. `api` on `edge` joins the `compute` and `state` Wires. The `inference` Service on `gpu` receives as `model` only on `compute`. Redis on `data` receives as `cache` only on `state`.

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
basedef --host data callsign redis --wire state
basedef --host edge switchboard routes
basedef --host data status redis
basedef --host edge service exec api wget -T 12 -qO- http://model.gpu.compute.wire:80/
basedef --host edge service exec api sh -c 'printf "AUTH %s\r\nPING\r\nQUIT\r\n" "$REDIS_PASSWORD" | nc -w 12 cache.data.state.wire 6379'
```

1. The first two commands compute `cache.state.wire:6379` and `cache.data.state.wire:6379` locally. Here `--host data` chooses the destination, not a machine from which to dial.
2. `switchboard routes` on `edge` should identify the remote placements. It doesn't attempt a connection. On `data` the local target can instead show `unavailable` when no replica is ready.
3. `status redis` uses the control path. A successful readiness check here still doesn't prove a caller can use Redis.
4. Only the last two checks exercise the actual application protocols across Hosts. Look for the nginx page and Redis `+OK` and `+PONG`. The command expands the password inside the container; never substitute it on the operator or enable shell tracing.

Now check a boundary. The following lookup **should fail** because `inference` isn't a member of `state`:

```sh
basedef --host gpu service exec inference nslookup cache.data.state.wire switchboard.wire
```

The caller's Switchboard checks membership for both DNS and new TCP connections. Membership doesn't firewall direct Docker addresses. Keep application authentication and avoid sharing an Engine with untrusted workloads. `exec` grants access inside a container; give routine observers [read access](access-policy.md) instead.

## Grant one direction across Bases

Use the separate `shop` and `storage` projects in [Connect two Bases](networking.md#connect-two-bases). To let only `shop/edge` call `storage/db1`, keep `imports: {cache: 6379}` under `shop`'s `wires.africa.peers.db1` and `exports: [cache]` under `storage`'s `wires.africa.peers.edge`. Omit the reverse import and export. Exchange only those Hosts' verified public `wire` values. Never put a foreign Host in `wire.peers`.

Apply both Manifests. From `shop`, with the example workloads running:

```sh
basedef --host edge service exec api sh -c 'printf "PING\r\nQUIT\r\n" | nc -w 12 cache.db1.africa.wire 6379'
```

The export authorizes **that calling Host**, so moving the caller needs a new grant. `db1` must serve the Callsign locally; it cannot forward to another Host. Remove the peer entries and apply on both sides to end the grant. Foreign traffic always uses iroh, even if either Base uses [Tailscale](tailscale.md) or [WireGuard](wireguard.md) internally. This doesn't enable iroh fallback between same-Base peers.

## Recover after a disconnect or a transport change

A routine [agent upgrade](upgrading.md#upgrade-an-enrolled-host) leaves a separate Switchboard and its iroh streams running. When Switchboard itself stops normally, it notifies its peers. A crash can leave a cached connection looking open. For a **new** route, Switchboard gives a cached stream up to four seconds, reserving time for a fresh authenticated connection within the eight-second **per-peer** setup deadline. An explicit rejection on a live connection isn't a stall. Check the final Host's readiness, membership, port and any foreign grant before blaming the relay.

Keepalives after three idle seconds and a requested ten-second QUIC idle timeout help detect lost peers. They aren't request deadlines. Discard broken application sessions, reconnect and check the outcome of interrupted writes before retrying. Switchboard never replays application bytes.

If control or Wire is offline, [inspect both containers and their state](recovery.md#when-the-agent-itself-is-offline). Stop on a changed pin. To switch back to iroh, set `wire.transport: iroh`, remove obsolete transport settings and preserve verified pins. Leaving Host Tailscale requires [removing Switchboard's binding](tailscale.md#reuse-host-nodes). Apply on every Host during a maintenance window and repeat the probes. An application rollback doesn't restore Wire configuration.
