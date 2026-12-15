# Run an API and a worker from one image

[Docs](README.md) · [Manifest](manifest.md) · [Deployments](deployments.md) · [Accessories](accessories.md) · [Logs and exec](logging.md)

How do you add a queue consumer without opening another port or restarting the API every time you change the worker count? Give each process its own Service. Two Services can share an Artifact but have separate commands, placements, credentials, readiness checks and Release histories.

Have two different images or repositories instead? [Run an API and inference server on one Base](multiple-apps.md) with a private connection and separate release pipelines.

## Add a worker to the API project

Start with the [three-Host example](examples/basedef.yml) adapted to your project as `basedef/basedef.yml`. Keep `api` on `edge`, `inference` on `gpu` and `redis` on `data`. Add **this entry under `services`**, alongside `api`. This assumes your API image also contains a long-running `/app/bin/worker` that consumes the `reports` queue, accepts `REDIS_URL` and can run as UID 1000.

```yaml
worker:
  hosts: [edge]
  artifact: registry.example.org/team/api
  builder: {context: ./api, dockerfile: ./api/Dockerfile}
  cmd: ["/app/bin/worker", "--queue", "reports"]
  user: "1000:1000"
  replicas: 2
  cpus: 0.5
  memory: 536870912
  labels:
    org.example.team: reporting
  env:
    clear:
      REDIS_URL: redis://cache.wire:6379
```

Don't copy the example's `<<: *http` into this worker. It would inherit an HTTP health path without a port. The worker doesn't inherit `api.env` either. Top-level `env` applies to **all Services**; an entry on a Service overrides the same name in the same map. Keep the API's `SESSION_KEY` under `services.api.env.secret` so the worker doesn't receive it. See [secrets](secrets.md) for file ownership and rotation.

The workload key, here `worker`, must be a lowercase DNS label unique across Services and accessories. It's the name to use for commands and grants. A Docker label such as `org.example.team` is metadata on each container, not a Host tag for `--tag`. Label values are strings; `basedef.*` is reserved. The agent adds `basedef.service` and `basedef.release` itself.

## Choose a command the image can run

Omit `cmd` to keep the image default. A nonempty list replaces Docker `Cmd`, **not** `ENTRYPOINT`. Each list item is one argument. The example works with no entrypoint or one that runs the supplied command. If the entrypoint is already `/app/bin/worker`, use `cmd: ["--queue", "reports"]` instead. Check that a shared image doesn't always launch the web server regardless of its arguments.

There is no implicit shell or variable expansion. If the image includes `/bin/sh` and can run arbitrary commands, this alternative replaces just `services.worker.cmd` and supplies a default queue when `QUEUE` is unset:

```yaml
cmd: ["/bin/sh", "-c", 'exec /app/bin/worker --queue "${QUEUE:-reports}"']
```

`exec` here replaces the shell so the worker can handle shutdown signals. Run the process in the foreground. The agent sets Docker's `unless-stopped` restart policy; a Service is not a way to run a migration exactly once.

## Bind a listener or just make calls

Configure the API **inside the container** to listen on `0.0.0.0:3000`, not only `127.0.0.1`. `port: 3000` tells the agent where to connect; it doesn't configure the process, set a `PORT` variable or publish a Host port. Replicas can all listen on 3000 because they have separate container addresses.

- **Receive:** `callsign: api` plus `port: 3000` registers `api.wire:3000` and `api.edge.wire:3000` on the default Wire. A port alone allows a readiness check but no inbound Wire route. A Callsign alone reserves a name without a listener. [Public ingress](ingress.md) is separate.
- **Call:** the worker needs neither field. It joins `[default]` by omission and can call `cache.wire:6379` because `redis` joins that Wire and receives as `cache`. For a named Wire, [join both ends](networking.md#addressing-and-traffic). An explicit `wires` list replaces the default; `wires: []` without a Callsign opts out of Wire access, not all container networking.

## Decide what ready means

The agent checks each container is running, not restarting and, if Docker reports health, `healthy`. An image-level check written only for the API will also run in a worker built from that image. Make it role-aware or use separate images. Without a port or image check, a running worker passes even if it can't consume jobs. Verify a safe test job reaches completion.

With a port, the agent also connects to the container's Base-network IP. Without `health.path` it tries TCP with a two-second connect timeout. With a path it sends a plain HTTP GET, allows three seconds and requires 2xx without following redirects. Serve the path without a public hostname, login or HTTPS redirect.

Every candidate replica on that Host must pass in one round. The default budget is 60 seconds with a one-second interval between attempts; the example's API uses 60 and 2. After cutover, [health recovery](health.md) uses the same timeout for sustained failures. The default action restarts only the affected Service replica.

## Size replicas and storage for overlap

`replicas` defaults to one **per Host**. Two on `edge` means two workers, each limited to half a CPU and 536870912 bytes (512 MiB). Those are positive limits, not reservations. Two on each of two Hosts would mean four workers. `boot.limit` batches Hosts, not containers.

During a normal Deploy, two old and two new workers can consume jobs on `edge` at once, even before readiness succeeds. Leave capacity for both, make processing safe to retry and handle shutdown within `boot.stop_timeout`. `boot.drain` delays stopping the old replicas; it doesn't pause consumers or wait for a queue to empty.

For an API that reads static assets and supports concurrent cache writers, add this fragment under `services.api`:

```yaml
volumes:
  - /srv/inference-demo/assets:/app/assets:ro
  - inference-demo-api-cache:/app/cache
```

Prepare the bind source and permissions on each target Host, not your laptop. The named volume persists across Releases on that Engine. Every local replica and overlapping Release gets the **same** mounts. Choose distinct volume names per environment. Never mount the Docker socket. Use a [stop-first accessory](accessories.md) for an exclusive database directory.

## Deploy, inspect and stop one role

With enrolled Hosts, working dependencies and the example's secrets in place, review and apply the full Manifest. Build one new tag and explicitly select it for both roles:

```sh
basedef manifest check
basedef manifest apply
basedef build push api --version v42
basedef --host edge deploy api -P --version v42
basedef --host edge service boot worker --version v42
basedef --host edge status worker
basedef --host edge service releases worker
basedef --host edge logs worker -n 30
```

A bare `deploy` processes Services separately, even with a shared repository. `boot` and `reboot` both create a prebuilt Release. To change the count, edit `replicas`, apply and run `basedef --host edge service reboot worker --version v42` for that published tag. Apply changes desired counts and probes immediately; it doesn't resize containers. A port or path change can therefore make the old Release fail checks before the new one starts.

For a maintenance pause, use `basedef --host edge service stop worker`, then `basedef --host edge service start worker`. `restart` interrupts the same containers; none of these picks up a new environment. If a candidate fails, inspect the current Release before [retrying or rolling back](deployments.md#rolling-back-safely). **Removal is destructive:** `service remove worker --yes` discards all recorded worker Releases on the selected Hosts. [Remove before dropping a placement](operations.md#move-or-retire-a-workload).
