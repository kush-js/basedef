# Run Redis and PostgreSQL as accessories

[Docs](README.md) · [Services](services.md) · [Secrets](secrets.md) · [Wire](networking.md) · [Operations](operations.md)

How do you ship new API code without restarting the database? Put the database under `accessories`, not `services`. A normal `basedef deploy` leaves accessories alone. Updating an accessory stops its old container **before** creating the next one, so two Releases don't deliberately write to the same data directory at once. Plan for downtime.

## Choose one Host for the data

Use the [example Manifest](examples/basedef.yml) adapted as `basedef/basedef.yml`, with enrolled Hosts and verified pins. `redis` is the command target, `data` is its Host, and `cache` is the receiving Callsign. `api` on `edge` connects to `cache.wire:6379`. No database port is published on the Host.

An accessory must have **one replica per listed Host**. Listing another Host starts another instance; it does not copy data, configure replication or elect a writer. Even identical local Docker volume names on two Hosts refer to different storage. Use an exact address such as `cache.data.wire:6379` when only that placement is correct. A nearest name is appropriate only for interchangeable targets.

Use a prebuilt Artifact. Neither `build` nor `deploy` selects accessories. A tag in `artifact` selects that tag by default; `accessory boot redis --version 7-alpine` explicitly selects it for the configured repository. Tags can move. Pin a verified digest for reproducible pulls; a different version can't override it. `--local-image` requires admin and the image on each selected Engine.

## Boot Redis and check the caller

The example already mounts `inference-demo-data:/data` for `redis:7-alpine`. The volume preserves what Redis writes, not every in-memory change. For a **new, empty** instance, you can add these fields under `accessories.redis` to enable append-only persistence and allow time for startup:

```yaml
cmd: ["redis-server", "--appendonly", "yes"]
health: {timeout: 90, interval: 2}
```

Don't convert an existing snapshot-only database by just changing the command and restarting. Follow the [Redis persistence procedure](https://redis.io/docs/latest/operate/oss_and_stack/management/persistence/) to back up, convert live and verify the rewrite first.

The example uses an unauthenticated cache for a trusted demo. Before storing real data, provision Redis ACLs and client credentials through protected configuration, not `cmd` or `env.clear`. Restrict [Wire membership](networking.md#addressing-and-traffic); it isn't a firewall between containers on one Engine.

With `SESSION_KEY` available for the example API, install the reviewed Manifest and boot Redis:

```sh
basedef manifest check
basedef manifest apply
basedef --host data accessory boot redis
basedef --host data accessory status redis
basedef --host data accessory exec redis redis-cli ping
basedef --host data accessory exec redis redis-cli INFO persistence
```

Look for `PONG` and check `loading`, `aof_enabled` and write status against your policy. This tests Redis locally. Once the API is running, exercise a cache read through it. If its image includes `redis-cli`, `basedef --host edge service exec api redis-cli -h cache.wire -p 6379 ping` tests the demo's cross-Host path.

## Initialize a PostgreSQL database

To add a database alongside Redis, insert **this entry under `accessories`** in the same Manifest. Use a fresh, environment-specific volume. This path is for the [official PostgreSQL 16 image](https://github.com/docker-library/docs/blob/master/postgres/README.md); check the mount layout before changing major versions.

```yaml
postgres:
  hosts: [data]
  artifact: postgres:16-alpine
  callsign: db
  port: 5432
  volumes: [inference-demo-pg16:/var/lib/postgresql/data]
  env:
    clear:
      POSTGRES_DB: inference
    secret:
      POSTGRES_PASSWORD: dotenv://PG_BOOTSTRAP_PASSWORD
  health: {timeout: 120, interval: 2}
```

Set `PG_BOOTSTRAP_PASSWORD` privately in the operator's `basedef/secrets`, alongside the existing `SESSION_KEY`. Accessories don't inherit top-level `env`. This binding passes the bootstrap password as Docker environment data to PostgreSQL, **not** to the API. Protect Docker and `exec` access.

```sh
basedef manifest check
basedef manifest apply
basedef --host data secrets check
basedef --host data accessory boot postgres
basedef --host data status postgres
basedef --host data accessory exec postgres pg_isready -h 127.0.0.1 -U postgres -d inference
basedef --host data accessory exec postgres psql -X -w -U postgres -d inference -c 'SELECT 1'
```

On an empty data directory the image initializes the cluster, sets the `postgres` superuser password and creates `inference`. Its temporary initialization server listens on a Unix socket, not the container TCP port. If initialization scripts fail partway through, a restart with a populated directory may skip them. Inspect the data before trying again; never erase the directory to clear a timeout.

Neither database speaks HTTP. Omit `health.path`: the agent checks running state, any image health check and TCP connectivity. A socket can open before recovery finishes. `pg_isready` checks acceptance, not credentials; the local socket query doesn't prove remote login either. Provision a restricted application role, configure [PostgreSQL authentication and TLS](networking.md#postgresql-over-tcp) and test a real query from the API against `db.data.wire:5432`. Don't give it the bootstrap account.

## Back up and rotate before replacement

- **PostgreSQL:** run [database-aware backups](https://www.postgresql.org/docs/16/backup-dump.html) from an authorized backup client. For logical dumps capture each database with `pg_dump` and cluster roles and tablespaces with `pg_dumpall --globals-only`. Don't pipe a dump through `basedef accessory exec`: its output is buffered, size-limited and prefixed text. A [major upgrade](https://www.postgresql.org/docs/16/upgrading.html) needs a migration plan, not a tag change.
- **Redis:** keep completed RDB snapshots or use the Redis 7 multipart AOF backup procedure, including the manifest and all parts, without a concurrent rewrite. Keep encrypted copies off the Host and test both restores in isolation.
- **Credentials:** changing `POSTGRES_PASSWORD` and recreating a container does **not** reset a role in an existing cluster. Rotate in the database through a secure administrative session. For clients, provision replacement access, [refresh the secret source](secrets.md#rotate-and-verify), recreate consumers, verify new connections and only then revoke old access. Never put passwords in CLI arguments.

## Update or retire an accessory

Schedule a window, pause writers, verify the backup and allow enough `boot.stop_timeout` for clean shutdown. Apply any reviewed configuration changes first. For example, to replace Redis using the selected prebuilt reference:

```sh
basedef --host data accessory releases redis
basedef --host data accessory reboot redis
basedef --host data status redis
basedef --host data accessory logs redis -n 40
```

`boot` and `reboot` do the same work, even if a Release exists. `setup api` only boots accessories without any Release on the selected Hosts. It does not replace, restart or resume an existing accessory, even if stopped or degraded. [Health monitoring](health.md) never automatically restarts or rolls back an accessory. The agent resolves the image before stopping the old container. Creation, secret injection and readiness happen after the stop. On candidate rejection it tries to discard the candidate and restart the previous container if it wasn't deliberately stopped. Check Status, data and client access; that restart isn't a restore.

`accessory restart redis` interrupts the existing container without refreshing settings. Use `accessory stop redis` and `accessory start redis` for a longer pause. An admin can use `basedef --host data rollback --service redis` only if a previous Release is retained and compatible with today's data. It uses the retained image with **current** settings and secrets.

**Destructive:** `basedef --host data accessory remove redis --yes` stops Redis and removes current and retained containers and their Release secret volumes. Container-local data and anonymous volumes can be lost. Explicitly named data volumes and Host bind paths remain; no backup or migration is performed. Verify recovery before removal, then edit placement and [apply to affected Hosts](operations.md#move-or-retire-a-workload). Stopping alone doesn't clear Release history.
