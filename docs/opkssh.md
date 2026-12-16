# Bootstrap SSH with opkssh and Pigeons

[Docs](README.md) · [Host setup](hosts.md) · [CLI reference](commands.md#host-routing-and-logs) · [Host agent permissions](access-policy.md)

Use your Mac or Linux workstation's normal `ssh`, `scp` and Docker CLI without exposing TCP 22. [Pigeons](https://github.com/n0-computer/pigeons) carries SSH over iroh; [opkssh](https://github.com/openpubkey/opkssh) verifies short-lived credentials issued through your own OpenID Connect (OIDC) provider. The basedef CLI embeds and runs the [developer installer](../setup-ssh-dev.sh) and [Linux Host installer](../setup-ssh-host.sh). You don't need to fetch or paste scripts for an existing server.

[Install basedef v0.11.0 or later](getting-started.md#install-basedef) and check `basedef host access --help`. Keep an independent administrative session or provider console throughout the first test.

| Your starting point | What to do |
| --- | --- |
| Existing Linux server, including one reached over Tailscale SSH | [Run `host access`](#existing-server) using the trusted SSH destination in `address`. |
| New Linux VPS with no SSH route | [Generate cloud-init user data](#new-vps-with-cloud-init) and retrieve the public profile from the provider console. |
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

Use a Linux VPS with a working admin account. The installer checks the tools and service manager, not the distribution name. No Docker, Bash, public IP, public SSH port or Tailscale installation is required on the target. Keep the provider firewall closed to public SSH on both IPv4 and IPv6 and retain your recovery route.

| Where | What you need |
| --- | --- |
| Workstation | macOS or Linux, x86-64 or ARM64, Bash, curl, tar, OpenSSH and SHA-256 tools. Generating user data alone also works on Windows. |
| Host | Linux x86-64 or ARM64, `/bin/sh`, an **existing login account**, OpenSSH server and `ssh-keygen`. The pinned binaries determine CPU support. The installer won't install the system SSH server because that can open port 22. |
| Service startup | A running systemd with mount namespaces and `StandardOutput=truncate:`, OpenRC with `supervise-daemon`, runit, s6 (`/etc/s6/service`), dinit or SysV with `start-stop-daemon` and `update-rc.d`. Non-systemd paths use `unshare`, bind mounts and `su-exec` or util-linux `setpriv`. A stripped-down container without a boot manager is not a VPS. |
| Packages | The installer tries to add missing utilities using APK, APT, DNF/YUM, pacman or Zypper. With other managers, preinstall curl, CA certificates, tar, OpenSSL with Ed25519, coreutils (including `base32`), `cmp`, `ss`, `flock`, `getent`, `useradd` and `userdel`. Use a writable OS image and keep outbound downloads available. |

`--ssh-user` must match the image. Examples: `debian`, `rocky`, `alpine`, `ec2-user` or `ubuntu`. Check the image documentation or run `id -un` from the console. There is no default Host username. Use the PAM-enabled OpenSSH build on images that lock cloud-user passwords. On non-PAM systems the account must be eligible for public-key login. Do not enable password login to work around an account restriction.

On SELinux Hosts, `semodule` and `restorecon` label the private port and files. The `basedef_ssh` module also grants the [upstream opkssh permission](https://github.com/openpubkey/opkssh/blob/v0.20.0/opkssh.te) for outbound connections from `sshd_t` to `http_port_t`. This applies to the **whole SSH domain**, not just the private instance. The verifier needs HTTPS to fetch the issuer's signing keys. Use a standard HTTPS port; additional ports may require your administrator's policy. Enforcement stays on. Check audit denials rather than disabling SELinux.

From a new application directory, run `basedef init`. For this test, replace `basedef/basedef.yml` with:

```yaml
base: lab
hosts:
  edge: {address: admin@edge-tailnet}
control: {transport: iroh}
```

Replace `admin@edge-tailnet` with the current, trusted SSH destination. This initial account needs root or non-interactive sudo or doas. It need not be the same account as `--ssh-user`. A Tailscale SSH alias works if the local OpenSSH client can reach it in batch mode with strict host-key checking.

```sh
basedef --host edge host access
```

Enter the issuer and an **existing** Linux account such as `debian`, then approve the access grant. Or pass both explicitly:

```sh
basedef --host edge host access --issuer https://auth.example.org --ssh-user debian
```

basedef installs the pinned developer tools and completes browser login **before** sending the Host installer through the existing SSH connection. The Host generates its own keys. The CLI saves the public result to `basedef/lab.edge.ssh.json`, verifies the new route and account with `id -un`, then installs the SSH alias. No Docker installation, enrollment, Apply or Deploy is performed by `host access`.

If both `sudo -n` and `doas -n` are unavailable, the CLI stops. An administrator can run the [Host installer](../setup-ssh-host.sh) directly from a trusted checkout on the VPS:

```sh
sh setup-ssh-host.sh --issuer https://auth.example.org --ssh-user debian
```

Transfer the single JSON result securely to `basedef/lab.edge.ssh.json` and retry `host access`. Use a trusted route to supply the file. Do not give basedef a sudo or doas password.

## New VPS with cloud-init

No SSH connection to the VPS is needed for this path. Use a cloud-init capable Linux image with the [Host prerequisites](#existing-server) and the intended login account already present by the final stage of first boot. Keep inbound SSH blocked at the provider. Omit `address` altogether, **not** `address: local`:

```yaml
base: lab
hosts: {edge: {}}
control: {transport: iroh}
```

1. Generate the exact user data locally:

   ```sh
   basedef --host edge host cloud-init \
     --issuer https://auth.example.org --ssh-user debian
   ```

   The file is `basedef/lab.edge.cloud-init.sh`. Generation does not contact a Host, create a VPS or overwrite an existing file. For automation add `--yes --json`; use the returned `cloud_init.path`.
2. Supply the **whole file**, starting at `#!`, to your provider's cloud-init/user-data field when creating the VPS. Choose shell script, not a YAML fragment. If the provider takes raw user data, don't base64-encode it yourself. [Cloud-init runs it once per instance](https://cloudinit.readthedocs.io/en/latest/explanation/format/user-data-script.html). If the provider limits user data to 16 KiB, use `gzip -c basedef/lab.edge.cloud-init.sh > user-data.gz` and upload the [gzip data](https://cloudinit.readthedocs.io/en/latest/explanation/format/gzip.html) through its binary user-data option. Do not paste compressed bytes into a text box.
3. Get the line beginning `basedef SSH public profile:` from the **authenticated provider console**, or read `/root/basedef-ssh.json` there. Verify the instance, issuer, client and account. This is the one-time trust step, not an SSH password. Never substitute a profile from an untrusted chat, build or pull request.
4. Run `basedef --host edge host access`. Paste the public JSON when asked and complete browser login. For unattended operation, have provisioner automation place just the JSON in `basedef/lab.edge.ssh.json` before running the CLI. No initial SSH connection is attempted when the profile is present.

**Without a CLI on the provisioning machine:** [Download the configurable cloud-init script](../setup-ssh-host.sh). Edit only the three assignments at the top and pass the entire file as user data. Setting `cloud_issuer` opts into the unattended, issuer-wide grant. Example values:

```sh
cloud_issuer='https://auth.example.org'
cloud_client='opkssh'
cloud_user='debian'
```

The service keys are generated on the VPS, never embedded in user data. Don't clone an initialized disk to create another Host. The script doesn't change existing SSH, firewall rules, or Tailscale. It doesn't install Docker or start a deployment.

## Developer login

Use a verified copy of `basedef/<base>.<host>.ssh.json` and a matching Manifest. The profile contains the issuer, client ID, Linux user, Pigeons endpoint and public SSH host key. It contains no login credentials, but anyone with the endpoint ID can attempt authentication. Keep it in a trusted internal channel. Existing projects should ignore `basedef/*.ssh.json` and `basedef/*.cloud-init.sh` in both Git and Docker contexts; new `init` projects include those rules.

```sh
basedef --host edge host access
ssh bd-lab-edge 'id -un'
```

The first command installs or refreshes the local login. With a profile it never runs the Host installer. The second uses stock OpenSSH and should print `debian` for the example. The alias is `bd-<base>-<host>`. Repeat `host access` after the 12-hour credential window. Test a second authorized developer with their own login, then a nonmember. Only disable the old route after a successful connection from outside the tailnet **and** a reboot test. Keep provider console access for recovery.

On the developer machine, tools, provider configurations, temporary SSH keys and pinned profiles live under `~/.ssh/basedef/`. A scoped `Include` in `~/.ssh/config` routes only the selected alias. Existing identities and provider configurations aren't replaced. SSH forwarding of your local agent and password login are disabled for this alias. Normal SSH commands don't automatically refresh expired credentials.

## Unattended access

`--non-interactive`, `--json` and `--jsonl` disable interactive approval and browser login. Pass `--yes` **only** for an approved target. A previous managed login or an existing, unencrypted, matching opkssh key and adjacent `-cert.pub` must be valid. Supply an absolute path with `--identity` to use the latter. Never pass private key contents, copy one developer's key to another or put it in the Manifest.

```sh
basedef --json --host edge host access --yes \
  --issuer https://auth.example.org --ssh-user debian \
  --identity "$HOME/.ssh/opk_dex"
```

Use the same identity path for the same alias. A successful `access` event names the Host, user, alias and profile path. Check the final `ok` and process exit status. stderr is diagnostic, never the JSON protocol. Unattended setup fails instead of falling back to a different route or prompting. `BASEDEF_DEPLOY_TOKEN` and `BASEDEF_GITHUB_AUDIENCE` cannot configure SSH access. A GitHub Actions identity is **not** a human Dex login. Use [Deploy-only CI](control-and-ci.md) separately.

## Enroll Docker when ready

If you want only machine administration, stop here. For a basedef enrollment, either command below can perform the access steps itself. Run **one** on a workstation with the Docker CLI:

```sh
# Fresh Docker installation or preparation, then enrollment
basedef --host edge host setup --opkssh --issuer https://auth.example.org --ssh-user debian

# Existing, accessible Engine: skip Docker installation and group changes
basedef --host edge host bootstrap --opkssh
```

The CLI verifies the private SSH route before using Docker over it. `host setup` needs root or non-interactive sudo or doas on the **destination** account when preparing Docker. Granting Docker access gives **everyone authorized for the SSH client** root-equivalent control over that Engine. `--offline` skips the agent image pull only, not the SSH tool downloads. Neither command applies the Manifest or deploys applications. Review the separate `basedef/<base>.pins.yml` before [Apply](hosts.md#verify-enrollment-before-apply).

The alias is used only for that operation. Set `address: bd-lab-edge` explicitly if you want future Docker admin commands such as `host upgrade` to use it. `control.transport: iroh` and the application Wire remain unchanged.

## Recovery and security boundaries

- **Issuer or login rejected:** check that the issuer matches discovery exactly, the client is public, the callbacks match, and the account is authorized. Never relax issuer validation to fix login. A revoked organization member can retain a credential for up to 12 hours. Removing membership doesn't terminate an existing session or remove other credentials installed by a privileged user.
- **Host key or alias conflict:** stop. Compare the profile through the provider console, including the selected machine, issuer and SSH host key. Do not automatically repin. Preserve the old profile. For an intentional rebuild, use a new Host name or retire the old alias and matching `Include` only after checking the replacement.
- **Connection unavailable:** inspect `sudo systemctl status basedef-sshd basedef-pigeons` and `sudo journalctl -u basedef-sshd -u basedef-pigeons` on systemd. On OpenRC, run `doas rc-service basedef-sshd status` and `doas rc-service basedef-pigeons status`. For other managers use their native status and logs for these same service names. Check outbound DNS and HTTPS to your issuer, GitHub Releases and iroh relays. Direct iroh connectivity benefits from outbound UDP. Don't open public ports to address a relay issue.
- **Bootstrap recovery:** the opt-in access layer runs [Pigeons v0.2.6](https://github.com/n0-computer/pigeons/releases/tag/v0.2.6) and a separate, loopback-only instance of the system OpenSSH server on `127.0.0.1:22222`. It uses [opkssh v0.20.0](https://github.com/openpubkey/opkssh/releases/tag/v0.20.0) and a dedicated policy under `/etc/basedef-ssh/opk` mounted as `/etc/opk` in that service. The grant matches both the issuer and `oidc:aud:<client-id>`, not every identity on the Internet. These two Host services are independent of the containerized basedef agent and existing SSH daemon. The installer checks pinned downloads and won't silently replace an existing policy or keys. Preserve `/etc/basedef-ssh` and `/var/lib/basedef-pigeons` privately. For an emergency stop, first confirm console access, then stop and disable Pigeons and the private listener. On systemd run `sudo systemctl disable --now basedef-pigeons.service basedef-sshd.service`. On OpenRC run `doas rc-service NAME stop` and `doas rc-update del NAME default` for `basedef-pigeons` first and then `basedef-sshd`. Leave the system SSH daemon alone.
