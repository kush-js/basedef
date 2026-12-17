# Run a Wire over Tailscale or Headscale

[Docs](README.md) · [Wire and Callsigns](networking.md) · [Host enrollment](getting-started.md) · [Secrets](secrets.md)

Should each Base join the tailnet as its own node, or should it use a node you already manage on the Host? Choose **userspace** to keep the Base's node identity and state separate. Choose **host** to reuse an existing Tailscale installation with a stable tailnet IPv4 address on every Host.

Both modes carry authenticated TCP streams **between Switchboards**. Neither joins application containers to the tailnet, advertises a subnet, publishes Redis to tailnet users or supplies SSH access. `control.transport: tailscale` is a separate [Docker-over-SSH option](control-and-ci.md#control-paths), not a consequence of choosing this Wire.

## Join with managed userspace nodes

Start with the [three-Host example](examples/basedef.yml), or the [disposable lab](iroh.md#three-host-lab) for a test without custom images. Replace the top-level `wire` section with **one** configuration below. Keep any explicit, verified `wire.peers` entries. Don't change `wires` or workload memberships just to change transports.

```yaml
wire:
  transport: tailscale
  tailscale:
    mode: userspace
    auth_key: env://TS_AUTHKEY
    port: 16421
```

Prepare [Docker-ready Linux Hosts](getting-started.md#prepare-a-remote-host). Each Engine needs the Tailscale image; the managed nodes need outbound connectivity to their coordination server and relay infrastructure. Permit the nodes to use TCP forwarding. No Host Tailscale installation, published Host port or `/dev/net/tun` is required. The helper runs without `NET_ADMIN`; Switchboard needs it for the internal Wire bridge.

For new Hosts, arrange for your secret manager to export `TS_AUTHKEY` on the operator machine. Use a narrowly scoped enrollment key for **each** node. Run the following for `api`, then repeat for `inference` and `db`, changing both the selector and the exported value each time:

```sh
basedef manifest check
basedef --host api host bootstrap --env TS_AUTHKEY
```

Pass only the variable **name**. Changing the enrolled environment requires [planned re-enrollment](upgrading.md#upgrade-an-enrolled-host) with `--replace` and all other required `--env NAME` options again. If you use `dotenv://` instead, a single reference sends the **same** value to each selected Host that needs it. A single-use key cannot enroll three nodes that way.

Review the saved public `endpoint` and `wire` pins for all Hosts. The first is for control; the second authenticates the peer with mutual TLS inside the tailnet. A tailnet IP, an ACL or a valid auth key cannot substitute for the Wire pin. Explicit pins in the merged Manifest override `basedef/<base>.pins.yml`.

## Point userspace nodes at Headscale

Use v0.2.1 or newer agents and keys issued by your Headscale server. Use this **instead** of the preceding block; the variable name can stay the same, but its source must change.

```yaml
wire:
  transport: tailscale
  tailscale:
    mode: userspace
    login_server: https://headscale.example.org
    auth_key: env://TS_AUTHKEY
```

Use a canonical HTTPS origin reachable by every helper, with no path beyond an optional trailing slash, credentials, query, fragment or extra flags. For isolated labs only, HTTP is accepted on a literal private or loopback IPv4 address. Loopback means the shared Switchboard/helper network namespace, **not** the Host OS. Omit `login_server` for the normal Tailscale coordination service.

The helper persists node identity in `bd-<base>-tailscale-state`. A custom origin adds a server-specific hash to that volume name. Changing servers selects separate state; arrange authorization on the new server and retire old nodes separately. Removing the helper doesn't revoke the previous node. Protect the volume and never copy it between Hosts.

A returning node can reuse its authorization. The `auth_key` reference must still resolve on reconciliation, even with saved state. Changing the key alone doesn't force an authorized node to log in under another identity.

## Set policy and resolve peer names

For the example's API calls, allow `api` to initiate **TCP 16421** to `inference` and `db`, with replies. Identify the actual Base nodes in your policy. Add reverse initiations only for callers that need them, including any [ingress backends](load-balancers.md). Don't grant the whole tailnet access or open 6379 and 8000 on Hosts.

In userspace Switchboard dials through the helper's private SOCKS listener on `127.0.0.1:16422`. The receiving helper forwards the selected tailnet TCP port to `127.0.0.1:16421`. Its readiness endpoint is on loopback port 16423. Don't publish either helper listener.

The helper resolves peer names through MagicDNS, not the application's `.wire` DNS. For the reference Base, check for `bd-inference-demo-api`, `bd-inference-demo-inference` and `bd-inference-demo-db`. Long names are shortened with a hash. If MagicDNS is unavailable or a generated name differs from the registered one, add `addresses: {db: 100.90.0.3}` under `wire.tailscale`, substituting the **actual** node IP. Each entry overrides lookup for that destination only. It doesn't assign the IP. Use unique addresses within `100.64.0.0/10`.

## Reuse Host nodes

First confirm each Host is already joined, owns the configured address and can reach its peers. Apply the policy to those nodes, using **TCP 17421** for this alternative example:

```yaml
wire:
  transport: tailscale
  tailscale:
    mode: host
    port: 17421
    addresses:
      api: 100.90.0.1
      inference: 100.90.0.2
      db: 100.90.0.3
```

Every Host must have an address. Omit `auth_key` and `login_server` entirely, including inherited settings from [destination overlays](manifest.md#destinations-and-yaml-reuse). In either mode `port` defaults to `16421` and must be 1024–65535.

Bootstrap publishes Switchboard's container TCP port **16421** only on the specified tailnet IP and Host port. For `api` that's `100.90.0.1:17421`. No managed node or Host networking mode is used. On a new installation run `basedef host bootstrap`. Neither Apply nor a routine agent upgrade changes this Docker binding. To **add, change or remove** it, use the intended Manifest and re-enroll each affected Host during maintenance, for example:

```sh
basedef manifest check
basedef --host api host bootstrap --replace
```

Repeat **every** required `--env NAME` option. `--replace` recreates both containers and interrupts private traffic while retaining the state volume. It enrolls the current controller as an administrator, so use the approved enrollment identity. Verify the returned pins.

## Apply and verify both ends

Plan a maintenance window for transport changes. With all Hosts enrolled and the [operator secrets](secrets.md#start-with-an-env-file) ready, run:

```sh
basedef manifest apply
basedef secrets check
basedef --host api switchboard routes
```

Authorize new nodes promptly. Userspace setup waits up to 35 seconds for local readiness, not for a successful call to another Host. If it times out, check key resolution, node approval, server reachability and Serve permissions, then repeat Apply. A failed batch can leave later Hosts untouched.

Start the [example workloads](getting-started.md#staged-enrollment-for-multiple-hosts) if needed. From an API image with `redis-cli`, test `basedef --host api service exec api redis-cli -h cache.db.wire -p 6379 ping`. For the disposable lab, use its [named Wire probes](iroh.md#probe-the-wire) instead. Expect a Redis `PONG`, not just a successful DNS lookup.

If only remote calls fail, compare node identity, MagicDNS overrides and the **destination** port with the policy. For Host mode, inspect `docker port bd-inference-demo-switchboard 16421/tcp` on the target Engine. If a component is offline, check the Engine and [shared state](recovery.md#when-the-agent-itself-is-offline) first. After a transport change, reapply the intended configuration everywhere and open fresh client connections. To undo a switch, restore the prior settings, bindings and credentials before applying again; a Service rollback won't change the tailnet.
