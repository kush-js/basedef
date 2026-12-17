# Example deployments

[Docs](README.md) · [Getting started](getting-started.md) · [Manifest](manifest.md)

Choose an exercise:

| Goal | What you need |
| --- | --- |
| [Run nginx privately](#run-a-private-web-server) | One disposable Docker Engine, no build |
| [Build, reject and roll back](first-deploy.md) | One Engine and Buildx, no registry |
| [Deploy API and inference independently](multiple-apps.md) | One or two Hosts and your own images. [Two-Service Manifest](examples/api-inference.yml) |
| [Run HAProxy on a dedicated ingress Host](load-balancers.md#haproxy-in-upstream-only-mode) | Three Hosts and one API image. [Upstream-only Manifest](examples/upstream.yml) |
| [Test cross-Host HTTP and Redis](multi-host.md) | Three Docker-ready Hosts and the standalone [lab Manifest](examples/three-host.yml) |
| [Deploy your own application](#connect-three-hosts) | Your registry, API and inference images; optional Cloudflare Tunnel overlay |

The lab and the application example are **different Bases**. Don't merge their files.

## Run a private web server

Use an empty directory and a disposable Linux Docker Engine. Run `docker context show` first. The agent gets administrative access to that Engine via the Docker socket. This example runs the agent, Switchboard and one web container and publishes **no ports**.

Run `basedef init` and replace the generated `basedef/basedef.yml` with:

```yaml
base: demo
hosts:
  dev: {address: local}
services:
  web:
    hosts: [dev]
    artifact: nginx:alpine
    callsign: web
    port: 80
    health: {path: /}
```

```sh
basedef manifest check
basedef setup web -P
basedef status web
basedef service exec web wget -qO- http://web.wire:80/
basedef logs web --lines 10
```

`-P` pulls the prebuilt image. Look for `web healthy 1/1 Release alpine` and the nginx welcome page. `callsign: web` and `port: 80` opt the Service into receiving connections on the default Wire. The request runs inside the web container, not against `localhost:80` on your laptop. The agent and state persist until you [clean up the demo](getting-started.md#clean-up-the-local-demo).

## Connect three Hosts

Host keys name machines; Service keys name applications. Here the `api` and `inference` Services run on Hosts with the same names. Redis runs on `db`: `redis` is the accessory key for CLI commands and `cache` is its Callsign.

All three workloads join the default Wire and explicitly receive as `api`, `inference` and `cache`. The API dials `inference.wire:8000` and `cache.wire:6379` over iroh. To target only the Redis placement on `db`, use `cache.db.wire:6379`. No reverse proxy or public application port is required.

See [Wire addressing](networking.md#addressing-and-traffic) to restrict callers to a named Wire, or [connect two Bases](networking.md#connect-two-bases) without granting deployment access.

[Download basedef.yml](examples/basedef.yml) and save it as `basedef/basedef.yml` in a separate project.

## Add a production destination

Save the overlay beside the Base Manifest. It changes the Host addresses, Base name and Redis volume, starts two API replicas, and adds Cloudflare Tunnel ingress. See [Ingress and certificates](ingress.md) before publishing a route.

[Download basedef.prod.yml](examples/basedef.prod.yml) and save it as `basedef/basedef.prod.yml`. This file is an overlay, **not** a [standalone Manifest](project-layout.md).

Validate both files from the project root, one level above `basedef/`:

```sh
basedef manifest check
basedef -d prod manifest check
```

These commands don't contact Hosts. Replace the sample addresses, registry paths, Dockerfiles and public domain before deploying. The Redis example demonstrates routing, not database hardening. Add authentication and a backup policy before storing real data.

Provide `SESSION_KEY` in `basedef/secrets` for the Base Manifest. For `-d prod`, put both `SESSION_KEY` and the Tunnel connector's `TUNNEL_TOKEN` in `basedef/secrets.prod`. Configure the [public Tunnel hostname](ingress.md#cloudflare-tunnel) to forward to `http://127.0.0.1:8080` and preserve Host. Follow [staged enrollment](getting-started.md#staged-enrollment-for-multiple-hosts) with `-d prod` on **every** command. After the API Deploy:

```sh
basedef -d prod status api
basedef -d prod --host api ingress logs --tunnel -n 20
curl -fsS https://api.example.org/health
```
