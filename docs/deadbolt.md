# Set up Deadbolt secrets

[Docs](README.md) · [Secret sources](secrets.md) · [API and inference example](multiple-apps.md)

**Run every command below on your laptop.** You don't SSH into a Host to install Deadbolt, start a daemon, run `deadbolt join` or copy a vault. Pair each Host that needs the vault once, not once per container or Deploy.

| Where | What runs there |
| --- | --- |
| Your laptop | `basedef` and the Deadbolt CLI. You create the vault, edit secrets and approve new devices. |
| Each Host that needs the vault | Linux and Docker. The basedef agent starts a separate Deadbolt container and keeps it unlocked for unattended use. No extra public port or system service. |
| Your application | Reads an environment variable or a mounted file. No Deadbolt SDK or login. |
| Deploy-only CI | Requests a Release. It doesn't need Deadbolt, the vault passphrase or your application secrets. |

This example gives `SESSION_KEY` to the `api` Service on `edge`. If `inference` on `gpu` doesn't use Deadbolt, **don't pair `gpu`**. A paired Host is a member of the **whole vault**. Use a dedicated application or environment vault, never your personal password vault.

## Install the CLI on your laptop

Start with [basedef installed](getting-started.md#install-basedef) and a [project Manifest](multiple-apps.md). Use a private terminal in the project root as a Base administrator. Already have the Deadbolt CLI? Skip installation.

```sh
curl -fsSL https://deadbolt.pw/install | DEADBOLT_CHANNEL=dev sh
export PATH="$HOME/.local/bin:$PATH"
deadbolt --version
```

[Deadbolt is currently in alpha](https://github.com/anomalyco/deadbolt/tree/dev#install). The installer above follows its development channel. The Host agent installs its own verified, pinned Linux build. Don't run the installer on the servers.

## Point the API at one secret

In `basedef/basedef.yml`, add this **under `services.api.env`**. Keep the rest of the Manifest, including other Services and any `clear` values. If you already have a `secret` map, add just the `SESSION_KEY` entry.

```yaml
secret:
  SESSION_KEY: deadbolt://prod/Session/credential
```

`prod` is the vault, `Session` is the item title and `credential` is the field. The container gets `SESSION_KEY`. This explicit reference needs no `secrets.provider`, `--env` flag or copy of the value in `basedef/secrets`. Migrating from `secret: [SESSION_KEY]`? Replace that list with the mapping above and [preserve any other keys](secrets.md#select-sources-per-value).

Run `basedef manifest check` now. The [local check](manifest.md#validate-before-deploying) validates the reference syntax, not the value.

## Create the vault and item

Already have `prod` on this device? Skip initialization and run `deadbolt unlock` if locked. For a **new vault**:

```sh
basedef secrets init prod
```

This runs `deadbolt init prod` on your laptop. Save the recovery kit securely, separately from your passphrase.

Create the item once. Run this directly in your terminal and enter the API's existing session key at the hidden prompt. The `-` tells Deadbolt to read the value, not to store a literal dash.

```sh
deadbolt -v prod new api credential=- --name Session
```

Here `api` is Deadbolt's item type. If the item already exists, don't create another with the same name. Never put the value in a command argument, Git or a chat.

## Prepare the Host

Choose one enrollment path from your laptop:

- **Already enrolled:** skip straight to Apply.
- **Docker installed:** verify SSH destinations, then run `basedef host bootstrap`.
- **No Docker:** on a Linux Host with a supported package manager, `basedef --host edge host setup --yes` authorizes [Docker installation and enrollment](hosts.md) over SSH.

Enroll all Hosts for a multi-Host Wire and verify their public pins. Apply the configuration **before** deploying. Don't use `basedef setup api` yet: it would try to deploy before you join the vault.

```sh
basedef manifest apply
basedef --host edge secrets status
```

Expect `Deadbolt running, unpaired` on a fresh Host. Apply starts the companion only where a reference needs it. The agent needs outbound HTTPS to `anoma.ly` for the first download, and Deadbolt needs outbound connectivity for pairing and sync. If the desired vault is already paired, skip to verification.

## Pair the Host

Open two private terminals on your laptop. Keep both in the same project and use the same Manifest selectors on all basedef commands.

**Terminal 1:** Invite a device from the unlocked vault and leave this command running. The `--local` option keeps the optional QR listener on laptop loopback. Use the four-word text code, not the QR code or the suggested `deadbolt join` command.

```sh
deadbolt -v prod devices add \
  --local 127.0.0.1:0
```

**Terminal 2 (Bash):** Run this block, then paste **only the code** at the prompt. The invitation is single-use and expires after five minutes. The wrapper hides input because `pair-host` reads stdin without disabling terminal echo.

```bash
(
  set +x
  IFS= read -rs -p 'Code: ' code || exit 1
  printf '\n' >&2
  basedef --host edge \
    secrets pair-host <<< "$code"
)
```

Enter the code only once. Terminal 1 should confirm the join. `deadbolt -v prod devices` lists `bd-<base>-edge`. For each additional Host that needs the vault, request a **fresh** invitation and change `--host edge` to its Host key. Don't share the laptop passphrase or copy device volumes.

For automation, `basedef --non-interactive --host edge secrets pair-host` accepts the same code through a pipe from a trusted secret source. It rejects a terminal or an empty code instead of prompting. Never put the code in argv or a job log. `secrets init` remains interactive.

## Verify and deploy

```sh
basedef --host edge secrets status
basedef --host edge secrets check
```

Look for `Deadbolt unlocked` with the vault available, then `secret references resolved`. The check reads the installed Host's references without printing their values. If a field isn't available yet, keep the laptop unlocked, run `deadbolt -v prod sync` and check again.

Deploy the API using your normal command. For an image already pushed under tag `api-v42`:

```sh
basedef deploy api -P --version api-v42
basedef status api
```

Substitute your actual tag. If the image includes `sh`, check that the variable is nonempty **without printing it**:

```sh
basedef --host edge service exec api sh -ec 'test -n "$SESSION_KEY" && echo "SESSION_KEY is set"'
```

Test a real application operation too. Once synchronized, the Host reads its own vault copy. The laptop doesn't need to stay online for every Deploy.

## Change a value later

On the unlocked laptop, update the existing field at the hidden prompt, then sync:

```sh
deadbolt -v prod set Session credential=-
deadbolt -v prod sync
basedef --host edge secrets check
```

**The vault syncs; a running container's environment doesn't.** Confirm sync with the intended device, then redeploy `api` using its approved image tag. `service restart` reuses the old environment. No new invitation is needed for a field change. Apply only if the reference or configuration changed. A successful `check` alone can't distinguish the old value from the new one. Verify application access before retiring the old credential.

For pairing failures, infrastructure secrets, missing state volumes or device revocation, see [Deadbolt troubleshooting](secret-providers.md#when-the-first-apply-fails).
