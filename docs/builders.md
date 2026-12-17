# Build and publish an Artifact with Buildx

[Docs](README.md) · [Registry access](registry.md) · [Hooks](hooks.md) · [Deployments](deployments.md)

How do you build just `api` from a monorepo, publish it for both amd64 and arm64, then deploy the approved image without rebuilding it?

Start in the application repository with the [example Manifest](examples/basedef.yml) adapted as `basedef/basedef.yml`. Substitute your own registry and source paths. The CLI runs `docker buildx build` on the workstation or CI runner. Buildx chooses where the build runs. The `api` Host in `services.api.hosts` is a deployment target, not a build machine.

## Try a single-platform build locally

With the example's original `api` builder and a local Docker context, check the selected builder and load a test image:

```sh
docker context show
docker buildx ls
basedef manifest check
basedef build dev api --version local-test
docker image inspect --format '{{.Os}}/{{.Architecture}} {{.Id}}' registry.example.org/team/api:local-test
```

`build dev` uses `--load`, not `--push`. Look for the intended OS and architecture in the current Docker image store. No agent receives an image or starts a Release. The build may still fetch base images or use a configured external cache. Use a single platform for `--load` if the local store doesn't support multi-platform images.

Omitting `api` builds all matching Services, **not** accessories. Filters still apply: `--host inference` would exclude `api` from this example, not move the build to `inference`. A Service placed on several selected Hosts builds once.

## Share source between directories

The example uses `context: ./api` and `dockerfile: ./api/Dockerfile`. For local paths both are relative to the directory where you run basedef, even with `-c config/basedef.yml`. The context defaults to `.`. Without an explicit `dockerfile`, Buildx looks for `Dockerfile` at the context root. `COPY` sources are relative to the **context**, not the Dockerfile.

Suppose `api/server.mjs` imports modules from a sibling `shared/` directory. It needs only Node and those local files, listens on `0.0.0.0:3000` and serves `/health`. Set the context to the repository root rather than trying to `COPY ../shared` from the narrower context. Replace `services.api.builder` in the example with this `builder` block:

```yaml
builder:
  context: .
  dockerfile: ./api/Dockerfile
  target: runtime
  args: {CHANNEL: production}
```

Use this `api/Dockerfile` for that layout:

```dockerfile
FROM node:24-alpine AS runtime
WORKDIR /app
ARG CHANNEL=local
LABEL org.example.channel=$CHANNEL
COPY shared/ ./shared/
COPY api/server.mjs ./api/server.mjs
USER node
CMD ["node", "api/server.mjs"]
```

`target` selects the named stage. Each `args` entry becomes a literal `--build-arg KEY=value`; it doesn't read Service environment or resolve secret references. Never put credentials there. Review the [build context](https://docs.docker.com/build/concepts/context/) before sending it to a builder. Exclude `basedef/secrets*`, private keys, env files and unrelated source. A Dockerfile-specific `api/Dockerfile.dockerignore` takes precedence over the context's `.dockerignore` if present.

## Use a remote builder and registry cache

If you already have a suitable [Buildx builder](https://docs.docker.com/build/builders/), use its name. Otherwise, this example creates one on a dedicated Docker Engine over SSH. Verify the SSH host key and use a trusted machine: Docker access is root-equivalent, and bootstrapping starts a BuildKit container there.

```sh
docker context create --docker host=ssh://builder@build.example.org build-engine
docker buildx create --name multiarch --driver docker-container build-engine
docker buildx inspect --bootstrap multiarch
```

Check `Platforms` for both targets. Naming the builder `multiarch` doesn't add CPU support. Use suitable native nodes, emulation or a cross-compiling Dockerfile as appropriate. Add these fields **inside** the preceding `services.api.builder` map:

```yaml
remote: multiarch
platforms: [linux/amd64, linux/arm64]
cache_from: type=registry,ref=registry.example.org/team/api-cache:main
cache_to: type=registry,ref=registry.example.org/team/api-cache:main,mode=max
```

`remote` passes `--builder multiarch`, not an SSH address or a basedef Host name. That builder must exist for the Docker client running basedef. Without `remote`, Buildx uses its normal selection. `platforms` becomes one `--platform linux/amd64,linux/arm64` argument; basedef doesn't query Hosts to infer it.

`cache_from` and `cache_to` each pass one [cache specification](https://docs.docker.com/build/cache/backends/registry/) to Buildx. Keep it separate from the Release tag. Give the builder access to the cache repository and protect intermediate layers exported by `mode=max`. To investigate stale layers, use `basedef build dev api --no-cache --version local-test` with the single-platform configuration. `--no-cache` doesn't request `--pull` or remove configured cache exports. To return to a local build, remove the remote, platform and external cache settings and check `docker buildx ls` again.

## Choose a Release name deliberately

On a build, `--version v42` replaces any existing tag in `artifact`. Pass a tag, not a repository or URL. Without it, even `artifact: registry.example.org/team/api:stable` builds under the full Git HEAD, not `stable`. If `git status --porcelain` reports changes, basedef appends `-dirty-` and eight random hex digits. This check covers the checkout, not just `./api`, and runs independently per Service. A local context builds working files, not a fresh checkout of that commit.

For a **prebuilt** operation, an explicit tag wins; otherwise basedef uses the tag or digest in `artifact` before trying Git. With an untagged repository it refuses to guess from a dirty checkout. Outside Git, pass a tag or use a pinned prebuilt Artifact. An explicit tag bypasses the Git check, so enforce clean source separately in CI.

## Push once and promote

In a build job with [push access](registry.md), publish a new immutable tag and inspect the registry's platform list:

```sh
basedef build push api --version v42
docker buildx imagetools inspect registry.example.org/team/api:v42
```

After approval, use the same repository and tag in a separate job with Deploy access to the enrolled Host:

```sh
basedef --host api deploy api -P --version v42
```

`-P` skips the build and push but still pulls. `build pull api --version v42` can prefetch without activation; `build deliver` combines build, push and prefetch. Only use `--local-image` as an administrator when that exact reference is already on every target Engine. Loading it on a laptop isn't enough.

For a digest pin, append `@` and the complete registry digest to the repository in `services.api.artifact`. For mixed architectures choose the image **index** digest, not one platform's entry. Have an administrator review and apply the pin on the Hosts, then use `basedef deploy api -P` without a tag override. A pinned digest can't be rebuilt or changed by a Deploy. Verify the resulting [Release and Status](rollout.md) with read access.
