# Your first Deploy and rollback

[Docs](README.md) · [Install the CLI](getting-started.md#install-basedef) · [Deploy commands](commands.md#deploy-and-build)

Build a small website, run two replicas, publish a second version and deliberately break a third. You'll use the response body to tell which version is serving, then roll back without rebuilding. Nothing listens on a public port.

Use a disposable Linux Docker Engine with API 1.44+, Docker Buildx and access to pull `nginx:alpine`. No registry account, Git checkout or domain is needed. For a simpler pull-only example, use the [nginx quickstart](examples.md#run-a-private-web-server).

## Check the target

```sh
basedef --version
docker context show
docker version
docker buildx version
docker ps -a --filter label=basedef.base=fieldbook
```

`address: local` means the Engine selected by your Docker CLI. `DOCKER_HOST` or a remote context can put this exercise on another machine. Use an Engine where Docker socket access for both the agent and Switchboard is approved and `fieldbook` is unused. Stop if that name, the networks or the image tags below belong to another project.

## Create the project

Start in a new directory. Keep the build context in `web/` so the operator's `basedef/` directory is never sent to the builder.

```sh
mkdir fieldbook
cd fieldbook
basedef init
mkdir -p web/public
printf 'release one\n' > web/public/index.html
printf 'ready\n' > web/public/health
```

Save this as `web/Dockerfile`:

```dockerfile
FROM nginx:alpine
COPY public/ /usr/share/nginx/html/
```

Replace the **newly generated** `basedef/basedef.yml` with this Manifest. The starter's hook samples stay inactive. There are no secrets to set.

```yaml
base: fieldbook
hosts:
  dev: {address: local}
services:
  web:
    hosts: [dev]
    artifact: fieldbook/web
    builder: {context: ./web, dockerfile: ./web/Dockerfile}
    replicas: 2
    callsign: web
    port: 80
    health: {path: /health, timeout: 10, interval: 1}
boot: {drain: 2, retain: 3}
```

`web` is the CLI workload key. The identical Callsign is an explicit choice. `port` is the container's port, not a Docker port mapping. `health.path` makes each new replica serve a successful HTTP response before it can take traffic.

## Build and start version one

```sh
basedef manifest check
basedef build dev web --version one
basedef setup web --local-image --version one
```

1. Validation reads the Manifest locally. It doesn't check the Dockerfile or contact Docker.
2. `build dev` uses Buildx `--load` to put `fieldbook/web:one` in your Docker client's image store. Confirm the selected Engine is also `dev`.
3. `setup` enrolls `dev`, saves public pins, applies the Manifest and deploys the first Release. `--local-image` tells the agent to use the image already there. `-P` would still pull from a registry.

A successful run creates `bd-fieldbook-agent` for control, `bd-fieldbook-switchboard` for private networking, their private state volume, two Docker networks and two web containers. There are no accessories in this example. If the agent says the image is unavailable, check `docker image inspect fieldbook/web:one` on the **target Engine** before changing anything else.

## Prove the route

```sh
basedef status web
basedef callsign web
basedef --host dev callsign web
basedef switchboard routes
basedef service exec web wget -qO- http://web.wire/
basedef logs web --lines 5
```

Look for `web healthy 2/2 Release one`, `web.wire:80` and `web.dev.wire:80`. The request prints `release one` with a Host prefix. It starts inside a managed container, goes through Switchboard and can land on either replica. Calling `localhost:80` on your workstation would test something else.

## Change the response

```sh
printf 'release two\n' > web/public/index.html
basedef build dev web --version two
basedef deploy web --local-image --version two
basedef service releases web
basedef service exec web wget -qO- http://web.dev.wire/
```

The current row should say `two`; the previous row should say `retained one`. The request should return `release two`. The CLI applied the Manifest automatically. For an image-only rollout that leaves existing settings untouched, add `--skip-apply`. The Engine briefly needs room for four web containers during this replacement.

## Reject a bad release

Move the readiness file **outside** `public/` and build a distinct tag. nginx will still start, but `GET /health` will return 404. The last command below is **expected to fail**. Run it separately from automation that exits on errors.

```sh
mv web/public/health web/health.saved
basedef build dev web --version broken
basedef deploy web --local-image --version broken
```

Restore the file for the next build, then inspect the serving Release:

```sh
mv web/health.saved web/public/health
basedef status web
basedef service releases web
basedef service exec web wget -qO- http://web.wire/
basedef audit
```

Expect `two` still serving, no `broken` history entry and a failed Deploy in the audit. The rejected image can still exist in Docker's image store. A failed **post-deploy hook** would be different: the cutover would already have happened. See [readiness and traffic switching](rollout.md).

## Roll back without rebuilding

```sh
basedef rollback one --service web
basedef status web
basedef service exec web wget -qO- http://web.wire/
basedef service releases web
```

Expect `release one`, even though `web/public/index.html` on disk still says `release two`. Rollback creates fresh containers from the retained image ID. It doesn't revert files on disk, a database, the approved Manifest or the current secrets. The previous `two` Release is now retained.

## Remove just this exercise

Only run these commands on the disposable Engine after checking ownership. They permanently remove this Service's history and the lab's agent identity. Skip them if you intend to keep using the Base.

```sh
docker context show
docker ps -a --filter label=basedef.base=fieldbook
basedef --host dev service remove web --yes
docker stop bd-fieldbook-agent bd-fieldbook-switchboard
docker rm bd-fieldbook-agent bd-fieldbook-switchboard
docker network rm bd-fieldbook-wire bd-fieldbook
docker volume rm bd-fieldbook-state
docker image rm fieldbook/web:one fieldbook/web:two fieldbook/web:broken
```

Remove only tags you actually created. If enrollment imported a local image, also remove `basedef-agent:fieldbook`. Retire the lab's `basedef/fieldbook.pins.yml` with its project directory; keep your operator's private controller key. Never use a global prune for this.

Next: [connect three machines](multi-host.md) or [build once and deploy through a registry](builders.md).
