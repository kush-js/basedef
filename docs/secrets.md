# Secrets

[Docs](README.md) · [Access and CI](control-and-ci.md) · [TLS](ingress.md)

There is **no default secret manager**. Omit `secrets` unless you want to set an env-file path, configure 1Password Connect or choose the provider for `secret://`. Supply references in the Manifest, never literal credentials.

For a worked example, follow a value [from operator file to running replica](environment.md). For vault setup and secure pairing, use the [Deadbolt and 1Password runbooks](secret-providers.md).

## Start with an env file

`basedef init` creates an optional `.basedef/secrets` template with owner-only permissions on the operator. Keep it out of source control **and** every applicable Docker build context. Example contents, with non-sensitive sample values:

```dotenv
DATABASE_URL=postgres://db.internal/shop
APP_TOKEN='a value with spaces and a literal $'
```

In the Manifest:

```yaml
services:
  api:
    hosts: [edge]
    artifact: registry.example.org/team/api
    env:
      clear: {APP_ENV: production}
      secret: [DATABASE_URL, API_KEY:APP_TOKEN]
```

`API_KEY:APP_TOKEN` (no space after the colon) gives the container `API_KEY` from the file's `APP_TOKEN`. List entries must be `NAME` or `NAME:SOURCE`, not reference URLs. To mix sources, use the mapping form below instead. Only referenced keys are sent. The CLI parses dotenv syntax, not executable shell scripts. Single-quote values containing literal dollar signs. A missing or empty requested key fails preflight.

| Invocation | Operator file lookup, in increasing precedence |
| --- | --- |
| No destination | `.basedef/secrets-common`, then `.basedef/secrets` |
| `-d prod` | `.basedef/secrets-common`, then `.basedef/secrets.prod` **instead of** `.basedef/secrets` |
| `secrets: {env_file: .env}` | That exact file only, even with `-d`. Paths are relative to the working directory unless absolute. |

`setup` and `manifest apply` collect the effective keys per selected Host and send them over the administrative channel. The agent stores a private **plaintext** snapshot (mode `0600`) separate from the approved Manifest. Protect the state volume and backups. A later Deploy doesn't upload new values or require the file on the CI runner.

## Select sources per value

```yaml
secrets:
  env_file: .env
  onepassword:
    host: https://connect.example.org
    token: env://OP_CONNECT_TOKEN
env:
  clear: {LOG_LEVEL: info}
  secret:
    SESSION_KEY: dotenv://APP_TOKEN
    API_PASSWORD: op://Production/API/password
    SIGNING_ID: deadbolt://prod/signing/id
    REGION_TOKEN: env://REGION_TOKEN
  files:
    SIGNING_KEY: file:///state/credentials/signing.pem
```

This example is top-level, so all Services inherit these values. Prefer a Service's own `env` for narrowly scoped credentials. Local entries replace the same inherited name within a map. Accessories never inherit global `env`. Keep `clear` and `secret` names disjoint. For `env.files`, the key is the filename, not a path: `SIGNING_KEY` becomes `/run/secrets/SIGNING_KEY`.

| Reference | Where it is resolved |
| --- | --- |
| `dotenv://NAME` | Operator file during Apply; Host snapshot during Deploy. Also used by list shorthand. |
| `env://NAME` | Host agent environment. Pass a variable **name** with `host bootstrap --env NAME` or `setup --env NAME`, not `NAME=value`. This is not automatic access to the Host shell. |
| `file:///absolute/path` | Regular UTF-8 file inside the agent. Provision it separately; a path on the operator or Host OS isn't automatically mounted. |
| `deadbolt://vault/item/field` | Local Deadbolt sidecar, including optional default-vault `deadbolt://item/field`. Encode `/` and `%` in names. |
| `op://vault/item/field` | 1Password Connect over HTTPS. Use `op://vault/item/section/field` or IDs to disambiguate. |
| `secret://…` | Requires **explicit** `secrets.provider: deadbolt` or `secrets.provider: 1password`. Explicit schemes still override that choice. |

These references also work for registry pulls, Wire credentials and ingress secrets. The 1Password Connect token itself must be `env://` or `file://`. Operator registry login has [separate rules](deployments.md#registry-access). Other tools can export a dotenv file or provision an environment variable or regular file. There is no arbitrary CLI plugin or shell evaluation.

Values must be nonempty UTF-8 text, contain no NUL and fit the 10 MiB per-value limit. The full serialized iroh request, including an Apply payload, is limited to 2 MiB. Use Host-side references for large values. Avoid incidental trailing newlines in files if the consumer expects an exact string.

## Pair a Deadbolt Host

1. Use a vault scoped to the target environment. A paired Host is a vault device, **not** a reader limited to the fields listed in its Manifest. Set an explicit `deadbolt://` reference first. To create a vault, install the Deadbolt CLI on the trusted workstation and run `basedef secrets init prod`. Skip initialization for an existing vault.
2. Run `basedef host bootstrap` and `basedef manifest apply`. The agent provisions the pinned sidecar only where an effective reference needs it. Linux x86-64 and arm64 are supported. If Wire or ingress needs the vault immediately, the first Apply may fail after recording the initial Manifest. Pair, then repeat Apply.
3. On a trusted, unlocked device, run `deadbolt -v prod devices add`. Keep it online. Supply the fresh four-word invitation to `basedef --host edge secrets pair-host` on stdin. The CLI doesn't hide terminal input: use the [hidden-input Bash example](secret-providers.md#enroll-then-pair-one-host-at-a-time). Don't put the code in arguments, chat or a script. Repeat separately for each new Host.
4. Check `basedef --host edge secrets status` and `basedef --host edge secrets check`. Confirm sync before deploying. `check` tests reference resolution; it does not prove that an external API will accept the credential.

The sidecar keeps vault state in `bd-<base>-deadbolt-state`; the private agent volume holds its unattended unlock key. Compromise of both compromises access. The agent unlocks on reconciliation or demand. Do not replace missing keys to silence an error. On retirement, revoke the device from a trusted device and rotate values it could read.

## 1Password Connect

Use the `onepassword` settings above or supply `OP_CONNECT_HOST` and `OP_CONNECT_TOKEN` to the agent. The Host must reach the HTTPS origin; omit URL credentials, paths, queries and fragments. Use a token scoped to the intended vaults. Connect names must be unambiguous; use IDs for special characters, duplicate labels or a field sharing a name with an attachment. The adapter reads text fields and UTF-8 attachments, not a workstation's interactive `op` session.

## Rotate and verify

| Changed source | Refresh before recreating consumers |
| --- | --- |
| Dotenv values or references | `basedef manifest apply` with the correct destination |
| Agent environment | `basedef --host edge host bootstrap --replace --env NAME` including **every** variable still required on that Host |
| Vault, Connect or agent file contents | Update at source, wait for synchronization if needed, then `basedef secrets check` |
| Custom TLS PEMs or tunnel token | Refresh the source as above, then `basedef ingress sync` |

Recreate the Service with `basedef deploy api -P --version v42` using the intended tag, or use `accessory reboot` during a maintenance window. A restart alone retains the old environment and mounts. Test actual application access, then revoke old credentials when safe.

`env.secret` becomes ordinary Docker environment data, visible to Docker administrators. `env.files` uses a read-only, per-Release volume with mode `0400`; set a numeric `user` matching the reader for non-root images. Old Releases can still contain the old values. Never log secrets, publish raw audit bundles or use secrets as image build arguments.
