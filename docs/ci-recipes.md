# Build once and deploy from CI without SSH

[Docs](README.md) · [Access and CI](control-and-ci.md) · [Controller grants](access-policy.md) · [Registry access](registry.md)

How do you ship a reviewed commit to Host `api` without giving the publisher Host access or the Deploy job a registry password? Use two clean runners. With `BASEDEF_DEPLOY_TOKEN` or `BASEDEF_GITHUB_AUDIENCE` the CLI automatically skips Manifest Apply. The first job pushes `api` under a write-once commit tag. The second requests a Deploy of that tag over iroh. The agent pulls with its own credentials and starts the Service using its **installed** Manifest.

For [two application repositories sharing one Base](multiple-apps.md#one-repository-or-two), use a grant and a named Deploy per Service. Give both Deploy jobs the same reviewed Manifest and public pins, not independent partial Manifests to apply.

## Prepare the registry and Host

Use the [example Manifest](examples/basedef.yml) as `basedef/basedef.yml` in the application repository. This recipe uses the Base `inference-demo` without an overlay, a Linux amd64 Host named `api` and `./api/Dockerfile`. It gives `api` a **different registry hostname** from `inference` so only the API Host needs this pull credential. Merge the following into the existing top-level keys; keep the other Service settings and any intended controller grants.

```yaml
services:
  api:
    artifact: api-registry.example.org/team/api
registry:
  server: api-registry.example.org
  username: api-pull
  password: dotenv://API_REGISTRY_PULL
control:
  transport: iroh
  policy:
    github:
      - repository: example/inference
        repository_id: "123456789"
        workflow_ref: example/inference/.github/workflows/ship-api.yml@refs/heads/main
        environment: production
        audience: basedef:inference-demo
        service: api
```

1. Replace the registry in both Manifest and workflow. Restrict `api-push` to publishing this repository and `api-pull` to reading it. **Disallow replacing or deleting published commit tags.** A SHA as a tag is just a name unless the registry enforces immutability.
2. Substitute the GitHub owner, repository and quoted numeric **repository ID**, not the owner ID. Use a distinct audience per Base. The agent matches the repository, ID, workflow path and ref, environment, audience and Service in one grant. It doesn't check that the requested tag equals the commit SHA. Protect `main`, the workflow, [hooks](hooks.md), Dockerfile and all code entering the image.
3. Create [protected GitHub environments](https://docs.github.com/en/actions/reference/workflows-and-actions/deployments-and-environments) `api-publish` and `production`, restricted to `main`. Require independent approval before production. Store `API_PUSH_TOKEN` only in `api-publish`. Don't give either job SSH, a controller key, the pull password or application secrets.
4. As administrator, put `SESSION_KEY` and `API_REGISTRY_PULL` in the private [operator secrets file](secrets.md), outside Git and build contexts. [Enroll all Hosts](getting-started.md#staged-enrollment-for-multiple-hosts) with the reviewed policy or [replace affected agents](access-policy.md) to change existing trust. Apply approved settings, then verify dependencies `redis` and `inference` are running before the first API Deploy.

On existing Hosts, wait for active work to finish, coordinate any maintenance freeze with its owner and [upgrade agents for automatic Deploy locks](deployments.md#automatic-deploy-locks). Run these checks and Apply as the administrator, not in CI:

```sh
basedef manifest check
basedef lock status
# Proceed only when all selected Hosts are free.
basedef manifest apply
basedef --host api secrets check
```

`secrets check` verifies references, not registry acceptance. Commit the reviewed Manifest and public `basedef/inference-demo.pins.yml`. If using [a destination](destinations.md), use its Base, audience, secrets and pins and pass `-d` consistently, including when issuing tokens.

## Publish and deploy with GitHub Actions

Save as `.github/workflows/ship-api.yml` on the default branch. Set the repository variable `BASEDEF_V0140_SHA256` to the independently reviewed 64-digit checksum of the compressed Linux x86-64 asset from that Release. An unset or incorrect checksum fails installation. Dispatch from `main`. The [checkout revision](https://github.com/actions/checkout/releases/tag/v7.0.1) and compressed [v0.14.0 Linux x86-64 binary](https://github.com/kush-js/basedef/releases/tag/v0.14.0) are pinned. The YAML aliases repeat those steps on a **fresh** runner, not the previous runner's Docker login.

```yaml
name: Ship API
on: workflow_dispatch
permissions:
  contents: read
concurrency:
  group: inference-demo-api
  cancel-in-progress: false
env:
  CLI_URL: https://github.com/kush-js/basedef/releases/download/v0.14.0/basedef-x86_64-unknown-linux-musl.gz
  CLI_SHA256: ${{ vars.BASEDEF_V0140_SHA256 }}
jobs:
  publish:
    if: github.ref == 'refs/heads/main'
    runs-on: ubuntu-latest
    environment: api-publish
    steps:
      - &checkout
        uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1
        with:
          persist-credentials: false
      - &install
        name: Install basedef
        run: |
          cd "$RUNNER_TEMP"
          curl -fsSL --proto '=https' "$CLI_URL" -o basedef.gz
          [[ $CLI_SHA256 =~ ^[0-9a-f]{64}$ ]]
          echo "$CLI_SHA256  basedef.gz" | sha256sum -c -
          mkdir -m 700 bd-bin
          gzip -dc basedef.gz > bd-bin/basedef
          chmod 700 bd-bin/basedef
          echo "$RUNNER_TEMP/bd-bin" >> "$GITHUB_PATH"
      - run: basedef --json manifest check
      - name: Push the commit image
        shell: bash
        env:
          PUSH_TOKEN: ${{ secrets.API_PUSH_TOKEN }}
        run: |
          set +x
          set -euo pipefail
          export DOCKER_CONFIG="$RUNNER_TEMP/api-docker"
          mkdir -m 700 "$DOCKER_CONFIG"
          registry=api-registry.example.org
          printf '%s\n' "${PUSH_TOKEN:?}" | docker login "$registry" -u api-push --password-stdin
          unset PUSH_TOKEN
          trap 'docker logout "$registry"' EXIT
          basedef build push api --version "$GITHUB_SHA"
  deploy:
    needs: publish
    runs-on: ubuntu-latest
    environment: production
    permissions:
      contents: read
      id-token: write
    steps:
      - *checkout
      - *install
      - name: Deploy the approved commit
        env:
          BASEDEF_GITHUB_AUDIENCE: basedef:inference-demo
        run: basedef --jsonl deploy api -P --version "$GITHUB_SHA"
```

Keep `concurrency` with `cancel-in-progress: false`. It serializes matching runs in this repository without canceling a live rollout. Host locks don't schedule jobs or cover the separate publish step. They protect the Deploy even against a laptop or another repository targeting the same Host.

`build push` uses Buildx and local Docker authentication; it never pulls on a Host. `-P` skips both build and push **but still runs Deploy hooks**. Every step in the Deploy job can potentially request a GitHub identity token. Don't run untrusted code there or print the environment. Review the build's registry digest before approving. If Deploy fails, inspect the live Release before rerunning only the failed job; don't overwrite an existing tag.

For a stronger Host-side restriction, build against a taggable repository, then have an administrator pin `services.api.artifact` to that repository followed by `@sha256:` and the verified registry digest in the deployment Manifest. Apply it, use that same Manifest on the runner and run `basedef deploy api -P` **without** `--version`. This is a separate promotion flow: the combined workflow above can't build a digest pin or override it with a commit tag.

## Use a short-lived token on another CI system

Keep the same authorized builder and immutable tag. Omit GitHub trust if you don't use it. After approval, on the trusted issuer's workstation, capture the token in a private runtime directory, never a job output:

```sh
set +x
umask 077
TOKEN_FILE=$(mktemp "${XDG_RUNTIME_DIR:?}/api-deploy.XXXXXXXX")
basedef auth token --service api --ttl 300 > "$TOKEN_FILE"
```

Deliver that file through the runner's protected, single-job secret facility, then remove the issuer's temporary copy. Have the isolated job receive its path as `DEPLOY_TOKEN_FILE` and the reviewed builder's full commit tag as `APPROVED_SHA`. The job needs the CLI, Manifest and pins, **not** the issuer's key. With no OIDC audience set, run:

```sh
set +x
set -eu
basedef manifest check
token=$(cat "${DEPLOY_TOKEN_FILE:?}")
BASEDEF_DEPLOY_TOKEN="${token:?}" basedef deploy api -P --version "${APPROVED_SHA:?}"
unset token
```

Destroy the job's secret mount on exit. Token creation is local; success doesn't prove authority. Each Host requires a live issuer admin grant covering the token's scope, the same Base, and `issued ≤ now < expires`. Tokens are reusable until expiry. Mint just before dispatch, not before a long build or approval queue. Allow enough time for the rollout, including lock renewals and release.

## Preview the exact job

On a CLI that lists the [automation flags](commands.md#automation-and-internal-entry-points), run a local plan with the job's selectors and explicit image tag:

```sh
basedef --json --host api deploy api -P --version "$APPROVED_SHA" --skip-apply --dry-run
```

Require `ok: true`, the expected Base, repository, version and target list, and `apply_hosts: []` for a code-only job. A plan doesn't prove access. Run the authorized command separately with `--jsonl` instead of `--json` and without `--dry-run` for live progress. Preserve the process exit code and keep stderr separate. Never retry a failed rollout just because stdout was interrupted.

## Verify from a separate reader

Use a workstation or independent monitor outside GitHub Actions with its own [read grant for `api`](access-policy.md), no Deploy variables and the same public pins:

```sh
basedef --host api status api
basedef --host api service releases api
```

Check the current version against the approved SHA and confirm healthy replicas; Status can exit successfully while reporting degradation. The recorded Docker image ID isn't necessarily the registry manifest digest. Test a real request from an authorized Wire client. Neither Deploy credential allows Status, and GitHub Actions doesn't fall back to an ordinary controller for iroh requests.

## Diagnose a failed job

- **No token or conflicting credentials:** set exactly one of `BASEDEF_GITHUB_AUDIENCE` and `BASEDEF_DEPLOY_TOKEN`. Check job-level `id-token: write`; let GitHub supply the request URL and token. The CLI binds the audience to each connection. Don't construct or log JWTs.
- **`control request denied`:** check enrolled policy, exact workflow ref, environment, audience, Host time and HTTPS access to `token.actions.githubusercontent.com/.well-known/jwks`. Signing-key lookups, including misses, are cached for 60 seconds. Check issuer scope and expiry for a non-GitHub token.
- **Deploy lock refused or lost:** ask a Host-wide reader to check `basedef --host api lock status` and [inspect each target](recovery.md#establish-what-is-serving). A Service's Deploy grant covers its automatic reservation. Don't add manual lock commands or grant CI admin access.
- **Pull or rollout failure:** confirm the installed repository, tag, platform and Host pull account. A Deploy principal can use `basedef build pull api --version "$APPROVED_SHA"` to test a pull without activation. A disconnect or failed post-deploy hook doesn't undo accepted work. Check [partial rollouts](operations.md#recover-a-partial-rollout); leave Apply, maintenance lock changes and rollback to an administrator.
