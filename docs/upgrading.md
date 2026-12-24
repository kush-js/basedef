# Upgrade the CLI and Host agents

[Docs](README.md) · [Install](getting-started.md#install-basedef) · [Hosts and SSH](hosts.md) · [Recovery](recovery.md)

`basedef upgrade` updates the CLI on **this computer**. `basedef host upgrade` updates **enrolled agents** to the CLI's version. Neither deploys your Services, changes controller grants or updates the coding agent's skill.

## Update the local CLI

On Linux, macOS or Windows, run these from any directory. No Manifest, Docker, SSH or Host credentials are needed.

```sh
basedef --version
basedef upgrade --check
basedef upgrade
basedef --version
```

**On v0.13.0 or earlier?** The old binary doesn't have `upgrade`. Rerun the [original installer](getting-started.md#install-basedef) once, using the same installation directory as before. Check `command -v basedef` or `Get-Command basedef` if the shell still runs an older copy. CLI self-updates don't require a Host or Switchboard update. [Joining a Wire from a laptop](#from-v012x-to-v0131) does require a compatible gateway.

By default, basedef reads the latest stable release tag once and upgrades only if it's newer. `--version v0.15.0` selects an exact release instead and takes precedence over `BASEDEF_VERSION`. An explicit older version is refused. For a deliberate rollback, [install a specific release](#install-a-specific-cli-release) after checking compatibility with your Base.

- **Preview:** `basedef --json upgrade --check` compares versions without fetching the archive or modifying files. Read `results[0].available`; a successful check exits zero whether or not there's an update. Comparing an explicit pin doesn't verify the release exists.
- **Install:** The command replaces the executable you ran, including when invoked through a symlink. It doesn't search `PATH` for other copies or use `BASEDEF_INSTALL_DIR`. Run it as the installation owner. If the directory is read-only or managed by a package manager, use the original installation method.
- **Verification:** It downloads the matching architecture's archive from the release or a [trusted mirror](getting-started.md#integrity-and-mirrors), checks the compressed SHA-256 and runs the staged executable with `--version` before replacement. Failed download, checksum or version checks leave the current executable intact. The checksum detects corruption, not a compromised publisher.
- **Existing sessions:** Running commands and [persistent Wire sessions](wire-join.md) keep using their existing code. To update a persistent client, leave and rejoin with `--persist` when you're ready to interrupt its connections. Update CI pins and checksums separately.

## Inventory the versions

On the operator:

```sh
basedef --version
basedef -d prod manifest check
basedef -d prod status
basedef -d prod lock status
```

On each Docker Engine, use its approved management path to check the running containers. This example uses the `inference-prod` Base from the [production overlay](examples.md#add-a-production-destination):

```sh
docker ps -a --filter label=basedef.base=inference-prod
docker exec bd-inference-prod-agent /basedef --version
# On Hosts with a separate Switchboard:
docker exec bd-inference-prod-switchboard /basedef --version
```

`basedef host status` reports reachability and workload health, not build versions. Record the CLI and container versions and IDs, public pins, active Releases, persistent data, ingress placement, Docker bindings and all required **names** passed via `--env`. Keep credential values in their approved secret store.

A separate Switchboard can legitimately run an older version than the agent. [Routine agent upgrades](#upgrade-an-enrolled-host) leave it running. Schedule maintenance for a legacy combined agent or an intentional Switchboard replacement. Move traffic to independent placements where possible; another replica on the same Host uses the same Switchboard.

## Install a specific CLI release

To reproduce the current guide's Linux or macOS CLI version:

```sh
curl -fsSL https://basedef.sh/install.sh | BASEDEF_VERSION=v0.15.0 sh
export PATH="$HOME/.local/bin:$PATH"
basedef --version
```

The installer selects the operator's architecture. **Installing the CLI never upgrades a Host.** New enrollments and upgrades ask each target Engine to pull the corresponding Linux AMD64 or ARM64 image, for example `ghcr.io/kush-js/basedef:v0.15.0`. The tag is the CLI version, not your application's version or `latest`. The CLI checks the executable's reported version before granting it access to the Docker socket. Use only trusted releases.

## From v0.14.x to v0.15.0

Update the CLI and any pinned CI binaries and checksums. No Manifest changes or Host upgrades are required to keep using existing settings. [Experimental Alderson](ingress.md#experimental-alderson) is off unless you configure it.

To enable it on an existing Base, update the agent **and Switchboard** on each Host that will receive the Manifest, not just the ingress Hosts. Both parse the complete Manifest, and older versions reject `ingress.alderson`. `host upgrade` alone does not replace a separate Switchboard.

1. Before adding the field, pause Deploys and keep the current Manifest. Plan a maintenance window for any Host with a pre-v0.15.0 Switchboard. Back up its state and verify both public pins.
2. With the new CLI and authorized Docker administrator access, re-enroll each affected Host one at a time: `basedef --host api host bootstrap --replace`, using the real Host name and repeating **all required `--env NAME` options**. This replaces both containers and interrupts Wire connections on that Host. Check pins, Status and actual traffic between replacements. If Switchboard is already compatible and only the agent needs updating, use [`host upgrade`](#upgrade-an-enrolled-host) instead.
3. Add the trusted image digest, start in `shadow`, and Apply the reviewed Manifest. First enable or disable can also briefly interrupt the proxy listener. For a downgrade, remove `ingress.alderson` and Apply while the newer containers are still running.

## From v0.13.x to v0.14.0

Update the CLI with `basedef upgrade` on v0.13.1, or use the installer on older versions. Existing Bases don't need a configuration change to keep using their current transports.

To opt into [private iroh](iroh.md#use-your-own-relays), first prepare the approved HTTPS relays and a Docker management path independent of iroh. Update every participating CLI, agent and Switchboard. Follow the [coordinated re-enrollment procedure](iroh.md#enroll-or-migrate-a-base); **`host upgrade` alone cannot switch modes**. Re-enrollment interrupts active Wire connections. Verify both pins and real traffic, then leave and rejoin persistent laptop sessions with the new Manifest. Do not roll back a private Base to pre-v0.14.0 binaries.

## From v0.12.x to v0.13.1

Use the new CLI on the laptop. A fresh v0.13.1 Host already includes the [developer Wire protocol](wire-join.md). An existing v0.12.0 Switchboard does not. **`host upgrade` alone leaves the old Switchboard in place.** If not using laptop joins, no networking restart is required.

1. Select the gateway Host, for example `api`. On its Docker Engine, check `docker exec bd-inference-demo-switchboard /basedef --version` with the actual Base name. Update the verified [controller grants](wire-join.md#give-a-developer-access) first. Keep the Base and Host names in your existing project; changed names in the examples are not a migration instruction.
2. For an older Switchboard or changed grants, pause Deploys and schedule a network interruption for that Host. Back up state, review the current enrollment, verify pins and re-pass every required `--env NAME`. For a Host without forwarded variables, run `basedef --host api host bootstrap --replace` using the intended administrator. This recreates **both** components and keeps their state. Existing sessions on that gateway must reconnect.
3. Verify both pins, `basedef --host api switchboard routes`, and actual traffic. Repeat for any other gateway developers may select. To restrict use to one updated gateway, specify `basedef --host api wire join`. New controller grants don't require a workload Deploy. Update any pinned CI archives and checksums together.

To refresh a persistent laptop worker, leave the session and join again using the updated CLI. The CLI installer does not overwrite running workers.

## From v0.11.x to v0.12.0

**Pause all Deploys before upgrading.** The new CLI requires [automatic locks](deployments.md#automatic-deploy-locks) on every rollout target. It will not deploy through an older agent. Read-only commands such as `basedef logs api` can use the new terminal colors before upgrading Hosts.

1. Back up each Host's state volume and verify both public pins. Use the v0.12.0 CLI with Docker administrator access. Keep all runners paused until every Host and Deploy client is current.
2. [Upgrade one Host at a time](#upgrade-an-enrolled-host). **The first upgrade from a combined agent needs a maintenance window**: existing Wire sessions must reconnect as the fixed DNS address and peer endpoints move to Switchboard. Allow for upstream proxies losing backend paths during that migration.
3. Check `basedef --host api host status`, `basedef --host api switchboard routes` and an actual database or HTTP request over the Wire before moving on. Check the public application path too. Use the real Host name in place of `api`.
4. Update CI versions and checksums, then resume Deploys. No Manifest migration, key rotation or workload recreation is required just for this update.

On the new layout, ordinary `host upgrade` replaces only the control agent. It keeps the stable networking process, existing TCP sessions and private DNS running. This is different from intentional re-enrollment with `--replace`.

## From v0.10.x to v0.11.0

Upgrade the **operator CLI** and pinned CI checksums. No Manifest edits, re-enrollment, agent replacement or changes to a working Ubuntu installation are required. Keep the verified SSH profiles and Host pins. A profile is enough for renewal; don't run installation again to upgrade the CLI.

For a new [Linux SSH Host](opkssh.md), choose the account that actually exists on the image. An old `*.cloud-init.sh` embeds the old Ubuntu-only installer: move unused user data aside and regenerate it with the new CLI. Never copy another VPS's generated keys. Verify the new Host through the provider console before relying on the new route.

`host setup --yes` can now install Docker on more [Linux package systems](hosts.md#bootstrap-or-setup). Review targets and permissions before automating it. For a pre-provisioned Engine, `host bootstrap` still skips Docker installation and group changes.

## From v0.9.x to v0.10.0

Update the CLI and any pinned CI checksums. No Host agent replacement or Manifest migration is needed. Existing deployments, ordinary SSH, Tailscale and the Wire keep their current behavior. The new access path is opt-in.

For [private SSH](opkssh.md), choose `host access` over an existing trusted SSH route or `host cloud-init` before creating a VPS. Neither deploys applications. The Ubuntu installer runs a separate loopback OpenSSH listener and Pigeons as systemd services. **Every identity admitted by your issuer for the configured client can use the selected Linux account.** Restrict the client before enabling access. Keep the provider console available until you have tested a reboot and a second login.

Add `basedef/*.ssh.json` and `basedef/*.cloud-init.sh` to both `.gitignore` and `.dockerignore` in existing projects. New `basedef init` projects already have those exclusions. Keep sharing the separate verified `<base>.pins.yml` used by deployment clients.

## From v0.8.x to v0.9.0

Upgrade the **operator CLI only** for colored Status, Host progress, `deploy --dry-run` and structured output. The Host protocol and Manifest format are unchanged. Keep existing agents and pins. Update CI version pins and the corresponding archive checksums together.

From the application root, check the new CLI locally before changing a pipeline:

```sh
basedef --version
basedef --json manifest check
basedef --json deploy api -P --version v42 --dry-run
```

Use a real Service name and intended image tag. Check `apply_hosts` as well as `hosts`: specifying `api` alone does not limit Manifest Apply. No Host is contacted. The plan cannot prove that an image exists or a Host will authorize the Deploy.

Redirected text stays plain. For automation, [parse stdout](commands.md#result-and-event-formats) instead of scraping terminal text. Keep stderr separate. `--json` and `--jsonl` imply `--non-interactive`: hooks must work with closed stdin and approvals such as `--yes` are still required. For followed logs use `--jsonl`. [Update the coding agent skill](agent-skill.md#update-an-existing-installation) separately.

## From v0.7.x to v0.8.0

Native [Windows and macOS installers](getting-started.md#install-basedef) join the existing Linux installer. Only the CLI changes for this upgrade. Linux remains the Docker Host platform. There are no new Manifest fields and installing the CLI never changes enrolled agents.

A new workstation is a new operator unless it has the existing private controller identity. Keep the public pins with your project. Run `basedef auth id` on the new machine, verify the public ID through a trusted channel, then ask the existing administrator to [authorize the new controller](access-policy.md). Do not regenerate Host keys, copy credentials into Git or treat a public pins file as a credential. On Windows, use an ACL-capable local filesystem for the operator profile.

## From v0.6.x to v0.7.0

**`deploy` now applies configuration by default.** This is a CLI change. No Manifest migration or Host agent replacement is required. Update operator and CI binaries separately; v0.6.x does not recognize `--skip-apply`.

1. Review the complete Manifest, destination and secret sources. A named Deploy such as `basedef deploy api` still releases only `api`, but Apply reaches all selected Hosts, including dedicated ingress Hosts. Use `--host`, `--site` or `--tag` to narrow both steps.
2. To preserve a code-only workflow, add `--skip-apply` on v0.7.0. For example, `basedef deploy api -P --version v42 --skip-apply` pulls a prebuilt image without installing local settings. `-P` alone skips build and push, not Apply. If you need the same prebuilt command on both CLI versions, use `basedef redeploy api --version v42`.
3. Deploy tokens and GitHub OIDC skip Apply automatically. A controller with a Service-scoped grant needs `--skip-apply`. Don't give a CI job admin privileges to make an Apply succeed.
4. Check any hooks used as approval gates. [Automatic Apply](deployments.md#automatic-manifest-apply) runs before hooks, and a later failed rollout doesn't reverse applied settings. An Apply failure stops the rollout, but some Hosts may already have accepted the new configuration.

## Upgrade an enrolled Host

Install the target CLI first. For agent code alone use **`host upgrade`**, not `host bootstrap --replace`. Use an existing Docker administrator with the trusted local or SSH path, the current Manifest and both verified Host pins. A Deploy-only credential cannot upgrade Hosts. Back up `bd-<base>-state`, pause Deploys and wait for accepted work to finish.

- **Legacy combined agent (including v0.11.x):** the first `host upgrade` moves Wire into a separate `bd-<base>-switchboard`. Schedule a one-time maintenance window on each Host. DNS and forwarding pause, existing private connections break and clients must reconnect. Check that the old agent is idle; don't rely on it to reject a concurrent upgrade.
- **Separate Switchboard:** `host upgrade` swaps only `bd-<base>-agent`. Existing Wire TCP sessions, DNS lookups, new calls, workloads and public proxies stay live. Administrative clients may need to reconnect briefly. Keep a client connection open across the swap and probe fresh connections from a managed caller.

Start with one Host. Use the same destination and filters throughout:

```sh
basedef manifest check
basedef --host api host status
basedef --host api host upgrade
basedef --host api host status
basedef --host api switchboard routes
# Only with existing admin authorization:
basedef --host api secrets check
```

For a routine blue-green swap, a temporary helper on the Engine starts `bd-<base>-agent-next` in standby. It checks enrollment, both pinned identities and readiness **before** asking the active agent to stop accepting work. The agent refuses this handoff during a Deploy. The helper keeps the original as `bd-<base>-agent-previous` until it has promoted and verified the new agent. A matching agent image ID skips the swap; offline imports can have a new ID for the same version.

The upgrade preserves policy, environment, state, bindings and the installed Manifest. It doesn't enroll the operator, apply local edits or deploy applications. Verify the agent version and, for a routine swap, the unchanged Switchboard container ID. Test the open session, a fresh Callsign lookup and request, and any public HTTPS route. A route listing alone doesn't prove traffic works. Selected Hosts upgrade sequentially; a failure stops the batch without undoing earlier successes.

**If the upgrade fails**, distinguish the last completed step:

- A rejected standby leaves the original active. If promotion fails, the helper isolates and removes the candidate, restores the original name and reactivates the original. For a failed legacy migration it removes the new Switchboard and its namespace helper before restarting the combined agent.
- If cleanup fails **after verification**, the new agent stays active and the previous one remains inactive. Don't assume an error means the old version is serving.
- If the helper dies, a leftover `-next` or `-previous` container or an inactive `bd-<base>-agent` blocks another upgrade. [Inspect the Host](recovery.md#when-the-agent-itself-is-offline) before proceeding. Don't delete containers by name, start a second active agent or use `--replace` to force a retry.

**To update Switchboard itself**, change control policy, replace enrolled environment values or change a Host Tailscale binding, schedule `basedef --host api host bootstrap --replace`. This re-enrolls the Host and recreates both containers, interrupting private connections. Review the policy and use the approved enrollment identity: the current controller becomes an administrator. Repeat **every required `--env NAME`** with its value exported, even if unchanged. Verify both pins, versions and traffic. Apply reviewed Manifest changes separately.

**To adopt, change or remove private iroh**, follow the [coordinated migration](iroh.md#enroll-or-migrate-a-base) with matching v0.14.0 or newer builds. `host upgrade` preserves the existing relay enrollment and doesn't update a separate Switchboard. Re-enroll affected Hosts with `--replace`, including foreign peers using the relay set, and refresh persistent laptop joins after the gateways are ready.

For the historical v0.5.x to v0.6.0 upgrade, install the CLI first. No Manifest migration, vault setup or application Deploy is required.

### Without a registry pull

If GHCR is unavailable, basedef reports the failed pull and uses the running Linux executable or an embedded Linux Docker import on macOS and Windows. To bypass GHCR from the outset, choose the relevant command:

```sh
# Existing Host, matching Linux operator or either desktop release
basedef --host api host upgrade --offline

# Linux x86-64 operator targeting an ARM64 Host offline
BASEDEF_AGENT_BINARY=./basedef-arm64 basedef --host inference host bootstrap --offline
```

The override must be an **uncompressed**, verified static Linux binary matching both the target architecture and the CLI version. It bypasses registry pulls even without `--offline`; unset stale overrides when returning to GHCR. Group Hosts by architecture when supplying an override. Official Windows and macOS executables select the correct embedded payload per Engine automatically. A wrong version or platform fails before a running agent is replaced. `--offline` applies to agent distribution only. Docker installation, workloads and configured integrations may still require network access.

## From v0.4.x to v0.5.0

1. Install the new CLI on operators and CI runners. Keep your existing Manifest and public pins. Neither `manage_dns` nor `upstream_only` is enabled by the upgrade.
2. Before adding any new fields, replace enrolled agents **one at a time** using `basedef --host api host bootstrap --replace`, substituting each Host and re-passing required `--env` names. Verify pins, Status and traffic between replacements. Plan an interruption on a single ingress Host. Even backend agents receive the complete Manifest.
3. For [dedicated ingress](load-balancers.md#haproxy-in-upstream-only-mode), first deploy and verify the same Service on the backend Hosts. Drain any workloads before removing an existing placement. For [public DNS](cloudflare.md#manage-public-dns-automatically), review permissions and existing records separately. There is no automatic takeover or removal of old DNS.
4. Check and apply the revised Manifest. Removing these new keys and applying again stops the corresponding behavior but does not undo DNS writes. Do this before reverting to an older agent.

## From v0.3.x to v0.4.0

Both [log exporters](telemetry.md) are off by default. For `output.file` or `output.otel`, update the CLI on every workstation and CI runner that reads the new keys. Add `basedef/logs/` to `.gitignore` and `.dockerignore` before writing files there. The CLI does not send its `output` configuration to agents.

For top-level `logging` or a workload's `logging.otel`, upgrade the enrolled agents first, **before** applying the new configuration. Use the existing Manifest and run `basedef --host api host bootstrap --replace` one Host at a time, substituting your Host and repeating all required `--env` names. Check private connectivity and public pins between replacements. Older agents reject the new fields. After the upgrade, apply the revised Manifest on all affected Hosts. Existing containers can start forwarding immediately if their Docker logs are readable. Only changing a Docker driver or its options requires replacing the container.

## From v0.3.0 to v0.3.1

Update the operator and CI binary. No Host agent replacement is required for this patch. `basedef --host db setup` now finishes successfully when `db` only hosts accessories but other Hosts run Services. If v0.3.0 reported `no matching workloads` at the end of setup, check `basedef --host db status` before retrying: enrollment, Apply and the accessory step may have succeeded. Naming a missing or unplaced Service now fails **before** those steps.

## From v0.2.x to v0.3.0

1. Pause automatic Deploys. Update ignore rules, then [move the project files](project-layout.md#migrate-an-existing-project). The new CLI reads `basedef/basedef.yml` and no longer checks the old paths. Preserve your controller key and public pins. Update CI working directories, file provisioning and version pins together.
2. Before replacing an agent, check every current Service's readiness endpoint. **The new agent monitors existing Releases**, including Services with no `health` block. A failing running Service now defaults to one targeted restart per continuous failure. Older Manifests with an explicit `timeout: 30` keep that value. Acquire a maintenance lock before the upgrade if the endpoint is already failing.
3. Use `basedef --host api host bootstrap --replace` one Host at a time, substituting your Host and repeating required `--env` names. Verify pins, Status and real traffic between replacements. Don't recreate databases for this upgrade. Release any maintenance lock you acquired before applying a Manifest.
4. Upgrade all relevant agents before sending `health.on_failure` or using the new accessory operations. Older agents don't understand these changes. Set [recovery](health.md) to `none` for monitor-only Services, validate, then apply. Repeating `setup` no longer replaces existing accessories. Explicit `accessory boot` and `reboot` still replace them.

## From v0.2.0 to v0.2.1

The CLI fixes destination selection for aliases and packaging during an operator upgrade. Host agents add iroh connection recovery and a custom userspace Tailscale login server. Existing Wires don't need new identities. This upgrade alone does not require recreating all application containers.

1. First validate your **currently supported** Manifest. Leave `wire.tailscale.login_server` out until the affected agents support it. Save a baseline request from each important caller.
2. Review the enrollment policy and who is running the replacement. The current operator will be enrolled as an administrator. Re-supply every required agent environment name, even if its value hasn't changed. An omitted `--env` is not inherited from the old container.
3. Replace one Host, then check its pins, control and actual application paths before the next. Don't rely on `boot.limit` to make a multi-Host bootstrap safe.

For `api` in the production example, whose Tunnel token comes from the operator's dotenv file:

```sh
basedef -d prod --host api host bootstrap --replace
basedef -d prod --host api host status
basedef -d prod --host api secrets check
basedef -d prod --host api switchboard routes
basedef -d prod --host api ingress logs --tunnel -n 20
```

If the agent instead needs `env://CF_API_TOKEN`, the replacement command must include `--env CF_API_TOKEN` along with any other required names. Use this as an alternative, not a second replacement. The command needs Docker-level access, not a Deploy-only token. Check the agent version directly and test a private call to each backend and an HTTPS request from outside.

Repeat for the other Hosts. Once the agents are current, review and apply any new configuration on all affected Hosts. For Headscale, see [userspace enrollment and node state](tailscale.md). For a socket-activated systemd Engine, `host bootstrap` doesn't enable boot-time startup; separately review the privileges of [host setup](hosts.md).

## From v0.1.0 to v0.2.x

This transition changes how workloads attach to the private network. Plan a coordinated maintenance window. Do not assume old and new agents can route across the migration. Back up agent state and application data first.

- **Before:** list every receiving Service and accessory, clients using implicit short names and every ingress Host with a remote backend. Choose explicit Callsigns and container ports. Give callers and receivers matching Wire memberships. A caller can have no inbound name.
- **Change client addresses:** for an accessory keyed `redis` with `callsign: cache`, use `cache.wire:6379`, or `cache.db.wire:6379` for just `db`. Old names are not aliases. Replace hardcoded URLs in configuration and secret sources as well as code. Validate each destination separately.
- **Replace agents:** keep the original Base names and private volumes, pass all required environment names, recheck both public pins and resolve every mismatch before proceeding. Apply the reviewed Manifest to all Hosts.
- **Recreate workloads:** the new internal Wire bridge and container DNS settings are applied on **creation**. A start or restart won't add them. Recreate every accessory and Service, including outbound-only workers. Use the correct retained or registry images, plan downtime for stop-first accessories and bring dependencies back first.

For example, after the approved Apply, using prebuilt image tags that actually exist in your registry:

```sh
basedef -d prod --host db accessory reboot redis
basedef -d prod --host db status redis
basedef -d prod deploy inference -P --version model-v7
basedef -d prod status inference
basedef -d prod deploy api -P --version api-v42
basedef -d prod status api
```

Pause after each Status check and test the real protocol. An accessory reboot is a new Release, not a command to migrate PostgreSQL data or convert a Redis persistence format. Use [database-specific procedures](accessories.md) for that work.

## If an upgrade stops halfway

Stop advancing Hosts. Identify which agents were replaced, which accepted Apply and which workloads were recreated. Check identity and application data before trying to restore any agent snapshot. Replacing a CLI binary does not reverse a storage or network migration. `basedef rollback` rolls back an application image, **not** the agent, control policy, Manifest or Docker networking.

For an incompatible new field, restore a reviewed configuration that the installed agents understand. For a failed replacement, verify access to the same Engine and the original state volume before retrying with an approved binary. If the Host or its identity was lost, follow [recovery](recovery.md) rather than deleting its pin. Finally, update CI version pins and [the optional coding-agent skill](agent-skill.md#update-an-existing-installation) independently.
