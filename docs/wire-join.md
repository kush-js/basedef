# Join a Wire from your laptop

[Docs](README.md) · [Wire and Callsigns](networking.md) · [Controller grants](access-policy.md) · [CLI reference](commands.md)

Run a database client, browser or local application against the **same TCP names and ports** used by containers. If your API uses `redis://cache.wire:6379`, so can your laptop. No port forwarding command per Service, Docker installation on the laptop, public database listener or SSH access to the Host is required.

You need the v0.13.1 or newer CLI, the project Manifest, verified public pins and a controller authorized by a compatible Switchboard. If you're the original enrolling administrator on that workstation, you already have a controller grant. For a new laptop or developer, [authorize its controller](#give-a-developer-access) first. **An older Switchboard needs a [planned update](upgrading.md#from-v012x-to-v0131)** even if the agent has been upgraded.

`wire join` uses iroh, not WireGuard or Tailscale enrollment. Join those networks separately with their own clients if needed; a VPN connection alone doesn't provide `.wire` names or publish container ports. With [private iroh](iroh.md#use-your-own-relays), both join modes need matching v0.14.0 or newer builds, the approved Manifest and pins and DNS and HTTPS access to the configured relays. There is no public relay fallback.

## Temporary: disconnect with Ctrl-C

From the project directory, as your normal developer account:

```sh
basedef wire join
```

Approve the local network changes. Keep the command running. In a second terminal, using the [example Base](examples/basedef.yml):

```sh
basedef wire status
redis-cli -h cache.wire -p 6379 PING
redis-cli -h cache.db.wire -p 6379 PING
```

Here `db` is a Host. `redis` is the accessory and `cache` is its Callsign. The first Redis command selects a ready placement; the second goes **only** to `db`. Supply your normal application credentials and TLS options. A reachable Redis server may answer `NOAUTH` rather than `PONG` until you authenticate.

Press Ctrl-C in the first terminal to close the connections and remove the mappings. You can also run `basedef wire leave` from another terminal. A temporary join does not install a startup service.

## Persistent: reconnect after restarting

Leave any foreground session for this Base and Wire first. Then run:

```sh
basedef wire join --persist
basedef wire status
```

The command returns after the background worker has connected and published its routes. Closing the terminal doesn't disconnect it. It reconnects after network loss and starts again at boot on Linux and macOS, or at sign-in on Windows. The application still needs to reconnect any sockets broken by sleep, loss of connectivity or revoked access. basedef never replays a database write.

```sh
basedef wire leave
```

This stops the local session, removes its managed names and startup registration, and deletes the stored session credential and worker binary. It does not change any Host, Deploy, database user or controller grant. If you've moved or deleted the project, use the Base from `wire status`, for example `basedef wire leave --base inference-demo`.

## Named Wires and exact addresses

`--wire` selects a membership, not an address suffix to append to an existing hostname. It defaults to `default`. Use `--host` to choose the **gateway** whose Switchboard makes placement decisions. Without that selector the client tries selected pinned Hosts in Manifest key order until one accepts the join. It uses that gateway's authorized directory, not the union of different Hosts' permissions.

```sh
basedef --host api wire join --wire asia --persist
basedef wire status --wire asia
```

For a PostgreSQL accessory with `callsign: orders`, `port: 5432`, `wires: [asia]` and placement on Host `db`, keep your existing connection string:

```sh
psql 'host=orders.db.asia.wire port=5432 dbname=shop user=developer sslmode=verify-full'
```

