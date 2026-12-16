#!/usr/bin/env bash
# Ubuntu Host installer. For cloud-init, fill in these three fields and use
# this entire file as user data. NEVER put credentials or a client secret here.
# EVERY identity accepted for this client can log in as the selected account.
cloud_issuer=''
cloud_client='opkssh'
cloud_user='ubuntu'

set -euo pipefail
export PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C
umask 077

die() { printf 'basedef SSH: %s\n' "$*" >&2; exit 1; }
need() { command -v "$1" >/dev/null || die "install the required command '$1' and retry"; }

first_boot=0
if [[ -n $cloud_issuer && $# == 0 ]]; then
    first_boot=1
    set -- --issuer "$cloud_issuer" --client-id "$cloud_client" --ssh-user "$cloud_user" --yes --non-interactive
fi

issuer='' client_id='' ssh_user='' yes=0 unattended=0
while (($#)); do
    case $1 in
        --issuer|--client-id|--ssh-user)
            [[ -n ${2:-} && $2 != --* ]] || die "$1 needs a value"
            case $1 in
                --issuer)    [[ -z $issuer ]] || die 'duplicate --issuer'; issuer=$2 ;;
                --client-id) [[ -z $client_id ]] || die 'duplicate --client-id'; client_id=$2 ;;
                --ssh-user)  [[ -z $ssh_user ]] || die 'duplicate --ssh-user'; ssh_user=$2 ;;
            esac
            shift ;;
        --yes) yes=1 ;;
        --non-interactive) unattended=1 ;;
        -h|--help)
            cat >&2 <<'HELP'
Usage: bash setup-ssh-host.sh --issuer URL [--client-id opkssh] --ssh-user NAME [--yes] [--non-interactive]
Allow everyone admitted by this OIDC issuer for this public client to SSH as NAME
via Pigeons. Restrict membership at the issuer first. Requires Ubuntu with systemd,
openssh-server and root or sudo. On success stdout is the public JSON profile.
HELP
            exit 0 ;;
        *) die 'unknown option; use --help for usage' ;;
    esac
    shift
