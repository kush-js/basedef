# Upgrade the CLI and Host agents

[Docs](README.md) · [Install](getting-started.md#install-basedef) · [Hosts and SSH](hosts.md) · [Recovery](recovery.md)

The installer updates an executable on the machine where you run it. It **doesn't** replace running agents, deploy your Services or update your coding agent's skill. Decide which of those changes you intend before rolling through a Base.

## Inventory the versions

On the operator:

```sh
basedef --version
basedef -d prod manifest check
basedef -d prod status
basedef -d prod lock status
```

On each actual Docker Engine, using its approved management path, check the agent separately. This example uses the `inference-prod` Base from the [production overlay](examples.md#add-a-production-destination):

```sh
docker exec bd-inference-prod-agent /basedef --version
docker ps --filter label=basedef.base=inference-prod
```

`basedef host status` reports reachability and workload health, not the agent build. Record the operator and agent versions, public pins, active Releases, workloads with persistent data, ingress placement, current Docker bindings and all required **names** passed via `--env`. Keep actual credential values in their approved secret store.

Check for a safe maintenance window. Replacing an agent interrupts that Host's DNS, control and private forwarding. Existing application connections can break. A second web replica on the same Host doesn't provide a second agent. Move traffic to independent healthy placements where possible and plan for a single database Host to be temporarily unavailable.

## Install a specific CLI release

To reproduce the current guide's Linux or macOS CLI version:

```sh
curl -fsSL https://basedef.sh/install.sh | BASEDEF_VERSION=v0.11.0 sh
export PATH="$HOME/.local/bin:$PATH"
basedef --version
```

The installer selects the operator's architecture. **Installing the CLI never upgrades a Host.** New enrollments and upgrades ask each target Engine to pull the corresponding Linux AMD64 or ARM64 image, for example `ghcr.io/kush-js/basedef:v0.11.0`. The tag is the CLI version, not your application's version or `latest`. The CLI checks the executable's reported version before granting it access to the Docker socket. Use only trusted releases.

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

From v0.5.x to v0.6.0, install the CLI first. No Manifest migration, vault setup or application Deploy is required. For a code-only update, use `host upgrade` rather than `host bootstrap --replace`. Keep the current Manifest and public pins, pause concurrent Deploys and verify a backup of the agent state volume. Use the same Docker or SSH admin path as bootstrap. A Deploy-only CI credential cannot upgrade Hosts.

```sh
basedef manifest check
basedef --host edge host status
basedef --host edge host upgrade
basedef --host edge host status
basedef --host edge switchboard routes
basedef --host edge secrets check
```

Verify the actual agent version on that Engine with the `docker exec` command above. Check an application request and a private connection before advancing to the next Host. The CLI processes selected Hosts one at a time and stops on error; previous successes stay upgraded. Use `--host` to pause between machines. Expect a brief interruption to control and private traffic on each changed Host.

A temporary container on the target Engine handles the swap through the Docker socket. It verifies the existing agent's identity and checks the replacement against the same control and Wire pins. An identical image ID skips the restart. Offline imports can produce a new ID even for the same version. The enrolled policy, environment, state volume, Docker bindings and installed Manifest stay on the Host. This doesn't enroll the operator, apply local changes or redeploy applications. The new agent runs normal startup reconciliation.

A failed startup or identity check triggers an attempt to restore the original container. Check Status and logs before continuing; this isn't a rollback of data or external services. After an interrupted command, inspect `bd-<base>-agent`, `bd-<base>-agent-next` and `bd-<base>-agent-previous` on the selected Engine. Never run two agents against one state volume. A leftover staging or backup name blocks another upgrade until you've verified which container to keep.

To **change** the enrolled policy, agent environment or Host Tailscale binding, intentionally use `host bootstrap --replace` and pass all required `--env NAME` flags again. That's re-enrollment, not a code-only upgrade.

### Without a registry pull

If GHCR is unavailable, basedef reports the failed pull and uses the running Linux executable or an embedded Linux Docker import on macOS and Windows. To bypass GHCR from the outset, choose the relevant command:

```sh
# Existing Host, matching Linux operator or either desktop release
basedef --host edge host upgrade --offline

# Linux x86-64 operator targeting an ARM64 Host offline
BASEDEF_AGENT_BINARY=./basedef-arm64 basedef --host gpu host bootstrap --offline
```

The override must be an **uncompressed**, verified static Linux binary matching both the target architecture and the CLI version. It bypasses registry pulls even without `--offline`; unset stale overrides when returning to GHCR. Group Hosts by architecture when supplying an override. Official Windows and macOS executables select the correct embedded payload per Engine automatically. A wrong version or platform fails before a running agent is replaced. `--offline` applies to agent distribution only. Docker installation, workloads and configured integrations may still require network access.

## From v0.4.x to v0.5.0

1. Install the new CLI on operators and CI runners. Keep your existing Manifest and public pins. Neither `manage_dns` nor `upstream_only` is enabled by the upgrade.
2. Before adding any new fields, replace enrolled agents **one at a time** using `basedef --host edge host bootstrap --replace`, substituting each Host and re-passing required `--env` names. Verify pins, Status and traffic between replacements. Plan an interruption on a single ingress Host. Even backend agents receive the complete Manifest.
3. For [dedicated ingress](load-balancers.md#haproxy-in-upstream-only-mode), first deploy and verify the same Service on the backend Hosts. Drain any workloads before removing an existing placement. For [public DNS](cloudflare.md#manage-public-dns-automatically), review permissions and existing records separately. There is no automatic takeover or removal of old DNS.
4. Check and apply the revised Manifest. Removing these new keys and applying again stops the corresponding behavior but does not undo DNS writes. Do this before reverting to an older agent.

## From v0.3.x to v0.4.0

Both [log exporters](telemetry.md) are off by default. For `output.file` or `output.otel`, update the CLI on every workstation and CI runner that reads the new keys. Add `basedef/logs/` to `.gitignore` and `.dockerignore` before writing files there. The CLI does not send its `output` configuration to agents.

For top-level `logging` or a workload's `logging.otel`, upgrade the enrolled agents first, **before** applying the new configuration. Use the existing Manifest and run `basedef --host edge host bootstrap --replace` one Host at a time, substituting your Host and repeating all required `--env` names. Check private connectivity and public pins between replacements. Older agents reject the new fields. After the upgrade, apply the revised Manifest on all affected Hosts. Existing containers can start forwarding immediately if their Docker logs are readable. Only changing a Docker driver or its options requires replacing the container.

## From v0.3.0 to v0.3.1

Update the operator and CI binary. No Host agent replacement is required for this patch. `basedef --host data setup` now finishes successfully when `data` only hosts accessories but other Hosts run Services. If v0.3.0 reported `no matching workloads` at the end of setup, check `basedef --host data status` before retrying: enrollment, Apply and the accessory step may have succeeded. Naming a missing or unplaced Service now fails **before** those steps.

## From v0.2.x to v0.3.0

1. Pause automatic Deploys. Update ignore rules, then [move the project files](project-layout.md#migrate-an-existing-project). The new CLI reads `basedef/basedef.yml` and no longer checks the old paths. Preserve your controller key and public pins. Update CI working directories, file provisioning and version pins together.
2. Before replacing an agent, check every current Service's readiness endpoint. **The new agent monitors existing Releases**, including Services with no `health` block. A failing running Service now defaults to one targeted restart per continuous failure. Older Manifests with an explicit `timeout: 30` keep that value. Acquire a maintenance lock before the upgrade if the endpoint is already failing.
3. Use `basedef --host edge host bootstrap --replace` one Host at a time, substituting your Host and repeating required `--env` names. Verify pins, Status and real traffic between replacements. Don't recreate databases for this upgrade. Release any maintenance lock you acquired before applying a Manifest.
4. Upgrade all relevant agents before sending `health.on_failure` or using the new accessory operations. Older agents don't understand these changes. Set [recovery](health.md) to `none` for monitor-only Services, validate, then apply. Repeating `setup` no longer replaces existing accessories. Explicit `accessory boot` and `reboot` still replace them.

## From v0.2.0 to v0.2.1

The CLI fixes destination selection for aliases and packaging during an operator upgrade. Host agents add iroh connection recovery and a custom userspace Tailscale login server. Existing Wires don't need new identities. This upgrade alone does not require recreating all application containers.

1. First validate your **currently supported** Manifest. Leave `wire.tailscale.login_server` out until the affected agents support it. Save a baseline request from each important caller.
2. Review the enrollment policy and who is running the replacement. The current operator will be enrolled as an administrator. Re-supply every required agent environment name, even if its value hasn't changed. An omitted `--env` is not inherited from the old container.
3. Replace one Host, then check its pins, control and actual application paths before the next. Don't rely on `boot.limit` to make a multi-Host bootstrap safe.

For `edge` in the production example, whose Tunnel token comes from the operator's dotenv file:

```sh
basedef -d prod --host edge host bootstrap --replace
basedef -d prod --host edge host status
basedef -d prod --host edge secrets check
basedef -d prod --host edge switchboard routes
basedef -d prod --host edge ingress logs --tunnel -n 20
```

If the agent instead needs `env://CF_API_TOKEN`, the replacement command must include `--env CF_API_TOKEN` along with any other required names. Use this as an alternative, not a second replacement. The command needs Docker-level access, not a Deploy-only token. Check the agent version directly and test a private call to each backend and an HTTPS request from outside.

Repeat for the other Hosts. Once the agents are current, review and apply any new configuration on all affected Hosts. For Headscale, see [userspace enrollment and node state](tailscale.md). For a socket-activated systemd Engine, `host bootstrap` doesn't enable boot-time startup; separately review the privileges of [host setup](hosts.md).

## From v0.1.0 to v0.2.x

This transition changes how workloads attach to the private network. Plan a coordinated maintenance window. Do not assume old and new agents can route across the migration. Back up agent state and application data first.

- **Before:** list every receiving Service and accessory, clients using implicit short names and every ingress Host with a remote backend. Choose explicit Callsigns and container ports. Give callers and receivers matching Wire memberships. A caller can have no inbound name.
- **Change client addresses:** for an accessory keyed `redis` with `callsign: cache`, use `cache.wire:6379`, or `cache.data.wire:6379` for just `data`. Old names are not aliases. Replace hardcoded URLs in configuration and secret sources as well as code. Validate each destination separately.
- **Replace agents:** keep the original Base names and private volumes, pass all required environment names, recheck both public pins and resolve every mismatch before proceeding. Apply the reviewed Manifest to all Hosts.
- **Recreate workloads:** the new internal Wire bridge and container DNS settings are applied on **creation**. A start or restart won't add them. Recreate every accessory and Service, including outbound-only workers. Use the correct retained or registry images, plan downtime for stop-first accessories and bring dependencies back first.

For example, after the approved Apply, using prebuilt image tags that actually exist in your registry:

```sh
basedef -d prod --host data accessory reboot redis
basedef -d prod --host data status redis
basedef -d prod deploy inference -P --version model-v7
basedef -d prod status inference
basedef -d prod deploy api -P --version api-v42
basedef -d prod status api
```

Pause after each Status check and test the real protocol. An accessory reboot is a new Release, not a command to migrate PostgreSQL data or convert a Redis persistence format. Use [database-specific procedures](accessories.md) for that work.

## If an upgrade stops halfway

Stop advancing Hosts. Identify which agents were replaced, which accepted Apply and which workloads were recreated. Check identity and application data before trying to restore any agent snapshot. Replacing a CLI binary does not reverse a storage or network migration. `basedef rollback` rolls back an application image, **not** the agent, control policy, Manifest or Docker networking.

For an incompatible new field, restore a reviewed configuration that the installed agents understand. For a failed replacement, verify access to the same Engine and the original state volume before retrying with an approved binary. If the Host or its identity was lost, follow [recovery](recovery.md) rather than deleting its pin. Finally, update CI version pins and [the optional coding-agent skill](agent-skill.md#update-an-existing-installation) independently.
