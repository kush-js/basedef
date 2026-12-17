# Connect three Hosts

[Docs](README.md) · [Host setup](hosts.md) · [Wire](networking.md) · [Application example](examples.md#connect-three-hosts)

Prove private communication before introducing your own images, registry or public domain. This lab uses nginx on two Hosts and a password-protected, **ephemeral** Redis on a third. The inference endpoint serves the nginx welcome page: it tests the network path, not model performance. Nothing requires a GPU.

| Host | Workload | Can receive at |
| --- | --- | --- |
| `api` | `api`, two nginx replicas | `api.compute.wire:80` and `api.state.wire:80` |
| `inference` | `inference`, one HTTP backend | `model.compute.wire:80` |
| `db` | `redis`, one accessory | `cache.state.wire:6379` |

A request from `db` to `api.state.wire/inference` makes **two** private hops. The API accepts it on `state`, then calls `model.compute.wire` on `compute`. `db` cannot dial the model directly. The API intentionally exposes that one HTTP operation, not a general network bridge.

## Prepare the lab

Use three separate, disposable Linux Docker Engines with verified SSH access. The operator needs the [CLI](getting-started.md#install-basedef), Docker CLI, SSH and OpenSSL. Each Host needs outbound access to Docker Hub and iroh discovery and relays. Ports 80 and 6379 are container ports only. Keep the Engines and SSH access private.

Create a new directory and initialize it:

```sh
mkdir wirelab
cd wirelab
basedef init
```

Replace only the generated `basedef/basedef.yml` with this file. Change all three `address` values to your trusted SSH destinations. Confirm the Base name `wirelab` isn't already in use.

[Download three-host.yml](examples/three-host.yml)

The lab uses public images at pinned **tags**, not immutable digests. `cmd` is an argument list. The `api` shell installs its small nginx configuration at startup, so it needs the standard writable nginx image. Redis reads its configuration from stdin. The lab disables persistence; never substitute a real database volume.

Generate a **new** password for this exercise only, once. The command appends to the private template without printing the value. Use hexadecimal characters because the value goes into a Redis configuration line.

```sh
(umask 077; printf 'LAB_REDIS_PASSWORD=' >> basedef/secrets && openssl rand -hex 32 >> basedef/secrets)
basedef manifest check
basedef callsign inference --wire compute
basedef --host db callsign redis --wire state
```

The addresses should be `model.compute.wire:80` and `cache.db.state.wire:6379`. The commands so far haven't contacted any Hosts. Check that `basedef/secrets` is ignored by Git and Docker. Only `api` and `redis` request this value.

## Enroll and apply

For already working Engines:

```sh
basedef host bootstrap
```

If the Hosts need Docker installed, use `basedef host setup --yes` **instead**, after reviewing the [privilege requirements](hosts.md). Verify the public `endpoint` and `wire` keys for each Host in `basedef/wirelab.pins.yml`. Enroll all three before continuing. A local `manifest check` alone cannot establish peer trust.

```sh
basedef manifest apply
basedef secrets check
basedef --host api switchboard routes
```

Each Host now has an agent for commands and a Switchboard for Wire traffic. A remote line such as `cache.db.state.wire:6379 -> Wire peer db` says which Switchboard will receive a connection, not whether Redis is ready. An unbooted local target can show `unavailable`.

## Start the dependencies first

```sh
basedef accessory boot redis
basedef --host db status redis
basedef deploy inference -P
basedef --host inference status inference
basedef deploy api -P
basedef status
```

Wait for Redis and inference to be healthy before the API. `-P` pulls the tag from `artifact`; there is no local build. The API health path tests nginx itself, not its dependencies. `api healthy 2/2` is the start of verification, not the end.

## Test from the actual callers

From the API, check the exact inference placement and ask Redis to authenticate and respond. The single quotes keep the operator shell from expanding the variable. Don't enable shell tracing or print the environment.

```sh
basedef --host api service exec api wget -qO- http://model.inference.compute.wire/
basedef --host api service exec api sh -c 'printf "AUTH %s\r\nPING\r\nQUIT\r\n" "$REDIS_PASSWORD" | nc -w 3 cache.db.state.wire 6379'
```

Look for the nginx page, then `+OK` and `+PONG`. A `NOAUTH` or `WRONGPASS` reply means a Redis server answered: compare the secret sources and the running Releases before investigating packet routing. A TCP readiness check doesn't authenticate to Redis.

Now traverse both HTTP hops from Host `db`:

```sh
basedef --host db accessory exec redis wget -qO- http://api.state.wire/health
basedef --host db accessory exec redis wget -qO- http://api.state.wire/inference
basedef --host inference logs inference -n 5
```

Expect `api ready`, the backend's nginx page and a corresponding request in the inference log. `exec` uses the first replica on the selected Host. Traffic through a Callsign can reach either ready API replica.

## Prove the negative case

This request **should fail**. Redis is not a member of `compute`:

```sh
basedef --host db accessory exec redis wget -T 3 -qO- http://model.compute.wire/
```

The same HTTP path worked through `api.state.wire` because the API belongs to both Wires. `model.wire` and `inference.compute.wire` aren't aliases either. Membership restricts DNS and connections through Switchboard, not direct traffic between containers on a shared Docker bridge.

## Interrupt one dependency

On this lab only, stop inference. The API process is still ready but the proxied request should fail because there's no second inference placement.

```sh
basedef --host inference service stop inference
basedef status api
basedef --host inference switchboard routes
basedef --host db accessory exec redis wget -T 10 -qO- http://api.state.wire/inference
```

Start it again, then make a **new** request:

```sh
basedef --host inference service start inference
basedef status inference
basedef --host db accessory exec redis wget -qO- http://api.state.wire/inference
```

If it doesn't recover, compare `switchboard routes` on `api` and `inference`, check `service logs inference`, and follow the [iroh checks](iroh.md). Don't discard the pins to force a reconnection.

## Retire the lab

After confirming these are the disposable targets, remove the callers first, then the backends. These commands delete retained Releases too.

```sh
basedef --host api service remove api --yes
basedef --host inference service remove inference --yes
basedef --host db accessory remove redis --yes
basedef status
```

For permanent retirement, on **each** lab Engine verify `docker ps -a --filter label=basedef.base=wirelab` shows only `bd-wirelab-agent` and `bd-wirelab-switchboard`. Stop and remove both, then remove the `bd-wirelab-wire` and `bd-wirelab` networks, `bd-wirelab-state` volume and, if imported, the `basedef-agent:wirelab` image. Use the [demo cleanup sequence](getting-started.md#clean-up-the-local-demo) with these names, or destroy the disposable VMs. Remove the lab password and archive or retire the lab pins. Do not remove shared Docker images, other Bases or the operator key.

For your own application, use the [three-Host build example](examples.md#connect-three-hosts). It uses the same Host and Service keys but different Callsigns, ports, storage and secret requirements; don't apply it as an overlay on this lab.
