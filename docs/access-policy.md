# Grant and revoke controller access

[Docs](README.md) · [Access and CI](control-and-ci.md) · [CI recipes](ci-recipes.md) · [Host recovery](recovery.md)

How do you let someone inspect `api` for an hour without giving them SSH, access to `inference` or the ability to deploy? Enroll their **public controller ID** with `read`, `service: api` and an absolute expiry. Test both a request that should work and one that should fail. The example below uses [the three-Host Manifest](examples/basedef.yml) as `basedef/basedef.yml`, with the API on Host `api`.

## Check which access path you're granting

`control.transport: iroh` makes the CLI authenticate the Host's pinned endpoint. The agent checks the caller's proof and its own enrollment policy for each request. The operator can keep SSH for enrollment and emergencies without sharing it with other controllers. `wire.transport` governs application connections, not these permissions.

`ssh`, `tailscale` and `local` control all reach the agent through Docker exec. Anyone who can do that already has root-equivalent Docker access. A `read` entry doesn't constrain them. Switching a Manifest to iroh doesn't disable their SSH account or Docker context. Remove those paths separately if the person should become a reader. Don't test a restricted grant using an administrator's account or local Docker.

## Prepare an expiring reader grant

Have the reader run `basedef auth id` on their own workstation. On first use it creates `$HOME/.basedef/controller.key` (`%USERPROFILE%\.basedef\controller.key` on Windows); later calls use that same identity across projects. Keep the directory private and the file owner-only. Share only the lowercase public ID and verify it through an independent channel.

The reader can generate a proposed YAML fragment without copying the key by hand:

```sh
(
  set -eu
  id=$(basedef auth id)
  now=$(date +%s)
  cat <<EOF
control:
  transport: iroh
  policy:
    controllers:
      - id: "$id"
        service: api
        scopes: [read]
        expires: $((now + 3600))
EOF
)
```

As administrator, verify the ID, duration and clock yourself. Merge the **output** into the example's existing `control` block, appending the entry to `policy.controllers` if it already exists. Preserve intended GitHub grants. In a [destination overlay](destinations.md), a list replaces the entire inherited list. Check the effective policy with `basedef manifest` and validate with `basedef manifest check`. Neither command fetches live policy.

`expires` is Unix time in **seconds**, not a duration. The Host must see `now < expires`; equality is too late. The hour above starts when the fragment is generated, not when the reader first connects. Keep clocks synchronized. Expiry also limits an open iroh read or exec stream, including a quiet `logs --follow`. Don't rely on it to undo commands or cancel an accepted rollout.

## Install the grant on the intended agents

Policy is installed at agent creation or replacement. `manifest apply` changes approved runtime configuration, **not** enrollment. Plain bootstrap of an existing agent starts it with its existing policy.

Before replacing an agent, check for active changes, back up its state, verify the SSH host and Engine and plan for an interruption to agent-managed traffic. Run `basedef auth id` as the administrator who will enroll it. **That controller automatically gets unscoped, non-expiring admin** in addition to the Manifest grants. The previous installer doesn't retain that implicit grant if someone else replaces the agent.

For an enrolled Host `api` with no agent environment to forward:

```sh
basedef --host api host bootstrap --replace
basedef --host api status api
basedef --host api switchboard routes
```

If `api` needs, for example, `OP_CONNECT_TOKEN`, use `basedef --host api host bootstrap --replace --env OP_CONNECT_TOKEN` **instead**, repeating `--env NAME` for every other required variable. Replacement reuses the state volume and reconciles the installed Manifest. Apply separately if approved runtime settings also changed. Check real traffic before moving on.

The `--host` selector limits this installation, not the grant. Policy has no Host selector. Repeat deliberately on each affected Host. Future enrollment using the same Manifest will also include the grant.

## Prove the boundary

Give the reader the reviewed Manifest and public `basedef/inference-demo.pins.yml` in the project working directory. Protect the file's integrity: `endpoint` authenticates control, `wire` authenticates peer traffic. Explicit `hosts.api.endpoint` and `wire.peers.api` take precedence over values in that file. Neither pin is a controller grant.

From the reader's workstation with no CI credentials, these should work once the Host has an installed Manifest:

```sh
basedef --host api status api
basedef --host api service releases api
```

Now run `basedef --host api status`. Expect **denial**, not a filtered list. Even on one Host the request names no Service. If it succeeds, check the actual transport, `auth id`, implicit installer access and overlapping grants before relying on the restriction.

### What each grant really permits

Each request must match one live grant for that ID, action and workload. Grants are additive, not exclusions. A narrower or shorter grant doesn't cancel a broader one. Use Manifest keys: `redis` is the accessory; `cache` is its Callsign.

- `read` on `api` includes logs and Release history, not just readiness. Logs may contain sensitive application output. Host-wide Status, audit, lock status, routes and secret status need an unscoped reader.
- `deploy` on `api` allows registry pull and new Releases from the installed repository, including prebuilt `service boot` and `reboot`. It covers the [automatic Deploy lock](deployments.md#automatic-deploy-locks) for that rollout, **not** read, Apply or permission to deploy other workloads. A scoped controller uses `deploy api --skip-apply` to avoid the default admin step. An ordinary tag in `artifact` can be overridden; a digest pin cannot. Treat choosing code as access to the Service's runtime credentials.
- `exec` allows commands inside the workload, independently of `read` and `deploy`. Neither type of lock prevents an authorized `exec`.
- `wire` allows [laptop TCP connections](wire-join.md#give-a-developer-access), not SSH or Deploys. Restrict by workload key with `service`, by membership with `wire` and by time with `expires`. A `wire` field requires a separate wire-only grant. Omit `service` only to include all routes and approved imports on the granted Wire.
- `admin` restricted to `api` covers all four actions there and can authorize Deploy tokens for `api`. It **cannot** satisfy an unscoped admin request, even `rollback --service api`. Apply, manual `lock acquire` and `lock release`, start/stop/restart/remove, rollback, pruning, pairing, secret checks, ingress sync and `--local-image` require unscoped admin. Never grant admin to solve a Deploy job failure.

## Revoke access or recover a lost key

Remove every matching grant from the effective policy and replace each agent that trusted it. To revoke an implicit installer, **use a different trusted administrator** for replacement. Removing the installer from YAML while running bootstrap as that same person adds them right back. Check new access, then repeat the former reader's safe Status test where possible. A Host missed during replacement still has its old policy.

If a key is missing, recover the original from protected backup or enroll a new identity via verified Docker access. A newly generated key doesn't inherit the old ID's privileges. For suspected compromise revoke the old identity, check `basedef --host api audit` and bounded `host logs` as an authorized operator, review active Releases and rotate exposed application or infrastructure credentials. Revoking a controller doesn't erase copied data.

## Diagnose a refusal

- **No pinned endpoint or timeout:** check the working directory, Base, destination, agent availability and outbound relay connectivity. On a changed pin, stop and verify the Engine and original state volume; don't delete pins to get past the error.
- **`control request denied`:** the agent deliberately hides the specific authorization failure. Compare the caller's public ID, exact request, Host clock and last successful enrollment. A rejected connection's transport ID isn't the persistent controller ID. Use the [CI checks](ci-recipes.md) for tokens or OIDC.
- **Lock already held:** have a Host-wide reader check `basedef --host api lock status`. Wait for a Deploy to finish or contact the maintenance owner; don't expand the grant. After a disconnect, check each Host's [Release history](operations.md) before retrying.
