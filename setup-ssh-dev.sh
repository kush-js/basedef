#!/usr/bin/env bash
# basedef developer SSH access. Bash 3.2+, Linux and macOS, amd64 and arm64.
set +x
set -euo pipefail
umask 077
export LC_ALL=C

say() { printf 'basedef SSH: %s\n' "$*" >&2; }
die() { say "$*"; exit 1; }

usage() {
    cat <<'EOF'
Usage: setup-ssh-dev.sh --issuer https://HOST[/PATH] [--client-id ID]
       (--prepare | --ssh-user NAME --alias bd-BASE-HOST --roost HEX --host-key BASE64)
       [--identity /absolute/path/to/key] [--yes] [--non-interactive]

Install pinned opkssh and Pigeons under ~/.ssh/basedef and sign in via browser.
The public OIDC client ID defaults to opkssh. --prepare stops before SSH setup.
For full setup, supply the roost ID and raw Ed25519 host key from the server.
--identity uses an existing opkssh key and its -cert.pub instead of signing in.
--yes approves changes. --non-interactive requires --yes and a current credential.
EOF
}

# These paths enter both OpenSSH configuration and a shell ProxyCommand.
valid_path() {
    local pattern='^/[a-zA-Z0-9_./ +@-]+$'
    [[ $1 =~ $pattern && $1 != */ && $1 != *//* && $1/ != */../* && $1/ != */./* ]]
}

options() {
    issuer='' client_id=opkssh identity='' ssh_user='' alias_name='' roost='' host_key=''
    prepare=no approved=no unattended=no
    local seen=' ' authority host label dns
    while [[ $# -gt 0 ]]; do
        [[ $seen != *" $1 "* ]] || die 'duplicate option; see --help'
        seen="$seen$1 "
        case $1 in
            --help|-h) usage; exit 0 ;;
            --yes) approved=yes ;;
            --non-interactive) unattended=yes ;;
            --prepare) prepare=yes ;;
            --issuer|--client-id|--identity|--ssh-user|--alias|--roost|--host-key)
                [[ $# -ge 2 && -n $2 ]] || die "missing value for $1"
                case $1 in
                    --issuer) issuer=$2 ;;
                    --client-id) client_id=$2 ;;
                    --identity) identity=$2 ;;
                    --ssh-user) ssh_user=$2 ;;
                    --alias) alias_name=$2 ;;
                    --roost) roost=$2 ;;
                    --host-key) host_key=$2 ;;
                esac
                shift ;;
            *) die 'unknown option; see --help' ;;
        esac
        shift
    done
    authority=${issuer#https://}; authority=${authority%%/*}; host=${authority%%:*}
    label='[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?'
    dns="^$label(\\.$label)*$"
    [[ $issuer =~ ^https://[a-z0-9.-]+(:[1-9][0-9]{0,4})?(/[A-Za-z0-9_.~-]+)*$ &&
       $host =~ $dns && ${#host} -le 253 && $issuer/ != */./* && $issuer/ != */../* ]] ||
        die 'expected --issuer https://hostname[:port][/path] with no trailing slash'
    [[ $authority != *:* || ${authority##*:} -le 65535 ]] || die 'invalid issuer port'
    [[ $client_id =~ ^[A-Za-z0-9_.-]+$ ]] || die 'invalid --client-id'
    valid_path "${HOME:-}" || die 'HOME must be a safe absolute path'
    [[ -z $identity ]] || valid_path "$identity" || die '--identity must be a safe absolute key path'
    if [[ $prepare == yes ]]; then
        [[ -z $ssh_user$alias_name$roost$host_key ]] || die '--prepare does not take SSH host options'
    else
        [[ $ssh_user =~ ^[a-z_][a-z0-9_-]*$ ]] || die 'invalid --ssh-user'
        [[ $alias_name =~ ^bd-[a-z0-9]([a-z0-9-]*[a-z0-9])?$ && ${#alias_name} -le 120 ]] ||
            die 'expected --alias bd-BASE-HOST (lowercase letters, digits and hyphens; max 120 characters)'
        [[ $roost =~ ^[a-f0-9]{64}$ ]] || die 'expected a 64-character lowercase hex --roost ID'
        if [[ ! $host_key =~ ^[A-Za-z0-9+/]{68}$ ]] ||
            ! printf 'ssh-ed25519 %s\n' "$host_key" | ssh-keygen -lf - >/dev/null 2>&1; then
            die 'expected the raw base64 Ed25519 public --host-key from the server'
        fi
    fi
    if [[ $approved != yes ]]; then
        [[ $unattended != yes ]] || die '--non-interactive requires --yes to approve changes'
        say "Install opkssh and Pigeons and configure credentials for $issuer ($client_id)?"
        if [[ $prepare != yes ]]; then say "This also pins the SSH host and sets up $ssh_user@$alias_name."; fi
        printf 'Approve these changes? [y/N] ' >&2
        local answer
        IFS= read -r answer </dev/tty || die 'approval requires a terminal or --yes'
        case $answer in y|Y|yes|YES) ;; *) die 'cancelled' ;; esac
    fi
}

# The release archive and its extracted ./pigeons are pinned separately so a
# second run can verify the installed executable without another download.
platform() {
    case $(uname -s) in
        Linux) os=linux; op_os=linux; stat_args=(-c %a) ;;
        Darwin) os=darwin; op_os=osx; stat_args=(-f %Lp) ;;
        *) die 'supported operating systems: Linux and macOS' ;;
    esac
    case $(uname -m) in
        x86_64|amd64) arch=x86_64; op_arch=amd64 ;;
        arm64|aarch64) arch=aarch64; op_arch=arm64 ;;
        *) die 'supported architectures: amd64 and arm64' ;;
    esac
    case $os-$arch in
        linux-x86_64)
            op_sha=1744460367ec1c79f78bde7398737b44556d167957134666107133d6ccadc846
            archive_sha=9165dad4bf2888fd59eb7eac071362eb32b8dc9dea3ad6764612a4c5a91dffce
            pigeons_sha=3e68fef74f6114959e2e2ad71e4ef096604266eb1bbaab7d25b7bdd08b1ef6a2 ;;
        linux-aarch64)
            op_sha=554031d65fd10cf4469de00619811c7526a1f1e9d6e1671496ea3d0d8de43e84
            archive_sha=e8dac70614f37da57fb8011d86292c2a2dfa3e9fae0c2afbbf25d977d14141f0
            pigeons_sha=df3869a180c566e594adeabe8eb976acc7c5f54b6c7101539dafb1f4814772e6 ;;
        darwin-x86_64)
            op_sha=576edfebb0508e8c1bb05dfca9d471c8444635ce4987e07b3d8df788078c97f6
            archive_sha=f8a88bc199dc08fdbb0d05ab5fb3478388df03a8ba120df78eb0a2026a1caa00
            pigeons_sha=06310389ba176dba11049dd74bccb9e87a4962f4cc625f777f8d7a4600ffa817 ;;
        darwin-aarch64)
            op_sha=aa078b3a911bdb81ebeb0e82a0b618ba5e7b1a50a286aee144f4bafe9d34f73d
            archive_sha=ad9557ca8d3725f72897c0d998b6b70983f007cca1099b701061a544a53e7030
            pigeons_sha=ee6636230c942b8db9b3b6d4bdde74042068321dbc3e78649ccd8b0f03bd3dfc ;;
    esac
    if command -v sha256sum >/dev/null; then sha=(sha256sum); else sha=(shasum -a 256); fi
}

