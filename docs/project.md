# Initialize, apply and update a Base

[Docs](README.md) · [Manifest fields](manifest.md) · [Host enrollment](hosts.md) · [Deployments](deployments.md)

Editing `basedef/basedef.yml` doesn't change a running application. Three different things can disagree: the files on your workstation, the configuration approved by each agent, and the settings baked into each **running container**. Choose the command that changes the right one.

| Command | Reads | Writes |
| --- | --- | --- |
| `basedef upgrade` | Local version and release metadata | Only the running CLI's executable. `--check` changes nothing. |
| `basedef init` | Existing project paths | Local starter files only |
| `basedef manifest check` | Local YAML, optional destination, public pins | Nothing on a Host |
| `basedef manifest` | Same local inputs | Normalized configuration on stdout |
| `basedef host bootstrap` | Inventory, enrollment policy, operator identity and selected environment names | Agent resources and trust; public pins on the operator |
| `basedef host upgrade` | Docker admin access, public pins and CLI version | Running agent image only; preserves enrolled policy, environment and state |
| `basedef manifest apply` | Reviewed configuration and effective dotenv keys | Selected agents' runtime configuration and infrastructure |
| `basedef deploy api -P --version v42` | Manifest, dotenv keys and tag | Apply across selected Hosts, then release `api` on its selected placements |
| `basedef deploy api -P --version v42 --skip-apply` | Local selection and tag; installed Host settings | A new `api` Release without applying local changes |

## What init creates

Run in the root of a new application checkout:

```sh
basedef init
```

The default starter defines a `demo` Base, one `dev` Host with `address: local` and an `api` Service on container port 3000. Its repository is an example, not an image you can pull. The health path is `/health`. Change it to a reachable endpoint for your application. Receiving private traffic and public ingress are separate opt-ins.

```text
basedef/
  basedef.yml
  secrets
  hooks/
    pre-build.sample
    pre-deploy.sample
    post-deploy.sample
.gitignore
.dockerignore
```

On Windows, hook sample names end in `.ps1.sample` instead. The secrets template is created with owner-only access. Hook samples are inactive. `init` adds ignore rules for `.env`, `.env.*`, `basedef/secrets*`, `basedef/logs/`, `basedef/*.ssh.json`, `basedef/*.cloud-init.sh`, `*.token` and `*.key` without deleting existing rules. It won't remove a previously committed secret from Git or protect a different Docker build context. Inspect nested contexts and any custom `secrets.env_file` separately.

To put the Manifest under `config/`, start instead with `basedef -c config/app.yml init`. Missing parents are created. Hooks, secrets and public pins stay under `basedef/`. Run commands from the project root. Keep using `-c config/app.yml` for later commands. An existing Manifest is never replaced; a `File exists` error is a reason to inspect it, not to delete it.

Commit the reviewed YAML, non-secret hooks, ignore rules and public enrollment pins. Do not commit [Deploy logs](telemetry.md), `basedef/secrets*`, an agent state directory or the controller's private key. See [activating a hook](hooks.md) and [configuration overlays](destinations.md).

## Inspect without making a connection

These commands use the [downloadable example](examples/basedef.yml) from a basedef source checkout:

```sh
basedef -c docs/examples/basedef.yml manifest check
basedef -c docs/examples/basedef.yml -d prod manifest check
basedef -c docs/examples/basedef.yml -d prod --host db callsign redis
```

Expect `inference-demo: valid Manifest`, `inference-prod: valid Manifest` and `cache.db.wire:6379`. To see merged settings, run `basedef -c docs/examples/basedef.yml -d prod manifest` locally. Review the effective Base, SSH addresses, mounts, registry, public routes and grants. It includes public pins and unredacted clear values. It is **not** a live export or a safe transcript to post publicly.

Validation catches invalid fields, missing destination files, unknown placement keys, conflicting Callsigns and incompatible TLS settings. It cannot establish whether you've chosen the right real server, an image exists, an app binds the port or a real credential works. It can accept a multi-Host configuration before enrollment; the agents need the actual peer pins to activate routes.

## What setup does, in order

Use `basedef setup api` only when you've already prepared Docker, reviewed all placements and want the first rollout. The operator:

1. Resolves the destination, targets and required operator dotenv values. Missing required dotenv keys fail before enrollment.
2. Creates or starts the selected agents through Docker and records public pins. Pass initial agent environment names as repeated `--env NAME`, never values. Existing agents require an explicitly authorized replacement to change that environment.
3. Applies the Manifest to the selected Hosts. A filter selects recipients; each recipient receives the **whole** Manifest and its own dotenv snapshot.
4. Boots matching accessories **without a Release** from their prebuilt references, even when `api` alone was named. The Service's `--version` isn't an accessory version. An existing accessory is left alone, even when stopped or degraded.
5. Builds, pushes and rolls out `api` unless a prebuilt path was selected. `-P` skips building and pushing; `--local-image` also skips pulling and applies to the accessory step too.

If you omit `api`, Services run in name order. This is not dependency resolution. A failure in step 5 doesn't undo steps 2–4. For an API that depends on inference, a first-time vault pairing or different keys per Host, use [staged enrollment](getting-started.md#staged-enrollment-for-multiple-hosts) instead.

## Apply without rebuilding

For a one-step update, `basedef deploy api -P --version v42` applies the Manifest and releases an existing tag. For infrastructure alone, or to inspect configuration before changing containers, use `basedef manifest apply` separately. Deploy tokens and GitHub OIDC use the installed configuration automatically. See [Automatic Manifest Apply](deployments.md#automatic-manifest-apply).

Suppose you're changing only the API's `LOG_LEVEL`. Add this under `services.api.env.clear` in the [example](examples/basedef.yml), retaining the existing entries:

```yaml
LOG_LEVEL: info
```

For the adapted project, run from the project root. First record the current Release and decide whether its image is still available under an immutable tag.

```sh
basedef --host api service releases api
basedef manifest check
basedef --host api manifest apply
basedef --host api secrets check
```

Apply updates the agent's settings, not the environment of a running process. To recreate `api` from the existing image, replace `v42` below with the approved tag:

```sh
basedef --host api deploy api -P --version v42 --skip-apply
basedef --host api status api
basedef --host api logs api -n 20
```

Check the application-specific effect. A healthy process alone doesn't prove it uses the new setting. If changing shared Wire membership, routes or peer pins, apply to **all affected Hosts**, not just the one that runs the receiver. For the agent binary alone use [host upgrade](upgrading.md#upgrade-an-enrolled-host). Controller policy, the agent environment and a Host Tailscale port binding require `host bootstrap --replace`, not just Apply.

## Account for partial failure

Apply can change private routing, health targets, helpers, public listeners and certificate orders **before** any application Deploy. On an already configured Host, if reconciliation fails the agent tries to restore its previous configuration. Check actual traffic and agent logs. External actions such as a certificate order or an explicitly authorized zone change are not a transaction.

On the first Apply, the agent saves the initial Manifest before configuring infrastructure so the operator can pair a required vault. A failed first Apply can therefore leave a Manifest installed. Fix the reported dependency before applying again. On multiple Hosts, a failed batch doesn't undo earlier successful Hosts.

If you approved a bad runtime change, restore the reviewed configuration and secret sources, validate and apply them, then recreate affected consumers where needed. `rollback` selects an earlier **image**, not earlier YAML. Keep the last known-good Manifest and a per-Host record of what was applied. See [failure recovery](recovery.md).
