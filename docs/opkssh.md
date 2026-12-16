# Bootstrap SSH with opkssh and Pigeons

[Docs](README.md) · [Host setup](hosts.md) · [CLI reference](commands.md#host-routing-and-logs) · [Host agent permissions](access-policy.md)

Use your Mac or Linux workstation's normal `ssh`, `scp` and Docker CLI without exposing TCP 22. [Pigeons](https://github.com/n0-computer/pigeons) carries SSH over iroh; [opkssh](https://github.com/openpubkey/opkssh) verifies short-lived credentials issued through your own OpenID Connect (OIDC) provider. The basedef CLI embeds and runs the [developer installer](../setup-ssh-dev.sh) and [Ubuntu Host installer](../setup-ssh-host.sh). You don't need to fetch or paste scripts for an existing server.

[Install basedef v0.10.0 or later](getting-started.md#install-basedef) and check `basedef host access --help`. Keep an independent administrative session or provider console throughout the first test.

| Your starting point | What to do |
| --- | --- |
| Existing Ubuntu server, including one reached over Tailscale SSH | [Run `host access`](#existing-server) using the trusted SSH destination in `address`. |
| New Ubuntu VPS with no SSH route | [Generate cloud-init user data](#new-vps-with-cloud-init) and retrieve the public profile from the provider console. |
| Another developer, or an expired login | [Use the verified profile](#developer-login) to configure only this workstation. |

## Set up your provider once

**Access is shared.** Every identity accepted by the issuer for this client can log in as the selected Linux account. Use a dedicated public client and enforce membership at the provider. Do **not** use an unrestricted consumer login provider. Use a non-admin account for shell access unless every member is trusted to administer the whole VPS. Passwordless sudo or Docker access gives the group root-equivalent privileges.

Register a native/public OIDC client for opkssh with authorization code flow, PKCE and these exact localhost callbacks. For example, append this item to the existing `staticClients` list in Dex, keeping your other clients:

```yaml
  - id: opkssh
    name: SSH Access
    public: true
    redirectURIs:
      - http://localhost:3000/login-callback
      - http://localhost:10001/login-callback
      - http://localhost:11110/login-callback
```

Use the **issuer** from discovery, e.g. `https://auth.example.org` or `https://example.org/dex`, not the discovery document URL. Both machines must be able to reach it over trusted HTTPS. Specify `--client-id` if it isn't `opkssh`. Use letters, digits, dots, underscores and hyphens. Never supply a client secret, GitHub token or private key contents to basedef.

With Dex and GitHub, keep the [GitHub connector](https://dexidp.io/docs/connectors/github/) restricted to your private organization. If multiple connectors are configured, restrict the SSH client to the intended connector too (`allowedConnectors: [github]` on supported Dex versions). Verify an outsider is denied. Restart or reload your provider after changing its settings. basedef registers the provider on the developer machine and VPS, **not** in your identity provider's administrative console.

## Existing server

Start with a disposable Ubuntu VPS, systemd, `openssh-server`, a working admin account and verified SSH host keys. macOS and Linux developers and Ubuntu Hosts can use x86-64 or ARM64. The scripts need Bash, curl, tar, OpenSSH and SHA-256 tools. Standard Ubuntu cloud images include the other required utilities (`openssl`, `iproute2`, `util-linux`, coreutils). Keep the provider firewall closed to public SSH on both IPv4 and IPv6. Do not remove Tailscale.

From a new application directory, run `basedef init`. For this test, replace `basedef/basedef.yml` with:

```yaml
base: lab
hosts:
  edge: {address: admin@edge-tailnet}
control: {transport: iroh}
```

Replace `admin@edge-tailnet` with the current, trusted SSH destination. This initial account needs root or non-interactive sudo. It need not be the same account as `--ssh-user`. A Tailscale SSH alias works if the local OpenSSH client can reach it in batch mode with strict host-key checking.

```sh
basedef --host edge host access
```

Enter the issuer and an **existing** Linux account such as `ubuntu`, then approve the access grant. Or pass both explicitly:

```sh
basedef --host edge host access --issuer https://auth.example.org --ssh-user ubuntu
```

basedef installs the pinned developer tools and completes browser login **before** sending the Host installer through the existing SSH connection. The Host generates its own keys. The CLI saves the public result to `basedef/lab.edge.ssh.json`, verifies the new route and account with `id -un`, then installs the SSH alias. No Docker installation, enrollment, Apply or Deploy is performed by `host access`.

If administrator sudo is blocked, the CLI stops. An administrator can run the [Host installer](../setup-ssh-host.sh) directly from a trusted checkout on the VPS:

```sh
sudo bash setup-ssh-host.sh --issuer https://auth.example.org --ssh-user ubuntu
```

Transfer the single JSON result securely to `basedef/lab.edge.ssh.json` and retry `host access`. Do not give basedef a sudo password.

## New VPS with cloud-init

No SSH connection to the VPS is needed for this path. Use a cloud-init capable Ubuntu image with systemd, OpenSSH server and the intended account (often `ubuntu`). Keep inbound SSH blocked at the provider. Omit `address` altogether, **not** `address: local`:

```yaml
base: lab
hosts: {edge: {}}
control: {transport: iroh}
```

1. Generate the exact user data locally:

   ```sh
   basedef --host edge host cloud-init \
     --issuer https://auth.example.org --ssh-user ubuntu
   ```

   The file is `basedef/lab.edge.cloud-init.sh`. Generation does not contact a Host, create a VPS or overwrite an existing file. For automation add `--yes --json`; use the returned `cloud_init.path`.
2. Supply the **whole file**, starting at `#!`, to your provider's cloud-init/user-data field when creating the VPS. Choose shell script, not a YAML fragment. If the provider takes raw user data, don't base64-encode it yourself. [Cloud-init runs it once per instance](https://cloudinit.readthedocs.io/en/latest/explanation/format/user-data-script.html).
3. Get the line beginning `basedef SSH public profile:` from the **authenticated provider console**, or read `/root/basedef-ssh.json` there. Verify the instance, issuer, client and account. This is the one-time trust step, not an SSH password. Never substitute a profile from an untrusted chat, build or pull request.
4. Run `basedef --host edge host access`. Paste the public JSON when asked and complete browser login. For unattended operation, have provisioner automation place just the JSON in `basedef/lab.edge.ssh.json` before running the CLI. No initial SSH connection is attempted when the profile is present.

**Without a CLI on the provisioning machine:** [Download the configurable cloud-init script](../setup-ssh-host.sh). Edit only the three assignments at the top and pass the entire file as user data. Setting `cloud_issuer` opts into the unattended, issuer-wide grant. Example values:

```sh
cloud_issuer='https://auth.example.org'
cloud_client='opkssh'
cloud_user='ubuntu'
```

The service keys are generated on the VPS, never embedded in user data. Don't clone an initialized disk to create another Host. The script doesn't change existing SSH, firewall rules, or Tailscale. It doesn't install Docker or start a deployment.

## Developer login

Use a verified copy of `basedef/<base>.<host>.ssh.json` and a matching Manifest. The profile contains the issuer, client ID, Linux user, Pigeons endpoint and public SSH host key. It contains no login credentials, but anyone with the endpoint ID can attempt authentication. Keep it in a trusted internal channel. Existing projects should ignore `basedef/*.ssh.json` and `basedef/*.cloud-init.sh` in both Git and Docker contexts; new `init` projects include those rules.

```sh
basedef --host edge host access
ssh bd-lab-edge 'id -un'
```

The first command installs or refreshes the local login. With a profile it never runs the Host installer. The second uses stock OpenSSH and should print `ubuntu` for the example. The alias is `bd-<base>-<host>`. Repeat `host access` after the 12-hour credential window. Test a second authorized developer with their own login, then a nonmember. Only disable the old route after a successful connection from outside the tailnet **and** a reboot test. Keep provider console access for recovery.

On the developer machine, tools, provider configurations, temporary SSH keys and pinned profiles live under `~/.ssh/basedef/`. A scoped `Include` in `~/.ssh/config` routes only the selected alias. Existing identities and provider configurations aren't replaced. SSH forwarding of your local agent and password login are disabled for this alias. Normal SSH commands don't automatically refresh expired credentials.

## Unattended access

`--non-interactive`, `--json` and `--jsonl` disable interactive approval and browser login. Pass `--yes` **only** for an approved target. A previous managed login or an existing, unencrypted, matching opkssh key and adjacent `-cert.pub` must be valid. Supply an absolute path with `--identity` to use the latter. Never pass private key contents, copy one developer's key to another or put it in the Manifest.

```sh
basedef --json --host edge host access --yes \
  --issuer https://auth.example.org --ssh-user ubuntu \
  --identity "$HOME/.ssh/opk_dex"
```

Use the same identity path for the same alias. A successful `access` event names the Host, user, alias and profile path. Check the final `ok` and process exit status. stderr is diagnostic, never the JSON protocol. Unattended setup fails instead of falling back to a different route or prompting. `BASEDEF_DEPLOY_TOKEN` and `BASEDEF_GITHUB_AUDIENCE` cannot configure SSH access. A GitHub Actions identity is **not** a human Dex login. Use [Deploy-only CI](control-and-ci.md) separately.

## Enroll Docker when ready

If you want only machine administration, stop here. For a basedef enrollment, either command below can perform the access steps itself. Run **one** on a workstation with the Docker CLI:

```sh
# Fresh Docker installation or preparation, then enrollment
basedef --host edge host setup --opkssh --issuer https://auth.example.org --ssh-user ubuntu

# Existing, accessible Engine: skip Docker installation and group changes
basedef --host edge host bootstrap --opkssh
```

The CLI verifies the private SSH route before using Docker over it. `host setup` needs non-interactive sudo or root on the **destination** account when preparing Docker. Granting Docker access gives **everyone authorized for the SSH client** root-equivalent control over that Engine. `--offline` skips the agent image pull only, not the SSH tool downloads. Neither command applies the Manifest or deploys applications. Review the separate `basedef/<base>.pins.yml` before [Apply](hosts.md#verify-enrollment-before-apply).

The alias is used only for that operation. Set `address: bd-lab-edge` explicitly if you want future Docker admin commands such as `host upgrade` to use it. `control.transport: iroh` and the application Wire remain unchanged.

## Recovery and security boundaries

- **Issuer or login rejected:** check that the issuer matches discovery exactly, the client is public, the callbacks match, and the account is authorized. Never relax issuer validation to fix login. A revoked organization member can retain a credential for up to 12 hours. Removing membership doesn't terminate an existing session or remove other credentials installed by a privileged user.
- **Host key or alias conflict:** stop. Compare the profile through the provider console, including the selected machine, issuer and SSH host key. Do not automatically repin. Preserve the old profile. For an intentional rebuild, use a new Host name or retire the old alias and matching `Include` only after checking the replacement.
- **Connection unavailable:** inspect `sudo systemctl status basedef-sshd basedef-pigeons` and `sudo journalctl -u basedef-sshd -u basedef-pigeons`. Check outbound DNS and HTTPS to your issuer, GitHub Releases and iroh relays. Direct iroh connectivity benefits from outbound UDP. Don't open public ports to address a relay issue.
- **Bootstrap recovery:** the opt-in access layer runs [Pigeons v0.2.6](https://github.com/n0-computer/pigeons/releases/tag/v0.2.6) and a separate, loopback-only instance of the system OpenSSH server on `127.0.0.1:22222`. It uses [opkssh v0.20.0](https://github.com/openpubkey/opkssh/releases/tag/v0.20.0) and a dedicated policy under `/etc/basedef-ssh/opk` mounted as `/etc/opk` in that service. The grant matches both the issuer and `oidc:aud:<client-id>`, not every identity on the Internet. These two systemd units are independent of the containerized basedef agent and existing SSH daemon. The installer checks pinned downloads and won't silently replace an existing policy or keys. Preserve `/etc/basedef-ssh` and `/var/lib/basedef-pigeons` privately. For an emergency stop, first confirm console access, then `sudo systemctl disable --now basedef-pigeons.service basedef-sshd.service` from that console.
