# Troubleshooting

[Docs](README.md) · [Operations](operations.md) · [CLI](commands.md)

Keep the same Manifest, destination and Host filters throughout diagnosis. Start with a bounded check, not another Deploy. Assume credentials may appear in application logs; inspect locally and redact before sharing.

```sh
basedef --version
basedef manifest check
basedef status
basedef lock status
basedef audit
```

`manifest check` is local. The last three require Host access. A Deploy-only token cannot run them. If `manifest check` fails, resolve that error before interpreting any remote failure.

## Targeting and authorization

| Symptom | Check and next action |
| --- | --- |
| Unknown field, no matching Hosts or workloads | Inspect the merged `basedef manifest`. Use `hosts` lists, `artifact`, and `services`/`accessories` maps. Filters intersect. Use the workload key, not a Callsign. Lists in an overlay replace base lists. |
| `host setup` fails over SSH | Verify host identity and non-interactive SSH access. For installation, confirm the remote OS and root or passwordless sudo. For an existing Engine, check `/var/run/docker.sock` and the SSH account's Docker permissions in a fresh SSH session. Don't bypass host-key verification. |
| Host only comes back after `docker ps` | Before touching the Docker socket, check `systemctl is-enabled docker.service` and `systemctl is-active docker.service` on a systemd Host. A socket-activated Engine may not start containers at boot. Review [remote setup](getting-started.md#prepare-a-remote-host) before changing startup policy. |
| CLI cannot find the Manifest after upgrading | [Migrate the project directory](project-layout.md#migrate-an-existing-project) or pass `--manifest PATH`. An explicit YAML path does not redirect the pins, secrets or hooks. |
| A replica restarted or the Release changed with no CI job | Check `basedef audit` for a [health action](health.md), then review the installed probe, application logs and Docker events. |
| Missing pins or `no pinned endpoint` | Confirm the working directory, Base name and `basedef/<base>.pins.yml` are correct. Bootstrap only genuinely new Hosts via an admin channel. |
| Pinned control or Wire key changed | Stop. Verify the machine, Docker context and agent state volume through a trusted path. Restore the original identity or explicitly re-enroll a verified replacement. Never auto-accept a new pin. |
| Control timeout | Check Host power, agent logs and outbound discovery/relay connectivity. With authorized Docker access, inspect `docker logs --tail 50 bd-<base>-agent` on that Engine. Changing the application Wire does not change control transport. |
| `control request denied` | Check `auth id`, grant scope, service, expiry and clock. The active policy comes from enrollment. For OIDC compare repository ID, workflow ref, environment and audience; verify `id-token: write` and JWKS connectivity. |
| `Deploy lock is held` | Determine who holds it and whether work is in progress. Inspect individual Hosts; release only an authorized lock. |

## Artifact and rollout

- **Dirty checkout or no Git HEAD:** for an existing image supply `-P --version TAG` or pin the prebuilt tag/digest in `artifact`. Do not rebuild a previously approved tag just to satisfy CI.
- **Builder succeeds, pull fails:** compare the builder's push repository to the **installed** repository. Check platform, registry hostname including port, Host egress and pull credentials. A builder login is not an agent login. `--local-image` only works if the image exists on every target Engine.
- **Candidate rejected:** check `status`, `service releases NAME` and `host logs`. The failed candidate may already have been discarded; `logs NAME` may show the preceding Release. Confirm the app listens on the container interface, the health path returns 2xx without redirects and Docker's own health check is not failing. Check startup time, available resources and conflicting volumes before extending timeouts.
- **Command failed but new code is serving:** review the post-deploy hook, stop and prune steps. Inspect [partial rollouts](operations.md#recover-a-partial-rollout) per Host before retrying.
- **No retained Release:** inspect the selected Host's history. A stopped rollback target may have been pruned. If the original image is still in the registry, an approved prebuilt Deploy can recreate it with current settings.

## Traffic

| Symptom | Check and next action |
| --- | --- |
| `callsign` fails or a name doesn't resolve | Use the receiver's workload key with `basedef callsign redis`. Check for explicit `callsign: cache` and `port: 6379`. Test `cache.wire` from a managed caller, not the Host. Check `basedef --host edge switchboard routes` on the caller's agent. A caller doesn't need its own Callsign. |
| Only one Wire fails | Check **both** membership lists after overlay merging. `[asia]` replaces `[default]`; `[]` disables Wire access and requires omitting `callsign`. Try `basedef callsign redis --wire asia` and use `cache.asia.wire` or the exact `cache.data.asia.wire`. A miss never searches other Wires or public DNS. |
| Names stopped working after an upgrade | Check [the instructions for your original version](getting-started.md#change-or-upgrade). Coming from v0.1 requires recreating callers and receivers for the Wire bridge. Upgrading v0.2.0 to v0.2.1 does not. Docker's `127.0.0.11` inside a managed workload is expected. |
| Host healthy but a database pool fails after a restart | Test a new connection from the same caller. Discard broken connections and check the outcome of interrupted transactions before retrying. The [iroh idle timeout](networking.md#iroh) is not an application deadline. |
| Route exists, connection fails | Check final Host readiness and application response. An exact address won't fall back. Compare all agents' installed placements and Wire pins. For WireGuard verify keys, `/32` routing and UDP reachability. For Tailscale verify node membership, MagicDNS or configured IPs, ACLs and TCP port. A changed Host Tailscale binding needs agent replacement. |
| Foreign peer fails | Compare the [two Manifests](networking.md#connect-two-bases): same named Wire, iroh, reciprocal foreign Host and Base names, verified public `wire` pins, matching import port and export Callsign. The exporter must serve locally. Apply on both sides. |
| ACME challenge fails | Direct mode needs all A/AAAA answers pointing to one reachable ingress on TCP 443 without a TLS-terminating proxy. For orange cloud use DNS-01; check the zone, DNS Edit permission and TXT delegation. Use staging only on an unproxied test name. |
| Cloudflare 525/526 or redirect loop | Check origin SNI, DNS SAN, certificate validity, proxied setting and [Full (strict)](ingress.md#cloudflare-proxy-orange-cloud). Check hostname-level rules. Do not weaken TLS or flip the entire zone as a diagnostic. |
| Tunnel connected, 502 or no app response | Check `ingress.tunnel`, preserve Host and use `http://127.0.0.1:8080` in the remotely managed tunnel. A connector dialing an orange-cloud-only listener on 443 fails its source check. Inspect `ingress logs --tunnel`, `ingress logs`, backend health and outbound TCP/UDP 7844. |
| Tunnel returns 403 over HTTP | Use HTTPS. Configure HTTP-to-HTTPS redirects at the edge rather than opening port 80 on the Host. |
| Proxy rejects a request | Verify SNI and Host match. Proxied mode accepts Cloudflare source addresses and expected visitor headers only. Don't simulate a visitor by forging forwarded headers. |

## Secrets

`basedef secrets status` reports provider state; `basedef secrets check` resolves the installed Host references. Neither is a local dotenv linter. Check the destination file rules and repeat Apply after authorized dotenv changes. Missing `env://` values belong on the agent; changing a laptop shell variable doesn't update a running agent. For `secret://`, set an explicit provider. For 1Password ambiguity, use a section or unique ID. For Deadbolt, check pairing, synchronization and the private unlock key before replacing anything.

If a workload still sees the old value, confirm it was **recreated** after rotation. A restart uses the existing environment. See [secret rotation](secrets.md#rotate-and-verify).

When reporting a bug, include the binary version, redacted Manifest fragment, exact non-secret invocation, target scope, expected and actual Status and sanitized error. Never include the agent volume, private keys, tokens, vault data or raw `docker inspect` output.
