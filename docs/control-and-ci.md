# Access and CI

[Docs](README.md) · [Enrollment](getting-started.md) · [Secret sources](secrets.md)

Separate **who can deploy**, **who can pull an image**, and **what the Service can read**. An iroh Deploy credential does not log the builder into a registry or unlock a vault.

For a complete worked example, [grant a reader access for one hour](access-policy.md) or [publish and deploy from separate CI jobs](ci-recipes.md).

## Control paths

| `control.transport` | How commands reach the Host |
| --- | --- |
| Omitted | Local Docker for `address: local` without CI credentials; otherwise iroh. |
| `iroh` | Authenticated, relay-based control RPC to the pinned Host endpoint. No public control listener or SSH key on the runner. |
| `local` | Docker CLI on the current context. Requires `address: local`. |
| `ssh` | Docker CLI over SSH to `hosts.<name>.address`. Requires a non-local address. |
| `tailscale` | The same Docker-over-SSH path, using an SSH destination reachable over your tailnet. Does **not** join a tailnet, issue a key or perform native Tailscale RPC. |

The local, SSH and Tailscale paths invoke the agent's private control socket via Docker exec. They have Host-admin privileges, **not** the reduced permissions of an iroh grant. Use `iroh` for scoped access. CI credential variables disable Docker-based control and bootstrap. `wire.transport` governs application traffic separately.