secure() {
    local mode
    [[ ! -L $1 && -O $1 ]] || die "refusing symlink or foreign owner: $1"
    mode=$(stat "${stat_args[@]}" "$1") || die "cannot inspect permissions: $1"
    (( (8#$mode & 022) == 0 )) || die "remove group/other write permission from $1 before retrying"
}

ensure_dir() {
    if [[ ! -e $1 && ! -L $1 ]]; then mkdir "$1" || die "cannot create $1"; fi
    [[ -d $1 ]] || die "expected a directory: $1"
    secure "$1"
}

safe_file() {
    if [[ -e $1 || -L $1 ]]; then
        [[ -f $1 ]] || die "expected a regular file: $1"
        secure "$1"
    fi
}

matches_sha() {
    local result
    result=$("${sha[@]}" <"$1") || return 1
    [[ ${result%% *} == "$2" ]]
}

install_tool() {
    local dst=$bin/$1 url=$2 digest=$3
    safe_file "$dst"
    if [[ -e $dst ]]; then
        if [[ ! -x $dst ]] || ! matches_sha "$dst" "$digest"; then
            die "unexpected binary; inspect and move aside $dst before retrying"
        fi
        return
    fi
    say "Downloading and verifying $1..."
    curl -q -fsSL --proto '=https' --proto-redir '=https' -o "$tmp/download" "$url" || die "could not download $1"
    if [[ $1 == pigeons ]]; then
        matches_sha "$tmp/download" "$archive_sha" || die 'Pigeons archive SHA-256 mismatch'
        tar -xzOf "$tmp/download" ./pigeons >"$tmp/pigeons" || die 'cannot extract Pigeons'
    else
        mv "$tmp/download" "$tmp/$1"
    fi
    matches_sha "$tmp/$1" "$digest" || die "$1 executable SHA-256 mismatch"
    chmod 700 "$tmp/$1"
    mv "$tmp/$1" "$dst" || die "cannot install $dst"
}

fingerprint() {
    ssh-keygen -lf "$1" 2>/dev/null | awk '{print $2}'
}

# Never emit inspect output: it includes token claims and may contain secrets.
credential_status() {
    local key=$1 private_fp cert_fp public_fp
    private_fp=$(ssh-keygen -y -P '' -f "$key" 2>/dev/null | fingerprint -) || return 1
    cert_fp=$(fingerprint "$key-cert.pub") || return 1
    [[ -n $private_fp && $private_fp == "$cert_fp" ]] || return 1
    if [[ -e $key.pub ]]; then
        public_fp=$(fingerprint "$key.pub") || return 1
        [[ $public_fp == "$private_fp" ]] || return 1
    fi
    "$opkssh" inspect "$key-cert.pub" 2>/dev/null | awk -v issuer="$issuer" -v client="$client_id" '
        /^Type:/     { if (++t != 1 || $2 != "User" || $3 != "Certificate") exit 1 }
        /^Issuer:/   { if (++i != 1 || NF != 2 || $2 != issuer) exit 1 }
        /^Audience:/ { if (++a != 1 || NF != 2 || ":" $2 != ":" client) exit 1 }
        /^12h:/      { if (++h != 1 || NF != 3 || $2 == "Unknown") exit 1; status=$3 }
        END { if (!t || !i || !a || (status != "valid" && status != "expired")) exit 1; print status }'
}

authenticate() {
    local config=$provider/config.yml status=missing
    safe_file "$config"
    # Seed an empty file rather than letting opkssh populate default providers.
    : >"$tmp/config.yml"
    "$opkssh" client provider add --config-path "$tmp/config.yml" -- basedef "$issuer" "$client_id" >/dev/null 2>&1 ||
        die 'opkssh rejected the public provider; check the issuer and client ID'
    if [[ -e $config ]]; then
        cmp -s "$config" "$tmp/config.yml" || die "provider conflict; inspect $config before retrying"
    else
        mv "$tmp/config.yml" "$config"
    fi
    safe_file "$key"
    safe_file "$key-cert.pub"
    safe_file "$key.pub"
    if [[ -e $key || -e $key-cert.pub ]]; then
        [[ -f $key && -f $key-cert.pub ]] || die "incomplete identity at $key; restore the pair or move it aside"
        status=$(credential_status "$key") || die "refusing mismatched key, certificate, issuer or audience at $key; supply a matching opkssh identity"
    fi
    if [[ -z $identity && $unattended != yes ]]; then
        [[ ! -e $key.pub ]] || die "unexpected public key at $key.pub; move it aside before refreshing"
        say "Opening a browser for $issuer. Complete sign-in there."
        if ! "$opkssh" login basedef --config-path "$config" -i "$tmp/id_opkssh" >/dev/null 2>&1; then
            say 'Login failed. Check the public client and callbacks. If the browser is blocked, run this locally, then retry with --non-interactive --yes:'
            printf '  env -u OPKSSH_PROVIDERS %q login basedef --disable-browser-open --config-path %q -i %q\n' "$opkssh" "$config" "$key" >&2
            exit 1
        fi
        status=$(credential_status "$tmp/id_opkssh") && [[ $status == valid ]] || die 'login did not produce a matching, current opkssh credential'
        mv "$tmp/id_opkssh" "$key"
        mv "$tmp/id_opkssh-cert.pub" "$key-cert.pub"
    elif [[ $status != valid ]]; then
        [[ -z $identity ]] || die "provided identity is $status; renew it with your provider before using --identity"
        say "The opkssh credential is $status (12h policy). Sign in with a browser, then retry:"
        printf '  env -u OPKSSH_PROVIDERS %q login basedef --config-path %q -i %q\n' "$opkssh" "$config" "$key" >&2
        exit 1
    fi
    say 'Verified the opkssh key, issuer, audience and 12h policy.'
}

# IdentityFile and CertificateFile accumulate even after a more specific Host
# block. Compare OpenSSH's effective settings with the isolated profile.
settings() {
    ssh -vG -F "$1" "$alias_name" 2>"$tmp/ssh.log" | awk '
        NR == FNR { wanted[tolower($1)]=1; next }
        $1 in wanted || $1 == "proxyjump"' "$tmp/host/config" -
}

stage_alias() {
    local source candidate
    ensure_dir "$root/hosts"
    profile=$root/hosts/$alias_name
    include="Include \"$profile/config\""
    mkdir "$tmp/host"
    printf '%s.basedef ssh-ed25519 %s\n' "$alias_name" "$host_key" >"$tmp/host/known_hosts"
    cat >"$tmp/host/config" <<EOF
# basedef: $issuer $client_id $host_key
Host $alias_name
    HostName $alias_name
    User $ssh_user
    Port 22
    CanonicalizeHostname no
    ProxyCommand "$bin/pigeons" fly --stdio $roost
    ProxyUseFdpass no
    HostKeyAlias $alias_name.basedef
    HostKeyAlgorithms ssh-ed25519
    UserKnownHostsFile "$profile/known_hosts"
    GlobalKnownHostsFile /dev/null
    KnownHostsCommand none
    StrictHostKeyChecking yes
    CheckHostIP no
    VerifyHostKeyDNS no
    UpdateHostKeys no
    IdentityFile "$key"
    CertificateFile "$key-cert.pub"
    IdentitiesOnly yes
    IdentityAgent none
    AddKeysToAgent no
    ForwardAgent no
    ForwardX11 no
    PreferredAuthentications publickey
    PubkeyAuthentication yes
    PasswordAuthentication no
    KbdInteractiveAuthentication no
    BatchMode yes
    ControlMaster no
    ControlPath none
    ControlPersist no
    PermitLocalCommand no
EOF
    if [[ -e $profile || -L $profile ]]; then
        ensure_dir "$profile"
        safe_file "$profile/config"
        safe_file "$profile/known_hosts"
        if ! cmp -s "$tmp/host/config" "$profile/config" || ! cmp -s "$tmp/host/known_hosts" "$profile/known_hosts"; then
            die "alias, identity or pin conflict at $profile; verify the server handoff or use another alias"
        fi
    fi
    if [[ -f $ssh_config ]]; then
        # A multi-pattern Host line may match a wildcard before the literal alias.
        awk -v name="$alias_name" '
            { sub(/#.*/, ""); gsub(/["=]/, " ") }
            tolower($1) == "host" { for (i=2; i<=NF; i++) if (tolower($i) == name) exit 1 }
        ' "$ssh_config" || die "SSH alias $alias_name already exists; use another alias"
    fi
    if [[ -f $ssh_config ]] && grep -Fqx "$include" "$ssh_config"; then
        [[ -d $profile ]] || die "dangling managed include in $ssh_config; restore the original profile first"
        candidate=$ssh_config
        source=$profile/config
    else
        source=$tmp/host/config
        candidate=$tmp/candidate
        printf 'Include "%s"\n' "$source" >"$candidate"
        printf '%s\n' "$include" >"$tmp/next"
        if [[ -f $ssh_config ]]; then
            cp "$ssh_config" "$tmp/before"
            cat "$tmp/before" >>"$candidate"
            cat "$tmp/before" >>"$tmp/next"
        fi
    fi
    settings "$tmp/host/config" >"$tmp/wanted" || die 'cannot parse the pinned profile; use a current OpenSSH client'
    # -F bypasses system config. Include it after the user file to catch
    # machine-wide identity rules too, without inheriting them for the probe.
    printf 'Include "%s"\n' "$candidate" >"$tmp/combined"
    if [[ -f /etc/ssh/ssh_config ]]; then printf 'Include /etc/ssh/ssh_config\n' >>"$tmp/combined"; fi
    settings "$tmp/combined" >"$tmp/effective" || die "cannot parse SSH configuration; check $ssh_config and system rules"
    # Detect explicit aliases in existing Host blocks, including nested Includes.
    awk -v name="$alias_name" -v source="$source" '
        /Applying options for / && ($NF == name || $NF == substr(name,1,100)) &&
            !index($0, substr(source,1,200) " line ") {exit 1}' "$tmp/ssh.log" ||
        die "SSH alias $alias_name already exists; use another alias"
    cmp -s "$tmp/wanted" "$tmp/effective" ||
        die "conflicting SSH settings for $alias_name; exclude it from other identity and host rules in $ssh_config"
}

connect() {
    local actual deadline=$((SECONDS + 20))
    say "Checking the pinned SSH connection to $alias_name through Pigeons..."
    # A newly started roost can announce its ID before discovery has its address.
    # Never retry authentication failures or host-key mismatches.
    until actual=$(ssh -nT -F "$tmp/host/config" -o ConnectTimeout=30 -o LogLevel=ERROR \
        -o "UserKnownHostsFile=\"$tmp/host/known_hosts\"" "$alias_name" id -un 2>"$tmp/probe.log"); do
        if ((SECONDS >= deadline)) || ! grep -q '^Error: No addressing information available' "$tmp/probe.log"; then
            cat "$tmp/probe.log" >&2
            die 'SSH verification failed; check the roost, host key, opkssh access and account, then retry'
        fi
        sleep 2
    done
    [[ $actual == "$ssh_user" ]] || die 'the SSH server did not confirm the requested Linux account'
    if [[ ! -d $profile ]]; then mv "$tmp/host" "$profile"; fi
    if [[ -f $tmp/next ]]; then
        safe_file "$ssh_config"
        if [[ -e $ssh_config || -e $tmp/before ]]; then
            cmp -s "$tmp/before" "$ssh_config" || die "$ssh_config changed during setup; retry"
        fi
        mv "$tmp/next" "$ssh_config" || die "cannot install the managed include in $ssh_config"
    fi
    say "Verified $ssh_user@$alias_name and installed its SSH profile."
}

main() {
    options "$@"
    platform
    local cmd hash
    for cmd in awk cmp curl grep ssh ssh-keygen stat tar "${sha[0]}"; do
        command -v "$cmd" >/dev/null || die "required command not found: $cmd"
    done
    unset OPKSSH_DEFAULT OPKSSH_PROVIDERS SSH_AUTH_SOCK
    export SSH_ASKPASS_REQUIRE=never
    root=$HOME/.ssh/basedef
    bin=$root/bin
    opkssh=$bin/opkssh
    ssh_config=$HOME/.ssh/config
    hash=$(printf '%s\n%s\n' "$issuer" "$client_id" | "${sha[@]}")
    provider=$root/providers/${hash%% *}
    key=${identity:-$provider/id_opkssh}
    secure "$HOME"
    ensure_dir "$HOME/.ssh"
    safe_file "$ssh_config"
    ensure_dir "$root"
    tmp=$root/.setup
    mkdir "$tmp" 2>/dev/null || die "another setup may be running; if interrupted, inspect and move aside $tmp"
    trap 'rm -rf -- "$tmp"' EXIT
    trap 'exit 1' HUP INT TERM
    ensure_dir "$bin"
    ensure_dir "$root/providers"
    ensure_dir "$provider"
    if [[ -n $identity ]]; then
        [[ -d ${identity%/*} ]] || die 'the --identity directory does not exist; supply an existing opkssh key'
        secure "${identity%/*}"
    fi
    if [[ $prepare != yes ]]; then stage_alias; fi
    install_tool opkssh "https://github.com/openpubkey/opkssh/releases/download/v0.20.0/opkssh-$op_os-$op_arch" "$op_sha"
    install_tool pigeons "https://github.com/n0-computer/pigeons/releases/download/v0.2.6/pigeons-v0.2.6-$os-$arch.tar.gz" "$pigeons_sha"
    authenticate
    if [[ $prepare != yes ]]; then connect; fi
}

# Also safe when invoked as bash -s with the script itself on stdin.
main "$@" </dev/null
