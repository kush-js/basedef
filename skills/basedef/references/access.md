# Access, deployment credentials and secrets

## Enrollment

- Verify the SSH destination, host fingerprint and admin privileges. Only with explicit approval, `basedef --host NAME host setup --yes` may install Docker through a supported Linux package manager, enable an active but disabled remote `docker.service` at boot and grant the SSH account root-equivalent Docker group access. A listening `docker.socket` alone is not enough for unattended recovery. Use `host bootstrap` to leave startup settings alone. Neither Host command applies the Manifest or deploys workloads. Top-level `basedef setup` does both. Never install a bare-host basedef daemon.
- Use Linux Hosts with Docker Engine API 1.44+ and `/var/run/docker.sock`. `host bootstrap` uses the operator Docker CLI against its current context (`address: local`) or Docker over SSH (`address: deploy@host`). Both the agent and Switchboard mount that socket and share the enrolled environment and private `/state` volume. Treat both as Host administrators. Never expose Docker TCP to avoid SSH setup.
- Bootstrap pulls `ghcr.io/kush-js/basedef:v<CLI version>` for the Engine platform. A failed pull uses the matching Linux operator executable or a Linux payload embedded in the Windows/macOS release. No second install. Docker Desktop must use Linux containers. `--offline` skips the agent pull, not workload pulls. `BASEDEF_AGENT_BINARY` bypasses GHCR: verify a matching static Linux release and target architecture first.
- `basedef auth id` creates or reads `$HOME/.basedef/controller.key` (Windows: `%USERPROFILE%\.basedef\controller.key`) and prints the public ID. Only the public ID is shareable. Creating or re-enrolling an agent with `--replace` enrolls the current controller as admin **in addition to** configured grants. Installing the CLI grants no access.
- Review and commit `basedef/<base>.pins.yml` after trusted bootstrap. It stores control and Wire public keys. Never commit key files, tokens or agent state. If keys change unexpectedly, stop and verify the actual target, Engine and state backup through a trusted channel. Don't delete pins or re-enroll on suspicion alone.
- `manifest apply` approves runtime settings and installs scoped dotenv keys, not new controller policy. An operator `deploy` now includes this admin step. Use `--skip-apply` with a scoped controller key. Deploy tokens and OIDC skip it automatically.
- [Agent upgrades](operations.md#agent-upgrades) use `host upgrade` without adding a controller. To change policy, enrolled environment, Switchboard version, Host Tailscale binding or [private iroh settings](traffic.md#private-iroh), get separate approval for `host bootstrap --replace` with the authorized enrollment identity and **all** required `--env NAME` flags again. This recreates both containers and interrupts private connections. Preserve `bd-<base>-state` and companion volumes.

## Private SSH with opkssh and Pigeons

Check `basedef host --help` for `access` and `cloud-init` (v0.11.0+). [Full guide](https://basedef.sh/docs/opkssh/). Require explicit permission to install missing utilities and the two private SSH services and grant **all** identities accepted by an issuer for the configured public client a shared Linux account. Verify that the identity provider restricts membership. A sudo or Docker account is root-equivalent. Never use personal OAuth secrets or Deploy credentials for this.

- **Preflight:** verify x86-64 or ARM64 Linux, an existing login account (`debian` is just an example), OpenSSH server and a running service manager. Check systemd, OpenRC, runit, s6, dinit or SysV prerequisites in the guide. Use root, `sudo -n` or `doas -n`. On SELinux, get approval for the `basedef_ssh` module, including outbound HTTP-port access for `sshd_t` to retrieve signing keys. Don't change the firewall, enable public SSH, disable SELinux or assume the username. Require console recovery and test a second login after reboot.
- **Existing Linux server:** select one Host with a trusted SSH `address`, including Tailscale SSH. `basedef --host api host access --issuer https://auth.example.org --ssh-user debian` installs the tools, registers the operator's provider, logs in, installs the Host over SSH and verifies the alias. The OIDC provider and dedicated public client must already exist. Keep the recovery route. If root, non-interactive sudo and doas are unavailable, relay the administrator action from the error, never ask for a password.
- **New Linux VPS:** leave `address` out, not `local`. `basedef --json --host api host cloud-init --issuer https://auth.example.org --ssh-user debian --yes` writes local user data only. Give the entire file to the authorized provisioner. For binary user data with a 16 KiB limit, gzip it first. Regenerate pre-v0.11.0 user data for non-Ubuntu images. Retrieve the public profile from the verified provider console or `/root/basedef-ssh.json`, not an untrusted project. Save just the JSON as `basedef/<base>.api.ssh.json`. No inbound port or pre-existing SSH is required.
- **Developer or renewal:** a trusted profile makes `host access` developer-only. On macOS/Linux use interactive login or, with approval, `basedef --json --host api host access --yes --identity "$HOME/.ssh/opk_dex"` with a current matching opkssh key and adjacent `-cert.pub`. Omit `--identity` to reuse the current managed credential in unattended mode. Stop on missing login, conflicting issuer or changed pins; never overwrite an identity, disable checking or print tokens. Verify the returned alias and Linux account.
- For **separately authorized** enrollment, `host setup --opkssh` may prepare Docker and `host bootstrap --opkssh` requires Docker access. Both run the SSH flow first; neither deploys. Keep the SSH handoff separate from the Base's public `.pins.yml` and deployment credentials. Never use SSH as an automatic fallback for a rejected Deploy.

## Control path and grants

Default remote control is relay-based iroh. The explicit `local`, `ssh` and `tailscale` control modes use Docker access; the last is Docker over SSH to a tailnet destination, not automatic node enrollment. Those modes bypass reduced iroh permissions and cannot be used with CI credentials. Application `wire.transport` is independent.

With [private iroh](traffic.md#private-iroh), operators and CI runners need the approved Manifest, public pins, a matching CLI and DNS and HTTPS access to the private relays. Relay admission is not a control grant. With GitHub OIDC, the runner still needs the job token service and the agent needs GitHub's public signing keys.

`control.policy.controllers` is a list of `{id, scopes, service?, wire?, expires?}`. Use an actual public ID, optional Service key and optional Unix expiry. A single grant must cover the requested action and Service. Use `wire` for [developer TCP access](traffic.md#join-from-a-laptop); the optional `wire` field requires a wire-only grant. Use `read` for scoped Status, logs or history; an unscoped reader can inspect routes, audit, locks and secrets status. `exec` can see workload secrets. `deploy` permits registry pull and prebuilt rollout only. Administration, including `manifest apply`, rollback, pruning, changing locks, secret checks, pairing, ingress sync and `--local-image`, requires broader authority.

### CI without SSH keys

Only after enrollment, pins, Host pull access and approved configuration are in place:

- **GitHub Actions:** set `permissions: {contents: read, id-token: write}` on a trusted job, specify a protected `environment`, and provide `BASEDEF_GITHUB_AUDIENCE` matching the enrolled grant. The CLI handles the token exchange and adds a per-connection binding. Never fetch or print an OIDC token yourself.
- **Other CI:** use an operator-issued `BASEDEF_DEPLOY_TOKEN`, scoped to this Base and preferably one Service. `basedef auth token --service api --ttl 600` prints a secret. TTL range 1–3600 seconds. It's reusable while valid and the issuer remains authorized. Do not put a fresh token into a generated YAML file. Use only one credential method per process.
- `basedef build push api --version "$GITHUB_SHA"` needs Buildx and builder push credentials. After approval use `basedef deploy api -P --version "$GITHUB_SHA"` with the same tag. The Deploy job can run without Docker or SSH. Do not follow it with Status commands under a Deploy-only grant. Use a client smoke test or a separate reader.

Example policy fragment. Replace every identity and pin the exact workflow ref. Do not loosen claims for a failing job:

```yaml
control:
  transport: iroh
  policy:
    github:
      - repository: example/shop
        repository_id: "123456789"
        workflow_ref: example/shop/.github/workflows/deploy.yml@refs/heads/main
        environment: production
        audience: basedef:shop-prod
        service: api
```

## Select secret sources

Use `basedef/secrets` with list-style `env.secret` by default. No mandatory vault, Deadbolt installation or pairing. Keep the Manifest reference-only. Use per-Service `env` rather than globals for limited credentials. Top-level `env` applies to Services, not accessories. `env.clear` holds non-secret strings only. `env.files` writes text to `/run/secrets/NAME` on a read-only Release volume (mode `0400`); set a numeric UID for non-root consumers. `env.secret` becomes Docker environment data, visible to Docker admins.

| Source | Selection and refresh |
| --- | --- |
| Operator dotenv | `env.secret: [TOKEN, APP_KEY:SOURCE_KEY]` or a mapping such as `APP_KEY: dotenv://SOURCE_KEY`. Read `basedef/secrets-common` then `basedef/secrets` or `basedef/secrets.<destination>` **instead** of the unsuffixed file. `secrets.env_file` overrides both with one exact path. Apply before Deploy to refresh the Host snapshot. Exclude files from Git **and** Docker builds. |
| Agent environment | `env://NAME` means the enrolled environment shared by the agent and Switchboard, not a variable in CI. Pass names only at bootstrap. Changing values requires authorized re-enrollment. |
| Agent file | `file:///absolute/path` refers to an existing regular UTF-8 file **inside** the agent. No automatic transfer from the operator. |
| Deadbolt | `deadbolt://vault/item/field`. A paired Host gets vault membership, not just one field. Scope the vault, not only the reference. |
| 1Password Connect | `op://vault/item/field` or `op://vault/item/section/field`. Configure `secrets.onepassword.host` (HTTPS origin) and `.token` (`env://` or `file://`), or `OP_CONNECT_HOST` and `OP_CONNECT_TOKEN` on the agent. Disambiguate with IDs. |
| Generic | `secret://...` requires explicit `secrets.provider: deadbolt` or `1password`. Never guess a manager for the user. |

For [Deadbolt setup](https://basedef.sh/docs/deadbolt/), run the commands on a trusted workstation. No manual Deadbolt install or `deadbolt join` on the Host. Put `deadbolt://prod/Session/credential` under the consuming Service's `env.secret` map first. `basedef secrets init prod` creates a new vault locally; skip it for an existing vault. Have the operator create the field privately. Bootstrap new Hosts, then `manifest apply` to provision the companion container where needed. Don't use `setup` to deploy an unpaired workload.

For each consuming Host, have the operator invite it from the unlocked vault with `deadbolt -v prod devices add --local 127.0.0.1:0` and pass the fresh code privately to `basedef --host api secrets pair-host` using [hidden Bash input](https://basedef.sh/docs/deadbolt/#pair-the-host). Never request a code, passphrase or recovery kit. Check `secrets status` and `secrets check` on that Host before Deploy. Infrastructure secrets may require repeating Apply after pairing. After rotation, verify sync and redeploy consumers; a restart keeps old values.

OTLP headers must reference the complete value. For `output.otel` use the operator's `env://` or `dotenv://`; for `logging.otel` use Host references. Don't add exporter credentials to workload environments. Use the provider's OTLP/HTTP endpoint, preferably HTTPS: `dd-api-key` for Datadog, `Authorization` including `Basic ` for Grafana Cloud, `x-sentry-auth` for Sentry. Verify a new event after rotating and applying agent credentials. Treat both log content and local output files as sensitive.

A rotation is incomplete until affected consumers have been recreated or the proxy has reloaded and application access has been checked. A Docker restart does not replace environment data. Never recommend a global prune or deleting a vault to fix a missing secret.
