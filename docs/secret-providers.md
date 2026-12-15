# Pair Deadbolt or connect 1Password

[Docs](README.md) · [Secret sources](secrets.md) · [Host enrollment](hosts.md) · [Recovery](recovery.md)

How can `api` get its session key without putting it on the build or Deploy runner? Give the **agent on `edge`** access to a dedicated vault. Deadbolt keeps a synchronized copy there. With 1Password Connect the agent makes HTTPS requests to a server you operate. Neither adapter needs a vault login in the Service.

Choose one of the following setups. Both use the [example Manifest](examples/basedef.yml) adapted as `basedef/basedef.yml`, with Docker ready on all three Hosts. Keep `services.api.env.clear` and replace `services.api.env.secret` rather than adding a second `secret` key. Leave `inference` and `redis` alone. Run enrollment and Apply from a trusted administrator's workstation.

## Create a Deadbolt item

For Deadbolt, put this mapping under `services.api.env`:

```yaml
secret:
  SESSION_KEY: deadbolt://prod/Session/credential
```

Use a vault containing only what this Host can be trusted with. **Pairing adds a vault device**, not a grant to read one field. Install a compatible [Deadbolt CLI](https://github.com/anomalyco/deadbolt) on the workstation. For a **new** vault, in a private, unrecorded terminal:

```sh
basedef manifest check
basedef secrets init prod
```

This runs `deadbolt init prod` locally. Protect the passphrase and recovery kit separately. For an existing vault, skip initialization and unlock a trusted member device instead. Create an API item named `Session` with a text field `credential`. For example, if `SESSION_KEY_FILE` names an owner-only file outside the checkout containing exactly the intended value:

```sh
deadbolt -v prod new api credential=- --name Session < "$SESSION_KEY_FILE"
```

Use a unique item title or ID and the **exact** field name. `deadbolt://Session/credential` uses the device's default vault; prefer the explicit vault. Encode `/` as `%2F` and `%` as `%25` within names. basedef uses [Deadbolt's text reader](https://github.com/anomalyco/deadbolt/blob/65d57e5f84bf799c1d5aa1cfc95f91c20f48af3e/docs/secrets.md), not file injection. `env.files` can write a text field to a file; it can't retrieve a Deadbolt document attachment. An OTP field yields a short-lived code, not its seed or a renewable environment variable.

## Enroll, then pair one Host at a time

On fresh Hosts, separate enrollment from Deploy:

```sh
basedef host bootstrap
basedef manifest apply
basedef --host edge secrets status
```

Apply provisions a sidecar where an effective reference needs Deadbolt. Setting `secrets.provider: deadbolt` alone doesn't do that. The agent needs HTTPS access to `anoma.ly` to fetch the pinned Linux x86-64 or arm64 archive. It checks size and SHA-256 before installation. A running, unpaired sidecar is expected here.

On the unlocked device run `deadbolt -v prod devices add`. Keep it online and waiting. The four-word invitation authorizes a join; use it once within five minutes. In a second private **Bash** terminal, hide input explicitly: `pair-host` reads a line from stdin but doesn't disable terminal echo itself.

```bash
(
  set +x
  IFS= read -rs -p 'Deadbolt invitation: ' invitation || exit 1
  printf '\n' >&2
  basedef --host edge secrets pair-host <<< "$invitation"
)
```

Check `deadbolt -v prod devices` on the inviting device for `bd-inference-demo-edge` (adjust for your Base). Then run:

```sh
basedef --host edge secrets status
basedef --host edge secrets check
```

Look for an unlocked device and available vaults. Peer counts don't prove the latest change arrived. `check` resolves each distinct effective reference in the **installed** Manifest, including applicable registry, Wire and ingress credentials, not just `SESSION_KEY`. It doesn't print values or test application authentication.

### When the first Apply fails

- A new agent saves its first validated Manifest **before** configuring infrastructure. If Wire or ingress immediately needs a Deadbolt field, pair that Host, repeat Apply and check again. A failed batch may have left later Hosts without a Manifest; apply there before pairing.
- A later configuration failure normally leaves the previous Manifest installed. If it has no Deadbolt references, `pair-host` refuses even if a sidecar exists. Stage the workload reference first, pair and check, then switch dependent infrastructure. Don't deploy the workload between these steps.
- After an interrupted join, inspect device membership and Status before requesting another code. If pairing succeeded but unlocking failed, restore the matching `bd-<base>-state` (including `deadbolt.key`) and `bd-<base>-deadbolt-state` volumes. Don't generate a replacement key. The agent unlocks the store for unattended sync; protect both volumes and their backups.

## Use 1Password Connect instead

[Deploy Connect](https://www.1password.dev/connect/get-started) separately. Grant it access to a dedicated `Production` vault. Keep `1password-credentials.json` on the Connect side. Give `edge` a separate expiring **read-only Connect token** for that vault, not a personal login. The agent must reach a trusted HTTPS origin directly: no URL credentials, subpath, query, fragment or redirects.

Add this top-level block, substituting your origin:

```yaml
secrets:
  onepassword:
    host: https://connect.example.org
    token: env://OP_CONNECT_TOKEN
```

Replace `secret` and add `files` under `services.api.env`:

```yaml
secret:
  SESSION_KEY: op://Production/API/Sessions/Key
files:
  SIGNING_CERT: op://Production/API/TLS/signing.pem
```

Create item `API` with field `Key` in section `Sessions` and UTF-8 attachment `signing.pem` in `TLS`. The latter becomes `/run/secrets/SIGNING_CERT`, mode `0400`. Set `services.api.user` to the application's numeric UID for a non-root reader.

Supply the exported token from a secure store with tracing off. On **fresh** Hosts, pass it only to `edge`:

```sh
basedef manifest check
basedef --host edge host bootstrap --env OP_CONNECT_TOKEN
basedef --host gpu,data host bootstrap
basedef manifest apply
basedef --host edge secrets check
```

Omitting `host` or `token` selects agent variables `OP_CONNECT_HOST` or `OP_CONNECT_TOKEN` respectively. Pass each required name at bootstrap. An explicit token reference accepts only `env://` or an agent-local regular file such as `file:///state/credentials/connect-token`, provisioned separately. The adapter strips trailing CR/LF from the token, not from an attachment.

### Resolve a missing or ambiguous value

`op://Production/API/Key` searches **all** sections, fields and attachments together for the last component. A label and a filename can collide. Add the section or use IDs. Matching within the item ignores ASCII case. Use IDs for names outside ASCII letters, digits, spaces, `-`, `_` and `.`; percent encoding and query options aren't supported. A 26-character alphanumeric vault or item component is treated as an ID. Check token scope, active item state and Connect synchronization. Binary attachments, empty values, NULs and provider responses over 10 MiB fail.

## Rotate without guessing which value is live

1. Keep the old credential accepted during overlap where possible. Update the provider, wait for sync and run `basedef --host edge secrets check`. If the reference changed, apply first. For a new Connect token in the environment, [replace the agent](access-policy.md) with **all** required `--env` names, then check before [revoking the old token](https://www.1password.dev/connect/manage-connect#revoke-a-token).
2. For a changed application value, recreate its consumers. For example, with approved immutable tag `v42`, run `basedef deploy api -P --version v42`. Restart reuses the old environment and mounts. Rollback also resolves current references; restore the source if the new value is wrong.
3. Check `basedef status api` and a real session operation before retiring the old credential. Retained Releases can still hold copies. On Host retirement, remove its verified device from the trusted Deadbolt device or revoke its Connect token, then rotate values it could read. Removing a reference isn't revocation.