This assumes a trusted database CA and a certificate valid for that exact hostname. In a GUI enter the same hostname, port and credentials. Use `orders.asia.wire` instead only when any ready placement is suitable. The gateway can be `api` while the database runs on `db`. It uses the same nearest, same-Site and exact-Host rules and [approved imports](networking.md#connect-two-bases) as workload traffic.

```sh
basedef wire leave --wire asia
```

Multiple Wires can coexist when their names don't conflict. If two Bases both advertise `orders.wire`, leave one before joining the other or give them distinct named Wires. Different names can use the same port, even two databases on `5432`. A management connection to a Host does not make your laptop a server: it can't receive inbound Wire calls or publish a Callsign.

## Give a developer access

1. On the laptop, run `basedef auth id`. Share the public controller ID with the administrator through a verified channel. Never copy `controller.key` or a Host key.
2. An administrator adds a separate `wire` grant to `control.policy.controllers` in the [Manifest](manifest.md). Use an existing **workload key** for `service`, not its Callsign. Preserve other controllers and GitHub policies. For example, to grant only the `redis` accessory on the default Wire, replace the example ID below with the developer's verified ID:

```yaml
control:
  policy:
    controllers:
      - id: fcebbbc343846bd1cc4d524319a219b13054ac6862265afc2aed66c13458d2c8
        scopes: [wire]
        wire: default
        service: redis
```

3. Set `expires` to an absolute Unix timestamp in seconds for temporary authorization. This is independent of how long the developer chooses to stay connected. An expired grant can't keep an open session alive. Omit `service` only to permit all routes on the selected Wire, including imports. Omit `wire` only to cover all memberships in this Base. Put `read`, `exec` or `deploy` in separate grants; none grants Wire access. `admin` includes Wire access within its scope. CI Deploy tokens and GitHub Actions OIDC cannot join.
4. Review `basedef manifest check`, then [install the grant](access-policy.md#install-the-grant-on-the-intended-agents) on each intended gateway. This is **re-enrollment**, not Apply. Schedule an interruption, back up state, keep all required `--env` names and use Docker administrator access. For a gateway named `api` without forwarded variables, the command is `basedef --host api host bootstrap --replace`. Do not run it for a routine laptop join.
5. Give the developer the approved Manifest and `basedef/<base>.pins.yml`, without application secrets. Have them join using `--host api` and confirm both a permitted route and the absence of an unauthorized one. If using a destination, pass `-d prod` consistently for `join` and `leave`.

To revoke access, remove all overlapping grants and re-enroll the affected Hosts. Signing in from a different machine or removing a local session isn't a server-side revocation.

## What changes on the laptop

**Use a trusted workstation. Local routes are machine-wide.** Other users and processes on it can connect to the same listeners while joined. Keep database authentication, TLS and application authorization enabled. Don't join a production Wire on a shared runner.

- The normal CLI signs a fresh session identity for the selected Base, Wire and pinned gateway. The privileged worker gets a delegated key, not your controller private key. It connects outbound over iroh, even when the existing Host-to-Host transport is WireGuard or Tailscale. The gateway checks the enrolled grant and routes only authorized, explicitly registered TCP Callsigns. No arbitrary IP forwarding, UDP VPN or default-route change.
- Each name gets a distinct loopback IP and the original TCP port. basedef adds a marked block to the OS hosts file after binding the listeners. Use the **name**, not the loopback IP. `dig`, DNS-over-HTTPS, remote HTTP proxies, containers and applications with their own resolvers may bypass the laptop's hosts file. Test using the actual client. The container DNS endpoints `dns.wire` and `switchboard.wire` aren't application routes.
- Linux and macOS use local administrator privileges via sudo or doas. Start as your developer user so basedef signs with the correct controller. macOS also needs loopback aliases. On Windows, use an Administrator terminal under the same account. Persistent mode requires systemd or OpenRC on Linux, launchd on macOS, or Task Scheduler on Windows.
- Persistent mode installs a protected copy of the executable and a delegated profile. Leave and rejoin to update that copy, change the approved gateway pins or pick up changed private relay settings after the gateways are re-enrolled. Keep a trusted backup of the controller key, not the session profile.

## Automation and recovery

```sh
basedef --json --host api wire join --persist --yes
basedef --json wire status --base inference-demo
basedef --json wire leave --base inference-demo
```

Use `--jsonl` instead of `--json` for a foreground join. `--yes` approves the local changes; it doesn't bypass controller authorization or elevation. Non-interactive elevation needs a working non-interactive administrator path. Don't pass a password or private key on the command line.

- **No Wire pin:** check the destination, selected gateway and verified public pins. The Wire key is distinct from the control endpoint.
- **Denied or unavailable:** verify the live Switchboard version, developer ID, grant scope and expiry, and that the applied Wire actually has a receiver with both a Callsign and TCP port. `manifest check` alone can't verify remote access.
- **Name or port conflict:** inspect other sessions and existing local listeners. Don't delete unrelated hosts entries. A listener on all interfaces can prevent binding the original port.
- **Locked system hosts file:** finish the edit or wait for the other writer to release the file. If cleanup failed, run `basedef wire leave --base NAME --wire NAME` before joining again. Don't remove the file or its access controls.
- **Offline or stale:** inspect `wire status`. A persistent worker retries lost connectivity. After a hard kill or failed cleanup, run `wire leave --base NAME --wire NAME` with the affected Base and Wire, then join again. Loopback reachability isn't a health check for a remote backend.