done
client_id=${client_id:-opkssh}
label='[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?'
url="^https://($label(\\.$label)*)(:([1-9][0-9]{0,4}))?(/[A-Za-z0-9._~-]+)*$"
[[ $issuer =~ $url && ${#BASH_REMATCH[1]} -le 253 && ${BASH_REMATCH[6]:-0} -le 65535 &&
   $issuer/ != */./* && $issuer/ != */../* ]] ||
    die '--issuer must be https://hostname[:port][/path] without a trailing slash, query or fragment'
[[ $client_id =~ ^[A-Za-z0-9_.-]+$ ]] || die 'invalid --client-id; use letters, digits, dot, underscore or hyphen'
[[ $ssh_user =~ ^[a-z_][a-z0-9_-]*$ ]] || die 'provide --ssh-user with an existing Linux account name'
if [[ $(uname -s) != Linux || ! -r /etc/os-release ]] || ! grep -Eq '^ID="?ubuntu"?$' /etc/os-release; then
    die 'the Host installer requires Ubuntu Linux'
fi
case $(uname -m) in
    x86_64)
        arch=amd64
        opk_sha=1744460367ec1c79f78bde7398737b44556d167957134666107133d6ccadc846
        pigeons_sha=9165dad4bf2888fd59eb7eac071362eb32b8dc9dea3ad6764612a4c5a91dffce ;;
    aarch64)
        arch=arm64
        opk_sha=554031d65fd10cf4469de00619811c7526a1f1e9d6e1671496ea3d0d8de43e84
        pigeons_sha=e8dac70614f37da57fb8011d86292c2a2dfa3e9fae0c2afbbf25d977d14141f0 ;;
    *) die 'supported Host architectures: amd64, arm64' ;;
esac
[[ -x /usr/sbin/sshd && -x /usr/bin/ssh-keygen ]] ||
    die 'preinstall openssh-server with your existing network controls in place, then retry. Automatic installation could open port 22.'
[[ -d /run/systemd/system ]] || die 'boot Ubuntu with systemd before running setup'
for cmd in systemctl getent useradd userdel ss flock cmp sha256sum; do need "$cmd"; done
account=$(getent passwd "$ssh_user") || die "no existing Linux account named $ssh_user"
IFS=: read -r name _ uid _ _ home shell <<<"$account"
[[ $name == "$ssh_user" && ( $uid != 0 || $name == root ) && -x $shell && $shell != */nologin && $shell != */false ]] ||
    die 'choose a login account; UID 0 requires explicit --ssh-user root'
[[ $home =~ ^(/[A-Za-z0-9_.-]+)+$ && -d $home && $(realpath -e "$home") == "$home" ]] ||
    die 'the login account needs a canonical home directory without special characters'

if ((!yes)); then
    [[ $unattended == 0 && -t 2 ]] || die 'review the issuer, client and account, then pass --yes to authorize access'
    printf 'Allow EVERY identity accepted by %s for audience %s to SSH as %s via Pigeons (12h certificates)? [y/N] ' \
        "$issuer" "$client_id" "$ssh_user" >&2
    read -r consent </dev/tty && [[ $consent =~ ^([Yy]|[Yy][Ee][Ss])$ ]] || die 'access not authorized'
fi
if ((EUID)); then
    script=${BASH_SOURCE[0]:-}
    if [[ ! -f $script ]] || ! command -v sudo >/dev/null; then
        die 'run this Host installer as root with the same options'
    fi
    sudo_opts=() extra=()
    if ((unattended)) || [[ ! -t 0 ]]; then sudo_opts=(-n); extra=(--non-interactive); fi
    sudo "${sudo_opts[@]}" -- /bin/bash -- "$script" --issuer "$issuer" --client-id "$client_id" \
        --ssh-user "$ssh_user" --yes "${extra[@]}" || die 'if sudo is blocked, rerun the Host installer as root with the same options'
    exit 0
fi
# Reserve stdout for the machine-readable handoff, including under bash -s.
exec 3>&1 >&2
etc=/etc/basedef-ssh
bin=/usr/local/lib/basedef-ssh
verify=basedef-opkssh
roost_user=basedef-pigeons
state=/var/lib/basedef-pigeons
key=$state/.ssh/pigeons_ed25519
host=$etc/ssh_host_ed25519_key
ready=/run/basedef-pigeons.id
units=/etc/systemd/system
sshd=basedef-sshd.service
pigeons=basedef-pigeons.service
ctl() { systemctl --no-ask-password --no-pager "$@"; }
drift() { die "unexpected or missing $1; restore the original basedef files and keys or resolve the collision before retrying"; }
absent() { [[ ! -e $1 && ! -L $1 ]] || drift "$1"; }
file() { [[ -f $1 && ! -L $1 && $(stat -c '%u:%G:%a:%h' "$1") == "0:${3:-root}:$2:1" ]] || drift "$1"; }
dir() { [[ -d $1 && ! -L $1 && $(stat -c '%u:%G:%a' "$1") == "0:${3:-root}:$2" ]] || drift "$1"; }

[[ ! -L /etc/opk && ( ! -e /etc/opk || -d /etc/opk ) ]] || drift /etc/opk
for path in /usr/local /usr/local/lib "$units" /var/lib; do
    [[ -d $path && ! -L $path && $(stat -c %u "$path") == 0 ]] || drift "$path"
    (( (8#$(stat -c %a "$path") & 022) == 0 )) || drift "$path"
done
exec 9>>/run/basedef-ssh.lock
flock -n 9 || die 'another Host setup is in progress'
fresh=0
if [[ ! -e $etc ]]; then
    fresh=1
    for cmd in curl tar openssl base32; do need "$cmd"; done
    for path in "$etc" "$bin" "$state" "$ready"; do absent "$path"; done
    for unit in "$sshd" "$pigeons"; do
        absent "$units/$unit"
        absent "$units/multi-user.target.wants/$unit"
        [[ $(ctl show -p LoadState --value "$unit") == not-found ]] || drift "$unit"
    done
    for user in "$verify" "$roost_user"; do
        if getent passwd "$user" >/dev/null || getent group "$user" >/dev/null; then drift "account or group $user"; fi
    done
else
    dir "$etc" 755; dir "$bin" 755; dir "$etc/opk" 750 "$verify"
    dir "$state" 750 "$roost_user"; dir "$state/.ssh" 750 "$roost_user"
    for user in "$verify" "$roost_user"; do
        user_home=/nonexistent
        if [[ $user == "$roost_user" ]]; then user_home=$state; fi
        [[ $(id -u "$user") != 0 && $(id -Gn "$user") == "$user" &&
           $(getent passwd "$user") == *":$user_home:/usr/sbin/nologin" ]] || drift "service account $user"
    done
    file "$bin/opkssh" 755; file "$bin/pigeons" 755; file "$host" 600
    file "$key" 640 "$roost_user"; file "$key.pub" 640 "$roost_user"; file "$etc/pins" 600
    [[ ! -L $ready && ( ! -e $ready || -f $ready ) ]] || drift "$ready"
    shopt -s nullglob dotglob
    policies=("$etc/opk/"*)
    ((${#policies[@]} == 2)) || drift "$etc/opk policies"
fi
listeners() { ss -H -ltnp 'sport = :22222'; }
check_listener() {
    local pid sockets
    pid=$(ctl show -p MainPID --value "$sshd")
    sockets=$(listeners)
    [[ $pid != 0 && $sockets != *$'\n'* && $sockets == *' 127.0.0.1:22222 '* && $sockets == *"pid=$pid,"* ]] ||
        die 'expected only basedef-sshd listening on 127.0.0.1:22222; check the unit and port ownership'
}
if ctl is-active --quiet "$sshd"; then check_listener; else
    sockets=$(listeners)
    [[ -z $sockets ]] || die 'TCP port 22222 is already occupied; resolve the conflict before retrying'
fi

work=$(mktemp -d /run/basedef-ssh.XXXXXXXX)
created=() users=() started=() enabling=()
cleanup() {
    local rc=$? user
    set +e
    if ((rc)); then
        if ((${#started[@]})); then ctl stop "${started[@]}"; fi
        if ((${#enabling[@]})); then ctl disable "${enabling[@]}"; fi
        if ((${#created[@]})); then rm -rf -- "${created[@]}"; fi
        for user in "${users[@]}"; do userdel "$user"; done
        printf 'Setup failed. Keep existing access; inspect journalctl -u %s -u %s and retry with the same options.\n' "$sshd" "$pigeons"
    fi
    rm -rf -- "$work"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

# No Include of the system sshd configuration. The verifier gets no sudo on
# PATH (opkssh otherwise falls back to sudo readhome) and no home policy.
permit_root=no
if [[ $ssh_user == root ]]; then permit_root=prohibit-password; fi
cat >"$work/sshd_config" <<EOF
AddressFamily inet
ListenAddress 127.0.0.1
Port 22222
PidFile none
HostKey $host
LogLevel INFO
# Approved account UID: $uid
AllowUsers $ssh_user
PermitRootLogin $permit_root
UsePAM yes
AuthenticationMethods publickey
PubkeyAuthentication yes
PasswordAuthentication no
KbdInteractiveAuthentication no
ChallengeResponseAuthentication no
HostbasedAuthentication no
GSSAPIAuthentication no
AuthorizedKeysFile none
AuthorizedKeysCommand /usr/bin/env -i PATH=/dev/null $bin/opkssh verify %u %k %t
AuthorizedKeysCommandUser $verify
Subsystem sftp internal-sftp
EOF
printf '%s %s 12h\n' "$issuer" "$client_id" >"$work/providers"
printf '%s oidc:aud:%s %s\n' "$ssh_user" "$client_id" "$issuer" >"$work/auth_id"
cat >"$work/$sshd" <<EOF
[Unit]
Description=basedef OIDC-only SSH listener
After=network.target

[Service]
Type=notify
BindReadOnlyPaths=$etc/opk:/etc/opk
InaccessiblePaths=-$home/.opk/auth_id -/var/log/opkssh.log
ExecStartPre=/usr/bin/test /etc/opk -ef $etc/opk
ExecStartPre=/usr/bin/mkdir -p -m 0755 /run/sshd
ExecStartPre=/usr/sbin/sshd -t -f $etc/sshd_config
ExecStart=/usr/sbin/sshd -D -e -f $etc/sshd_config
Restart=on-failure
RestartSec=3

[Install]
WantedBy=multi-user.target
EOF
cat >"$work/$pigeons" <<EOF
[Unit]
Description=basedef Pigeons roost
BindsTo=$sshd
PartOf=$sshd
After=$sshd network-online.target
Wants=network-online.target

[Service]
Type=exec
User=$roost_user
Environment=HOME=$state
UMask=0077
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
NoNewPrivileges=yes
InaccessiblePaths=-/etc/pigeons
StandardOutput=truncate:$ready
StandardError=journal
ExecStart=$bin/pigeons roost --ssh-port 22222
KillSignal=SIGINT
Restart=on-failure
RestartSec=3

[Install]
WantedBy=multi-user.target $sshd
EOF

download() {
    curl -q -fsSL --proto '=https' --proto-redir '=https' --connect-timeout 15 --max-time 180 -o "$2" "$1" || die "could not download $1"
    printf '%s  %s\n' "$3" "$2" | sha256sum --check --status || die "SHA-256 mismatch for $1"
}
# Pigeons v0.2.6 stores the raw Ed25519 seed and public key in z-base-32.
# Generate once, before service startup. A read-only home prevents Pigeons
# from silently replacing either half if the other goes missing on reboot.
z32() { base32 -w0 | tr 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567' 'ybndrfg8ejkmcpqxot1uwisza345h769' | tr -d '='; }
if ((fresh)); then
    printf 'Installing isolated opkssh v0.20.0 and Pigeons v0.2.6 for %s...\n' "$ssh_user"
    download "https://github.com/openpubkey/opkssh/releases/download/v0.20.0/opkssh-linux-$arch" "$work/opkssh" "$opk_sha"
    download "https://github.com/n0-computer/pigeons/releases/download/v0.2.6/pigeons-v0.2.6-linux-$(uname -m).tar.gz" "$work/roost.tgz" "$pigeons_sha"
    tar -xzOf "$work/roost.tgz" ./pigeons >"$work/pigeons"
    ssh-keygen -q -t ed25519 -C basedef -N '' -f "$work/host"
    openssl genpkey -algorithm ED25519 -out "$work/seed.pem"
    openssl pkey -in "$work/seed.pem" -outform DER | tail -c 32 | z32 >"$work/secret"
    openssl pkey -in "$work/seed.pem" -pubout -outform DER | tail -c 32 >"$work/public"
    z32 <"$work/public" >"$work/public.z32"
    od -An -v -tx1 "$work/public" | tr -d '[:space:]' >"$work/id"

    for path in "$etc" "$bin" "$state"; do mkdir "$path"; created+=("$path"); done
    useradd --system --user-group --no-create-home --home-dir /nonexistent --shell /usr/sbin/nologin "$verify"
    users+=("$verify")
    useradd --system --user-group --no-create-home --home-dir "$state" --shell /usr/sbin/nologin "$roost_user"
    users+=("$roost_user")
    chmod 755 "$etc" "$bin"
    install -d -m 750 -g "$verify" "$etc/opk"
    install -d -m 750 -g "$roost_user" "$state" "$state/.ssh"
    install -m 755 "$work/opkssh" "$work/pigeons" "$bin/"
    install -m 600 "$work/host" "$host"
    install -m 640 -g "$roost_user" "$work/secret" "$key"
    install -m 640 -g "$roost_user" "$work/public.z32" "$key.pub"
    install -m 644 "$work/id" "$etc/roost"
    install -m 640 -g "$verify" "$work/providers" "$work/auth_id" "$etc/opk/"
    install -m 644 "$work/sshd_config" "$etc/"
    for unit in "$sshd" "$pigeons"; do
        install -m 644 "$work/$unit" "$units/$unit"
        created+=("$units/$unit")
    done
else
    for path in "$etc/opk/providers" "$etc/opk/auth_id" "$etc/sshd_config" "$units/$sshd" "$units/$pigeons"; do
        if [[ $path == "$etc/opk/"* ]]; then file "$path" 640 "$verify"; else file "$path" 644; fi
        cmp -s "$work/${path##*/}" "$path" || drift "$path or requested access policy"
    done
    file "$etc/roost" 644
fi
sha256sum "$bin/opkssh" "$bin/pigeons" "$host" "$key" "$key.pub" "$etc/roost" >"$work/pins"
if ((fresh)); then
    install -m 600 "$work/pins" "$etc/pins"
    # Preserve the complete installation and identity on a startup failure.
    created=() users=()
    ctl daemon-reload
else
    cmp -s "$work/pins" "$etc/pins" || drift 'binary or key material'
fi
roost=$(<"$etc/roost")
public=$(ssh-keygen -y -P '' -f "$host") || drift "$host"
read -r type host_key _ <<<"$public"
[[ $roost =~ ^[0-9a-f]{64}$ && $type == ssh-ed25519 && $host_key =~ ^[A-Za-z0-9+/]{68}$ ]] || drift 'Host identity'
for unit in "$sshd" "$pigeons"; do
    [[ $(ctl show -p FragmentPath --value "$unit") == "$units/$unit" && -z $(ctl show -p DropInPaths --value "$unit") ]] || drift "$unit overrides"
done
for unit in "$sshd" "$pigeons"; do
    if ! ctl is-active --quiet "$unit"; then
        started+=("$unit")
        ctl start "$unit"
    fi
    if [[ $unit == "$sshd" ]]; then check_listener; fi
done
for ((i=0; i<100; i++)); do
    if [[ -s $ready ]]; then break; fi
    sleep 0.1
done
[[ -s $ready && $(<"$ready") == "roost is running! id: $roost" ]] || die 'Pigeons did not announce the pinned roost ID'
for unit in "$sshd" "$pigeons"; do
    ctl is-active --quiet "$unit" || die "$unit did not stay running"
    if ! ctl is-enabled --quiet "$unit"; then enabling+=("$unit"); fi
done
if ((${#enabling[@]})); then ctl enable "${enabling[@]}"; fi
printf -v profile '{"issuer":"%s","client_id":"%s","user":"%s","roost":"%s","host_key":"%s"}' \
    "$issuer" "$client_id" "$ssh_user" "$roost" "$host_key"
if ((first_boot)); then
    printf '%s\n' "$profile" > /root/basedef-ssh.json
    printf 'basedef SSH public profile: %s\n' "$profile" > /dev/console
else
    printf '%s\n' "$profile" >&3
fi