With [private iroh](iroh.md#use-your-own-relays), both ends of iroh control use only the configured HTTPS relays. Give each operator and runner the approved Manifest and verified pins, use matching builds and make sure the runner can resolve and reach those relays. Use a runner inside the approved network if the relay isn't reachable from your hosted runner. Relay access doesn't replace a controller, Deploy token or OIDC grant.

### Bootstrap with Tailscale, then deploy over iroh

Leave `hosts.api.address` set to the tailnet SSH destination, such as `deploy@api`. Use `control.transport: iroh` and `wire.transport: iroh`. From a laptop on the tailnet, run `basedef host bootstrap` with Docker installed. Review the public pins and distribute the approved Manifest and pins to CI. Configure a scoped Deploy grant before using it. The runner doesn't need SSH or a public IP for the Host. It only needs tailnet access if that's how it reaches your relay or another CI dependency. Keep the SSH path for intentional bootstrap or replacement.

Separately, configure public DNS at your provider or opt into [Cloudflare address management](cloudflare.md#manage-public-dns-automatically). Public IP discovery runs on the ingress agent, not the CI runner. A private application or Cloudflare Tunnel doesn't need public origin address records.

## Enrollment and operator access

`basedef auth id` creates or reads `$HOME/.basedef/controller.key` (Windows: `%USERPROFILE%\.basedef\controller.key`) and prints its public ID. Keep the directory private and the key owner-only. Installing the CLI grants no access. Creating an agent or re-enrolling with `host bootstrap --replace` enrolls the current operator as admin in addition to the Manifest's policy. Neither `manifest apply` nor a code-only [host upgrade](upgrading.md#upgrade-an-enrolled-host) changes that policy. To add or revoke controllers, change `control.policy` and re-enroll affected Hosts with `host bootstrap --replace` from a trusted operator. Re-pass all required `--env NAME` flags.

```yaml
control:
  transport: iroh
  policy:
    controllers:
      - id: "<lowercase-hex-output-of-basedef-auth-id>"
        scopes: [read]
        service: api
```

Replace the example ID before checking the Manifest. `service` and `expires` (Unix epoch seconds) are optional. Omit `service` only if the grant should apply across the Base. Each request must be allowed by one live grant. A Service-bound grant does not authorize a Base-wide status call; use `basedef status api`.

| Scope | Remote operations |
| --- | --- |
| `wire` | [Laptop Wire access](wire-join.md) to registered TCP routes; not control RPC or permission to deploy. Restrict a wire-only grant with `wire` and `service`. |
| `read` | Status, Release history, logs, routes, audit, secret status, lock status and Host identity |
| `deploy` | Pull or deploy a registry version of an approved workload, including prebuilt `boot` and `reboot`; no local-image selection |
| `exec` | Execute a command inside the workload. Treat as access to all its secrets. |
| `admin` | Includes the other scopes; unscoped admin is required for Apply, maintenance lock changes, `start`, `stop`, `restart`, `remove`, rollback, pruning, pairing, secret checks, ingress sync and `--local-image`. |

[Automatic Deploy locks](deployments.md#automatic-deploy-locks) use the same Host agents over every control path. For a registry rollout without Apply, `deploy` on the target workload suffices to reserve, renew and release the Host. For multiple workloads, the first one targeted on each Host determines the reservation's scope. Each rollout still needs its own authorization. A Deploy with Apply, rollback or `--local-image` needs unscoped `admin` for the reservation too. Inspecting `lock status` requires unscoped `read`.

Only share the **public** `basedef/<base>.pins.yml`. Record it for each destination. `endpoint` authenticates the control agent; `wire` authenticates its Wire peer. Never silence a mismatch by blindly deleting the file. Check the target Engine and restore the old state or verify a deliberate replacement out of band.

For a [cross-Base Wire](networking.md#connect-two-bases), exchange only the relevant Hosts' public `wire` values. Both operators must approve the peer pins and Callsign grants in their own Manifests. A Wire export permits application traffic, not control RPC. A Deploy grant doesn't authorize changing Wire membership, imports, exports or pins.

A normal `deploy` sends an admin Apply before rollout. `BASEDEF_DEPLOY_TOKEN` and `BASEDEF_GITHUB_AUDIENCE` skip this step automatically. With a controller key limited to `deploy` or a Service, use `basedef deploy api -P --version v42 --skip-apply` explicitly. Apply failures, including authorization failures, abort rollout. Don't broaden grants to bypass a failure.

## Short-lived Deploy tokens

A trusted admin can issue a token for one Base and optionally one workload. `--ttl` is in seconds, default 600, range 1–3600. The command writes a **secret** to stdout. Send it directly to a secure credential store, not a terminal transcript. For a private shell with tracing off:

```sh
(
  set +x
  set -eu
  token=$(basedef auth token --service api --ttl 300)
  BASEDEF_DEPLOY_TOKEN="${token:?}" basedef deploy api -P --version v42
)
```

The token is reusable until expiry while the issuer remains authorized. The token proof is bound to a specific connection. It cannot authorize `status`, `logs`, `rollback`, `exec` or `manifest apply`. Use a separately authorized reader to inspect the result. Do not configure a token and OIDC simultaneously.

## GitHub Actions without SSH keys

Use a protected GitHub environment and a trusted branch. The example assumes your application repository is `example/shop`, a previous build has pushed `registry.example.org/team/api:<commit SHA>`, and the application repository contains `basedef/basedef.yml` and the public pins. Update the sample names and numeric **repository** ID. The Host already needs registry pull access and an installed Manifest.

**1. Enroll the trust policy** in the application Manifest before running CI:

```yaml
control:
  transport: iroh
  policy:
    github:
      - repository: example/shop
        repository_id: "123456789"
        workflow_ref: example/shop/.github/workflows/deploy.yml@refs/heads/main
        environment: production
        audience: basedef:shop-production
        service: api
```

`repository_id` is optional but recommended; it prevents trusting a new repository with a reused name. `repository`, `workflow_ref`, `environment` and `audience` are required exact matches. Use a distinct audience per Base. Review workflow and environment protections before granting Deploy access. Apply the policy at bootstrap or with a deliberate agent replacement.

**2. Save this workflow** as `.github/workflows/deploy.yml` in the application repository. This manual workflow deploys the selected `main` commit **after its image exists**. Pin the CLI version you have reviewed and deployed to Hosts. The checkout below is pinned to [v7.0.1](https://github.com/actions/checkout/releases/tag/v7.0.1).

```yaml
name: Deploy API
on: workflow_dispatch
permissions:
  contents: read
  id-token: write
concurrency:
  group: shop-production-api
  cancel-in-progress: false
jobs:
  deploy:
    if: github.ref == 'refs/heads/main'
    runs-on: ubuntu-latest
    environment: production
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1
        with:
          persist-credentials: false
      - name: Install basedef
        env:
          BASEDEF_VERSION: v0.15.0
        run: |
          curl -fsSL "https://raw.githubusercontent.com/kush-js/basedef/$BASEDEF_VERSION/install.sh" -o "$RUNNER_TEMP/install.sh"
          sh "$RUNNER_TEMP/install.sh"
          echo "$HOME/.local/bin" >> "$GITHUB_PATH"
      - name: Deploy the prebuilt commit
        env:
          BASEDEF_GITHUB_AUDIENCE: basedef:shop-production
        run: basedef --jsonl deploy api -P --version "$GITHUB_SHA"
```

The installer and binary come from the same tag. No Rust toolchain is needed. If using `-d prod`, commit the overlay and corresponding pins, and pass the destination on the Deploy command too.

**3. Verify the rollout.** GitHub supplies `ACTIONS_ID_TOKEN_REQUEST_URL` and `ACTIONS_ID_TOKEN_REQUEST_TOKEN` when [OIDC permissions](https://docs.github.com/en/actions/reference/security/oidc) are available. The CLI requests a job JWT whose audience includes the connection binding. The Host verifies GitHub's signature and claims. Ensure Host time, HTTPS access to the GitHub signing keys and iroh relay connectivity. No separate OIDC broker is required.

`BASEDEF_GITHUB_AUDIENCE` enables Deploy-only access. Don't append `basedef status` to that job with the same credential. Inspect the job's rollout output and use an external application smoke check or a separate trusted operator. Anyone who controls the workflow, hooks or pushed Artifact may run code with application credentials. Never deploy from untrusted pull request code.
