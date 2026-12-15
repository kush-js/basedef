# Example deployments

[Docs](README.md) · [Getting started](getting-started.md) · [Manifest](manifest.md)

## Run a private web server

Use an empty directory and a disposable Linux Docker Engine. Run `docker context show` first. The agent gets administrative access to that Engine via the Docker socket. This example deploys one container and publishes **no ports**.

Save this as `basedef.yml`:

```yaml
base: demo
hosts:
  dev: {address: local}
services:
  web:
    hosts: [dev]
    artifact: nginx:alpine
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

`-P` pulls the prebuilt image. Look for `web healthy 1/1 Release alpine` and the nginx welcome page. The request runs inside the Docker network, not against `localhost:80` on your laptop. The agent and state persist until you [clean up the demo](getting-started.md#clean-up-the-local-demo).

## Connect three Hosts

The API runs on `edge`, inference on `gpu` and Redis on `data`. The API dials `inference.wire:8000` and `cache.wire:6379` over iroh. `cache` is the Redis accessory’s Callsign. No reverse proxy or public application port is required.

[Download basedef.yml](examples/basedef.yml)

## Add a production destination

Save the overlay beside the Base Manifest. It changes the Host addresses, Base name and Redis volume, starts two API replicas, and adds Cloudflare Tunnel ingress. See [Ingress and certificates](ingress.md) before publishing a route.

[Download basedef.prod.yml](examples/basedef.prod.yml)

Validate both files locally in the download directory:

```sh
basedef manifest check
basedef -d prod manifest check
```

These commands don't contact Hosts. Replace the sample addresses, registry paths, Dockerfiles and public domain before deploying. Provide `SESSION_KEY` in `.basedef/secrets` and both `SESSION_KEY` and `TUNNEL_TOKEN` in `.basedef/secrets.prod` for production. Follow [staged enrollment](getting-started.md#staged-enrollment-for-multiple-hosts) to bring up Redis and inference before the API.
