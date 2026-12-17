# Hosts, Sites and SSH

[Docs](README.md) · [Getting started](getting-started.md) · [Access policy](access-policy.md) · [CLI](commands.md#host-routing-and-logs)

A Host is a logical name for one Docker Engine. A Site groups Hosts that should be preferred over more distant ones for private connections. Neither creates a VM. Decide first how to **reach Docker for enrollment**, then how to **send later commands**. These can be different.

## Define inventory once

This is a complete inventory without workloads. It's safe to validate locally. Replace addresses before contacting Hosts.

```yaml
base: atlas
sites:
  east: {provider: example, region: east-1}
  west: {provider: example, region: west-1}
hosts:
  edge-a: {address: atlas-a, site: east, tags: [web, canary]}
  edge-b: {address: deploy@b.example.org, site: east, tags: [web]}
  worker: {address: 'ssh://deploy@jobs.example.org:2222', site: west, tags: [jobs]}
control: {transport: iroh}
```

`edge-a` is the key used for placement, selectors, public pins and exact Wire addresses. `atlas-a` is an SSH alias. Neither has to be the operating system's hostname. If a Service has `hosts: [edge-b, edge-a]`, that list determines the order of its rollout batches. A tag never adds a Host to that list.

A Site preference is based on matching `site` keys, not measured latency or matching `provider` / `region` strings. No Site is a valid choice, but two unassigned Hosts don't gain same-Site preference. See [how Switchboard chooses a connection](networking.md#how-a-connection-is-chosen).

## Choose a Docker path

| `address` | Enrollment path | Check from the operator |
| --- | --- | --- |
| `local` | Docker CLI using its current context and environment | `docker context show` and `docker version` |
| `deploy@b.example.org` | Docker over SSH as `deploy` | `docker --host ssh://deploy@b.example.org version` |
| `atlas-a` | SSH uses the matching OpenSSH configuration | `docker --host ssh://atlas-a version` |
| `ssh://deploy@jobs.example.org:2222` | SSH on a nonstandard port | `docker --host ssh://deploy@jobs.example.org:2222 version` |

`basedef` runs directly in macOS, Windows PowerShell or Linux. On Docker Desktop, choose **Linux containers**. For `address: local`, check the target with `docker version --format '{{.Server.Os}}/{{.Server.Arch}}'`. A Windows container Engine cannot run the agent. With remote Docker over SSH you do not need Docker Desktop running on your laptop.

Use one logical Host per Engine **within a Base**. Both the agent and Switchboard mount `/var/run/docker.sock` and share the enrolled environment and private state. Treat both as Host administrators. Do not expose an unauthenticated Docker TCP listener. Selecting `local` doesn't force the Engine to be on your laptop: a remote Docker context or `DOCKER_HOST` can change the actual target.

A client using enrolled iroh pins can omit `address` if it won't bootstrap. Keep a trusted inventory for future recovery. `control.transport: ssh` and `control.transport: tailscale` instead reach Docker over SSH and have administrative access. Tailscale control requires a working SSH path over a tailnet you already manage. It doesn't enroll nodes or change `wire.transport`.

## Private SSH with your own identity provider

[Set up opkssh and Pigeons](opkssh.md) for normal `ssh` from macOS or Linux to a Linux Host. This opt-in path runs two Host services independent of Docker. Existing machine: `host access` uses the trusted `address` once. New machine: `host cloud-init` creates user data without SSH; omit `address` and use the public profile from the provider console. Reuse that profile for other developers and credential renewal.

`host setup --opkssh` and `host bootstrap --opkssh` run the access flow first and verify the resulting SSH alias before using it for enrollment. They do not select a new control or Wire transport. Require an explicit approval of the **whole** issuer/client membership for the chosen Linux account before enabling this option.

## Configure SSH on the operator

For example, put this in your own `~/.ssh/config`, not in `basedef/basedef.yml`:

```text
Host atlas-a
  HostName a.example.org
  User deploy
  Port 2222
  IdentityFile ~/.ssh/atlas_deploy
  IdentitiesOnly yes
```

Use a verified private destination or an SSH alias with `ProxyJump` where necessary. Verify the server's host-key fingerprint through the provider or another trusted channel before accepting it. The remote setup path requires strict host-key checking, batch mode, no forwarded agent and no forwarded ports. Password prompts and interactive sudo are unsuitable.

```sh
ssh -o BatchMode=yes -o StrictHostKeyChecking=yes atlas-a 'id -un; uname -s'
```

Expect the intended account and `Linux`. If you plan to reuse an existing Engine, check the target Docker server version as well. Docker Engine API 1.44 or newer is required. After a group change, reconnect any cached SSH master so the new session picks up the permissions.

## Bootstrap or setup?

| Situation | Authorized action | What changes |
| --- | --- | --- |
| Existing, working Engine | `basedef --host edge-a host bootstrap` | Install or start the agent and Switchboard through Docker. No package installation or systemd change. |
| Fresh Linux Host with a supported package source | `basedef --host edge-a host setup --yes` | Prepare Docker over SSH, check access and bootstrap. May install Docker packages, enable Docker at boot and grant the SSH account root-equivalent access. |
| Existing local Engine | `basedef --host dev host setup` with a `dev` Host using `address: local` | Check and bootstrap the selected Engine only. No local package installation. |
| Running agent needs a code update | `basedef --host edge-a host upgrade` | Keep enrollment and the running Switchboard. Allow a [one-time maintenance window](upgrading.md#upgrade-an-enrolled-host) for a legacy combined agent. |
| Refresh Switchboard, change policy, environment or Host Tailscale binding | `basedef --host edge-a host bootstrap --replace` | Re-enroll and recreate **both** containers, retaining state but interrupting private connections. Repeat all required `--env NAME` flags. |

For remote setup, the SSH user needs root, `sudo -n` or `doas -n` for privileged changes. A working Engine with a usable Unix socket needs no package installation. On a fresh machine, choose an image with a package source for Docker Engine API 1.44+:

| Package manager | Fresh installation |
| --- | --- |
| APT | Debian and Ubuntu use Docker's signed repository. Other APT images need a compatible `docker.io` package. |
| DNF or YUM | Fedora, CentOS, RHEL, Rocky, AlmaLinux and Oracle Linux use Docker's signed RPM packages. The extra repository is transaction-only; manage updates separately. Amazon Linux uses `docker`; other RPM images need `moby-engine` and `docker-cli`. |
| APK | Alpine needs `docker` and `docker-openrc` in enabled repositories, usually `community`. |
| pacman, Zypper or XBPS | Uses the distribution's `docker` package. |

Setup starts Docker through systemd, OpenRC, SysV with `update-rc.d`, runit (`/var/service`) or dinit. If the image lacks a compatible package or service manager, install and start Engine through your provisioner, then use `host bootstrap`. Do not substitute Podman's Docker CLI compatibility layer. The separate `host access` and `host cloud-init` commands **never install Docker**.

`host setup` does not upgrade an existing Docker installation or repair a broken daemon. When reusing an active systemd `docker.service` that's disabled at boot, it enables the service. It also adds a running OpenRC Docker service to the default runlevel if missing. A working `docker.socket` alone can leave containers offline after reboot. Use `host bootstrap` if you must not change startup policy.

**None of these Host commands applies the Manifest or deploys Services.** `basedef setup`, without `host`, is different: it assumes Docker works, enrolls selected Hosts, applies the complete configuration, boots missing selected accessories and deploys Services. Use it for an intentional initial rollout, not for checking access.

## Verify enrollment before Apply

In the `atlas` example, after preparing Docker on all three machines:

```sh
basedef manifest check
basedef host bootstrap
```

Review `basedef/atlas.pins.yml`. Each Host has a public control `endpoint` and a separate `wire` key. Initial enrollment and `--replace` add the current controller as an administrator in addition to configured grants. `host upgrade` does not. Use an approved enrollment identity and never share `$HOME/.basedef/controller.key`.

- Commit the reviewed public pins with the Manifest so other operators and CI can authenticate Hosts. Explicit Manifest pins take precedence over the saved values.
- Stop on a mismatch. Check that the SSH alias still reaches the right Engine and the private `bd-atlas-state` volume is intact. Repeating `--replace` or deleting the pin isn't proof that an identity is legitimate.
- Enroll **all** Hosts before applying a multi-Host Wire. On a new Host, `host status` can report `no Manifest installed` before the first Apply. That is not a reason to re-enroll it.

```sh
basedef manifest apply
basedef host status
basedef --host edge-a host logs -n 20
```

For this inventory-only example expect an online Host line for each machine, not a serving Release. To exercise real traffic, use the [three-Host lab](multi-host.md) in its own project.

## Select the smallest target

```sh
basedef --site east host status
basedef --host edge-a,edge-b --tag canary host status
basedef --host edge-a --site east --tag web audit
```

The first command targets `edge-a` and `edge-b`. The second targets only `edge-a`. The third narrows the audit to the same Host. `--host worker --site east` matches nothing and fails. A workload command intersects these filters with the workload's own placements. Filters on `manifest apply` choose **recipients**, not which parts of the Manifest they receive.

When adding a Host, bootstrap just the new machine, verify its keys, then distribute the updated Manifest and pins to affected peers. Deployment is a separate step. Before removing a Host, drain traffic, remove its recorded Releases while still assigned and retire trust deliberately. See [moving workloads](operations.md#move-or-retire-a-workload) and [recovery](recovery.md).
