# Connect Wire peers with WireGuard

[Docs](README.md) · [Wire and Callsigns](networking.md) · [Host enrollment](getting-started.md) · [Secret sources](secrets.md)

Can every Host receive UDP from the others? Use a **direct mesh**. If the Hosts can only initiate outbound connections, use an **external hub** that can receive UDP and forward between peers. Both designs give Switchboard a path to another agent, not a general-purpose VPN for containers or the Host OS.

## Prepare three Hosts and two sets of keys

Use the [example Manifest](examples/basedef.yml) or the [three-Host lab](iroh.md#three-host-lab). Both place `api` and `inference` on Hosts with the same names and `redis` on `db`. Replace the top-level `wire` section with **one** block below, retaining any explicitly managed `wire.peers` pins. Use a separate [Docker-ready Linux Engine](getting-started.md#prepare-a-remote-host) for each Host. Each Engine needs access to the `ghcr.io/windtf/wireproxy` image. The helper uses userspace WireGuard, not a Host interface, Docker socket, TUN device or `NET_ADMIN` capability.

Keep the identities separate:

1. **WireGuard:** generate a distinct WireGuard keypair for each Host using a trusted key tool. Derive and verify the public half against each private half before distributing it. The keys are standard base64 encodings of 32 bytes. The `public_key` examples below are deliberately synthetic, valid for a local structure check only. **Replace them before Apply.**
2. **basedef:** `host bootstrap` saves each Host's public `endpoint` for control and `wire` for mutual TLS between agents. Verify and distribute `basedef/<base>.pins.yml`. Explicit entries in `hosts.<host>.endpoint` and `wire.peers` take precedence over these saved pins. Don't use either identity as a WireGuard key. A valid tunnel alone cannot authenticate a Wire peer.

These examples use unique [dotenv names](secrets.md#start-with-an-env-file) in the operator's protected `basedef/secrets` file. Store the private values under `WG_API`, `WG_INFERENCE` and `WG_DB`. Keep the file out of Git and Docker build contexts. Apply sends each Host only its own WireGuard value; the agent stores a private plaintext snapshot. Don't reuse these names in workload secrets.

## Direct mesh: publish UDP deliberately

```yaml
wire:
  transport: wireguard
  wireguard:
    hosts:
      api:
        address: 10.73.0.1
        private_key: dotenv://WG_API
        public_key: cHVibGljIGV4YW1wbGUga2V5IGZvciBhcGkgICAgICA=
        endpoint: api.vpn.example.org:51820
      inference:
        address: 10.73.0.2
        private_key: dotenv://WG_INFERENCE
        public_key: cHVibGljIGV4YW1wbGUga2V5IGZvciBpbmZlcmVuY2U=
        endpoint: inference.vpn.example.org:51821
      db:
        address: 10.73.0.3
        private_key: dotenv://WG_DB
        public_key: cHVibGljIGV4YW1wbGUga2V5IGZvciBkYiAgICAgICA=
        endpoint: db.vpn.example.org:51822
```

The `hosts` map must match **every** Manifest Host exactly. Choose unique private IPv4 tunnel addresses, without a prefix length. Each peer gets a `/32` route for each other Host, not a route for the whole subnet.

The three address fields serve different purposes:

- `hosts.db.address` at the Manifest root is the SSH destination for bootstrap.
- `wire.wireguard.hosts.db.address` is the helper's tunnel IP, `10.73.0.3` here.
- `wire.wireguard.hosts.db.endpoint` is the **UDP destination** other peers use. It must resolve and be reachable from their helpers. Use a hostname, IP or bracketed IPv6 address with a nonzero port, not an HTTP URL.

**Applying this configuration publishes UDP on the Hosts.** Docker maps each endpoint's port to UDP 51820 in that Host's helper. The endpoint hostname is **not** a bind restriction: basedef doesn't specify a Host IP for this publication. Restrict exposure to the other peers at the network boundary. For example, permit `api` and `inference` to reach `db` on UDP **51822**, and the corresponding paths to `api` on 51820 and `inference` on 51821. Check return traffic and any NAT forwarding. A web proxy or HTTP tunnel won't carry these datagrams.

## Outbound spokes: supply your own hub

Replace the entire direct configuration. Don't just add `hub`: inherited per-Host `endpoint` entries conflict with hub mode.

```yaml
wire:
  transport: wireguard
  wireguard:
    hub:
      endpoint: hub.example.org:51820
      public_key: cHVibGljIGV4YW1wbGUga2V5IGZvciBodWIgICAgICA=
    hosts:
      api: {address: 10.73.0.1, private_key: dotenv://WG_API}
      inference: {address: 10.73.0.2, private_key: dotenv://WG_INFERENCE}
      db: {address: 10.73.0.3, private_key: dotenv://WG_DB}
```

Use the verified **hub public key**. The hub retains its own private key. Per-Host public keys are optional in this Manifest, but the hub operator still needs all three. The hub is not another basedef Host. Before switching, arrange:

- Outbound UDP from each spoke to `hub.example.org:51820`, replies back and a reachable UDP listener on the hub. No spoke publishes a WireGuard port.
- One peer on the hub per Host, pairing each public key with exactly its matching `/32`. Enable routing and forwarding between those peers. A handshake with the hub doesn't prove forwarding works.
- For the API's two dependencies, permit inner **TCP 16421** from `10.73.0.1` to `10.73.0.2` and `10.73.0.3` and established replies. Add other initiating directions only as required. Don't expose port 16421 on the public network.

Each spoke routes only the **other** Host addresses through the hub. Both modes configure a 25-second persistent keepalive. The hub is a shared dependency; there is no automatic direct or iroh fallback for same-Base traffic. [Foreign peers](iroh.md#grant-one-direction-across-bases) still use iroh.

## Apply and test an exact route

```sh
basedef manifest check
basedef host bootstrap
basedef manifest apply
basedef secrets check
```

Bootstrap is for new Hosts. On enrolled Hosts, a WireGuard change normally needs only administrative Apply. If using `env://WG_API` instead of `dotenv://WG_API`, provide the exported name with `basedef --host api host bootstrap --env WG_API` during enrollment. To update an existing agent environment use `--replace`, repeating **all** required names for that Host. Never forward one private key to all Hosts.

After starting the [example workloads](getting-started.md#staged-enrollment-for-multiple-hosts), use an API image with `redis-cli` for this test:

```sh
basedef --host db status redis
basedef --host api switchboard routes
basedef --host api service exec api redis-cli -h cache.db.wire -p 6379 ping
```

Look for `PONG`. For the disposable lab use [its authenticated probes](iroh.md#probe-the-wire) instead: Redis is at `cache.db.state.wire:6379` and `inference` must not resolve that name. The application connects on 6379; only the agents' mutually authenticated stream crosses the tunnel on TCP 16421.

## Diagnose a failed switch

- **Helper fails to start:** check the agent with `basedef --host db host logs --lines 50`. Check image access, private-key format and port conflicts. On the reference Base's `db` Engine, `docker port bd-inference-demo-wire-transport 51820/udp` should show Host port 51822 in direct mode. Don't dump the helper configuration; it contains the private key.
- **Helper runs, but the request stalls:** `secrets check` verifies resolution, not key pairing or a handshake. Compare the public keys, endpoint DNS, UDP policy and `/32` ownership. In hub mode check both spokes' handshakes and the hub's forwarding policy. Check the receiver's local readiness and Wire pins too.
- **Interrupted Apply or rotation:** plan for mixed settings to break existing connections. Check each Host's `audit`, repair the failing Host, then apply the intended configuration everywhere. Reconciliation can restage an interrupted helper. Reconnect clients and repeat the exact request. To undo, restore the previous Manifest, key sources and external routing, then reapply. Leaving [Host Tailscale](tailscale.md#reuse-host-nodes) also requires agent replacement to remove the old TCP binding.
