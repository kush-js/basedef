#!/bin/sh
# Linux Host installer. For cloud-init, set these three fields and submit the
# whole file as user data. Never include an OAuth secret or private key.
# EVERY identity admitted by this client gets the selected Linux account.
cloud_issuer=''
cloud_client='opkssh'
cloud_user=''

set -eu
export PATH=/usr/sbin:/usr/bin:/sbin:/bin:/usr/local/sbin:/usr/local/bin LC_ALL=C
umask 077

die() { printf 'basedef SSH: %s\n' "$*" >&2; exit 1; }
has() { command -v "$1" >/dev/null 2>&1; }
need() { has "$1" || die "install the required command '$1' and retry"; }

first_boot=0
if [ -n "$cloud_issuer" ] && [ "$#" -eq 0 ]; then
    first_boot=1
    set -- --issuer "$cloud_issuer" --client-id "$cloud_client" --ssh-user "$cloud_user" --yes --non-interactive
fi
issuer='' client_id='' ssh_user='' yes=0 unattended=0
while [ "$#" -gt 0 ]; do
    case $1 in
        --issuer|--client-id|--ssh-user)
            [ -n "${2:-}" ] || die "$1 needs a value"
            case $1 in
                --issuer)    [ -z "$issuer" ] || die 'duplicate --issuer'; issuer=$2 ;;
                --client-id) [ -z "$client_id" ] || die 'duplicate --client-id'; client_id=$2 ;;
                --ssh-user)  [ -z "$ssh_user" ] || die 'duplicate --ssh-user'; ssh_user=$2 ;;
            esac
            shift ;;
        --yes) yes=1 ;;
        --non-interactive) unattended=1 ;;
        -h|--help)
            cat >&2 <<'HELP'
Usage: sh setup-ssh-host.sh --issuer URL [--client-id opkssh] --ssh-user NAME [--yes] [--non-interactive]
Allow everyone admitted by this OIDC issuer for this public client to SSH as NAME
via Pigeons. Restrict membership at the issuer first. Requires Linux, OpenSSH
server, a service manager and root, sudo or doas. Outputs a public JSON profile.
HELP
            exit 0 ;;
        *) die 'unknown option; use --help for usage' ;;
    esac
    shift
done
client_id=${client_id:-opkssh}
case $issuer in
    https://*) authority=${issuer#https://}; authority=${authority%%/*} ;;
    *) die '--issuer must be an HTTPS URL' ;;
esac
case $issuer/ in *[!A-Za-z0-9:./_~-]*|*/./*|*/../*) die 'invalid --issuer' ;; esac
label='[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?'
printf '%s\n' "$issuer" | grep -Eq "^https://$label(\\.$label)*(:[1-9][0-9]{0,4})?(/[A-Za-z0-9._~-]+)*$" || die 'invalid --issuer'
hostname=${authority%%:*}
[ "${#hostname}" -le 253 ] || die 'invalid issuer hostname'
if [ "$authority" != "$hostname" ]; then [ "${authority##*:}" -le 65535 ] || die 'invalid issuer port'; fi
case $client_id in -*|*[!A-Za-z0-9_.-]*) die 'invalid --client-id' ;; esac
case $ssh_user in ''|[!a-z_]*|*[!a-z0-9_-]*) die 'provide --ssh-user with an existing Linux account name' ;; esac
[ "$(uname -s)" = Linux ] || die 'the Host installer requires Linux'
case $(uname -m) in
    x86_64|amd64)
        arch=amd64 machine=x86_64
        opk_sha=1744460367ec1c79f78bde7398737b44556d167957134666107133d6ccadc846
        pigeons_sha=9165dad4bf2888fd59eb7eac071362eb32b8dc9dea3ad6764612a4c5a91dffce ;;
    aarch64|arm64)
        arch=arm64 machine=aarch64
        opk_sha=554031d65fd10cf4469de00619811c7526a1f1e9d6e1671496ea3d0d8de43e84
        pigeons_sha=e8dac70614f37da57fb8011d86292c2a2dfa3e9fae0c2afbbf25d977d14141f0 ;;
    *) die 'the pinned opkssh and Pigeons releases require amd64 or arm64' ;;
esac
sshd_bin=$(command -v sshd) || die 'preinstall OpenSSH server with your firewall in place; package installation may expose port 22'
need ssh-keygen
if [ -d /run/systemd/system ] && has systemctl; then
    manager=systemd; units=/etc/systemd/system
elif [ -d /run/openrc ] && has rc-service && has rc-update; then
    manager=openrc; units=/etc/init.d; need openrc-run; need supervise-daemon
elif has dinitctl && [ -d /etc/dinit.d ]; then
    manager=dinit; units=/etc/dinit.d
elif has sv && [ -d /etc/sv ] && [ -d /var/service ]; then
    manager=runit; units=/etc/sv; scan=/var/service
elif has sv && [ -d /etc/runit/sv ] && [ -d /run/runit/service ]; then
    manager=runit; units=/etc/runit/sv; scan=/run/runit/service
elif has sv && [ -d /etc/sv ] && [ -d /etc/service ]; then
    manager=runit; units=/etc/sv; scan=/etc/service
elif has s6-svc && [ -d /etc/s6/service ]; then
    manager=s6; units=/etc/s6; scan=/etc/s6/service
elif [ -d /etc/init.d ] && has start-stop-daemon && has update-rc.d; then
    manager=sysv; units=/etc/init.d
else
    die 'no supported boot supervisor detected (systemd, OpenRC, runit, s6, dinit or SysV with update-rc.d)'
fi

if [ "$yes" = 0 ]; then
    [ "$unattended" = 0 ] && [ -t 2 ] || die 'review the issuer, client and account, then pass --yes to authorize access'
    if [ -e /sys/fs/selinux/enforce ]; then
        printf 'The SELinux policy permits sshd_t to connect to HTTP ports for issuer verification.\n' >&2
    fi
    printf 'Install missing tools and services with %s; allow EVERY identity accepted by %s for %s to SSH as %s? [y/N] ' \
        "$manager" "$issuer" "$client_id" "$ssh_user" >&2
    read -r consent </dev/tty || die 'access not authorized'
    case $consent in y|Y|yes|YES) ;; *) die 'access not authorized' ;; esac
fi
if [ "$(id -u)" != 0 ]; then
    [ -f "$0" ] || die 'run this Host installer as root with the same options'
    if has sudo; then elevate=sudo; elif has doas; then elevate=doas; else die 'run the installer as root'; fi
    set -- --issuer "$issuer" --client-id "$client_id" --ssh-user "$ssh_user" --yes
    if [ "$unattended" = 1 ] || [ ! -t 0 ]; then exec "$elevate" -n sh "$0" "$@" --non-interactive; fi
    exec "$elevate" sh "$0" "$@"
fi
# Keep package managers and service tools off the script stream (sh -s).
{
exec 3>&1 >&2
# Keep package management separate from the SSH daemon. Never install or
# reconfigure the system sshd; only add missing utilities from enabled repos.
packages=''
missing() { if ! has "$1"; then packages="$packages $2"; fi; }
if has apk; then
    missing ss iproute2-ss; missing useradd shadow; missing base32 coreutils
    missing getent musl-utils; missing flock util-linux; missing su-exec su-exec
    if [ ! -r /etc/ssl/certs/ca-certificates.crt ]; then packages="$packages ca-certificates"; fi
elif has apt-get; then
    missing ss iproute2; missing useradd passwd; missing base32 coreutils; missing flock util-linux; missing cmp diffutils
elif has dnf || has yum; then
    missing ss iproute; missing useradd shadow-utils; missing base32 coreutils; missing flock util-linux; missing cmp diffutils
    if [ -e /sys/fs/selinux/enforce ]; then missing semodule policycoreutils; fi
elif has pacman || has zypper; then
    missing ss iproute2; missing useradd shadow; missing base32 coreutils; missing flock util-linux; missing cmp diffutils
fi
missing curl curl; missing openssl openssl; missing tar tar
if [ -n "$packages" ]; then
    # All names come from the fixed list above, never from a caller.
    # shellcheck disable=SC2086
    set -- $packages
    if has apk; then apk add --no-cache "$@"
    elif has apt-get; then apt-get update; DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends --no-remove "$@"
    elif has dnf; then dnf -y install "$@"
    elif has yum; then yum -y install "$@"
    elif has pacman; then pacman -S --needed --noconfirm "$@"
    elif has zypper; then zypper --non-interactive install --no-recommends "$@"
    fi
fi
for cmd in getent useradd userdel ss flock cmp stat sha256sum openssl base32 curl tar install realpath; do need "$cmd"; done
nologin=$(command -v nologin || command -v false)
[ -x "$nologin" ] || nologin=/bin/false
[ -x "$nologin" ] || die 'install nologin for the service accounts'
account=$(getent passwd "$ssh_user") || die "no existing Linux account named $ssh_user"
IFS=: read -r name _ uid _ _ home shell <<EOF
$account
EOF
[ "$name" = "$ssh_user" ] && [ -x "$shell" ] || die 'choose an existing login account'
case $shell in */nologin|*/false) die 'choose an account with a login shell' ;; esac
if [ "$uid" = 0 ] && [ "$name" != root ]; then die 'UID 0 requires explicit --ssh-user root'; fi
case $home in *[!A-Za-z0-9_./-]*|/) die 'invalid home directory' ;; esac
[ -d "$home" ] && [ "$(realpath "$home")" = "$home" ] || die 'account needs a canonical home directory'

etc=/etc/basedef-ssh
bin=/usr/local/lib/basedef-ssh
verify=basedef-opkssh
roost_user=basedef-pigeons
state=/var/lib/basedef-pigeons
key=$state/.ssh/pigeons_ed25519
host=$etc/ssh_host_ed25519_key
ready=/run/basedef-pigeons.id
sshd=basedef-sshd
pigeons=basedef-pigeons
services="$sshd $pigeons"
drift() { die "unexpected or missing $1; restore original files and keys or resolve the collision before retrying"; }
absent() { [ ! -e "$1" ] && [ ! -L "$1" ] || drift "$1"; }
file() { [ -f "$1" ] && [ ! -L "$1" ] && [ "$(stat -c '%u:%G:%a:%h' "$1")" = "0:${3:-root}:$2:1" ] || drift "$1"; }
dir() { [ -d "$1" ] && [ ! -L "$1" ] && [ "$(stat -c '%u:%G:%a' "$1")" = "0:${3:-root}:$2" ] || drift "$1"; }
trusted_dir() {
    [ -d "$1" ] && [ ! -L "$1" ] && [ "$(stat -c %u "$1")" = 0 ] || drift "$1"
    mode=$(stat -c %a "$1")
    [ "$((0$mode & 022))" = 0 ] || drift "$1"
}
for path in /usr/local /usr/local/lib; do
    if [ ! -e "$path" ]; then mkdir -m 755 "$path"; fi
    trusted_dir "$path"
done
trusted_dir "$units"; trusted_dir /var/lib
if [ -L /etc/opk ] || { [ -e /etc/opk ] && [ ! -d /etc/opk ]; }; then drift /etc/opk; fi
exec 9>>/run/basedef-ssh.lock
flock -n 9 || die 'another Host setup is in progress'

unit_path() {
    case $manager in
        systemd) echo "$units/$1.service" ;;
        runit|s6) echo "$units/$1/run" ;;
        *) echo "$units/$1" ;;
    esac
}
ctl() { systemctl --no-ask-password --no-pager "$@"; }
service_action() {
    case $manager in
        systemd) ctl "$1" "$2.service" ;;
        openrc) case $1 in
            enable) rc-update add "$2" default ;;
            disable) rc-update del "$2" default ;;
            *) rc-service "$2" "$1" ;;
        esac ;;
        dinit) dinitctl "$1" "$2" ;;
        sysv) case $1 in
            enable) update-rc.d "$2" defaults ;;
            disable) update-rc.d -f "$2" remove ;;
            *) "$units/$2" "$1" ;;
        esac ;;
        runit|s6) case $1 in
            enable|disable) : ;; # A supervised service is enabled by its link.
            start) ln -s "$units/$2" "$scan/$2" ;;
            stop) rm -f "$scan/$2" ;;
        esac ;;
    esac
}
active() {
    case $manager in
        systemd) ctl is-active --quiet "$1.service" ;;
        openrc) rc-service "$1" status >/dev/null 2>&1 ;;
        dinit) dinitctl is-started "$1" >/dev/null 2>&1 ;;
        runit) sv status "$scan/$1" 2>/dev/null | grep -q '^run:' ;;
        s6) s6-svstat "$scan/$1" 2>/dev/null | grep -q '^up ' ;;
        sysv) "$units/$1" status >/dev/null 2>&1 ;;
    esac
}
enabled() {
    case $manager in
        systemd) ctl is-enabled --quiet "$1.service" ;;
        openrc) [ -L "/etc/runlevels/default/$1" ] ;;
        dinit) [ -L "/etc/dinit.d/boot.d/$1" ] ;;
        sysv) test -e /etc/rc2.d/S??"$1" ;;
        runit|s6) [ -L "$scan/$1" ] ;;
    esac
}
listeners() { ss -H -ltnp 'sport = :22222'; }
listener_ready() {
    if [ "$manager" = systemd ]; then pid=$(ctl show -p MainPID --value "$sshd.service")
    else pid=$(cat /run/basedef-sshd.pid 2>/dev/null) || return 1; fi
    case $pid in ''|0|*[!0-9]*) return 1 ;; esac
    sockets=$(listeners) || return 1
    case $sockets in
        *'
'*) return 1 ;;
        *' 127.0.0.1:22222 '*"pid=$pid,"*) return 0 ;;
    esac
    return 1
}

fresh=0
if [ ! -e "$etc" ]; then
    fresh=1
    for path in "$etc" "$bin" "$state" "$ready"; do absent "$path"; done
    for unit in $services; do
        absent "$(unit_path "$unit")"
        case $manager in
            systemd) absent "$units/multi-user.target.wants/$unit.service"
                [ "$(ctl show -p LoadState --value "$unit.service")" = not-found ] || drift "$unit" ;;
            runit|s6) absent "$units/$unit"; absent "$scan/$unit" ;;
            *) if enabled "$unit"; then drift "$unit"; fi ;;
        esac
    done
    for user in "$verify" "$roost_user"; do
        if getent passwd "$user" >/dev/null || getent group "$user" >/dev/null; then drift "account or group $user"; fi
    done
else
    dir "$etc" 755; dir "$bin" 755; dir "$etc/opk" 750 "$verify"
    dir "$state" 750 "$roost_user"; dir "$state/.ssh" 750 "$roost_user"
    for user in "$verify" "$roost_user"; do
        user_home=/nonexistent
        if [ "$user" = "$roost_user" ]; then user_home=$state; fi
        [ "$(id -u "$user")" != 0 ] && [ "$(id -Gn "$user")" = "$user" ] || drift "service account $user"
        case $(getent passwd "$user") in *":$user_home:$nologin") ;; *) drift "service account $user" ;; esac
    done
    file "$bin/opkssh" 755; file "$bin/pigeons" 755; file "$host" 600
    file "$key" 640 "$roost_user"; file "$key.pub" 640 "$roost_user"; file "$etc/pins" 600
    if [ -L "$ready" ] || { [ -e "$ready" ] && [ ! -f "$ready" ]; }; then drift "$ready"; fi
    [ "$(ls -A "$etc/opk")" = "$(printf 'auth_id\nproviders')" ] || drift "$etc/opk policies"
fi
sockets=$(listeners)
if [ -n "$sockets" ]; then
    if [ "$fresh" != 0 ] || ! active "$sshd" || ! listener_ready; then
        die 'TCP port 22222 is in use by another listener'
    fi
fi

work=$(mktemp -d /run/basedef-ssh.XXXXXXXX)
created='' users='' started='' enabling=''
cleanup() {
    rc=$?
    set +e
    if [ "$rc" != 0 ]; then
        for unit in $started; do service_action stop "$unit"; done
        for unit in $enabling; do service_action disable "$unit"; done
        for path in $created; do rm -rf -- "$path"; done
        for user in $users; do userdel "$user"; done
        printf 'Setup failed. Keep existing access; inspect %s and %s with %s and retry.\n' "$sshd" "$pigeons" "$manager"
    fi
    rm -rf -- "$work"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

download() {
    curl -q -fsSL --proto '=https' --proto-redir '=https' --connect-timeout 15 --max-time 180 -o "$2" "$1" || die "could not download $1"
    printf '%s  %s\n' "$3" "$2" | sha256sum -c - >/dev/null || die "SHA-256 mismatch for $1"
}
# Generate the identity once. A root-owned read-only home prevents Pigeons
# silently replacing a lost key during a reboot.
z32() { base32 -w0 | tr 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567' 'ybndrfg8ejkmcpqxot1uwisza345h769' | tr -d '='; }
if [ "$fresh" = 1 ]; then
    printf 'Installing isolated opkssh v0.20.0 and Pigeons v0.2.6 for %s (%s)...\n' "$ssh_user" "$manager"
    download "https://github.com/openpubkey/opkssh/releases/download/v0.20.0/opkssh-linux-$arch" "$work/opkssh" "$opk_sha"
    download "https://github.com/n0-computer/pigeons/releases/download/v0.2.6/pigeons-v0.2.6-linux-$machine.tar.gz" "$work/roost.tgz" "$pigeons_sha"
    tar -xzOf "$work/roost.tgz" ./pigeons >"$work/pigeons"
    ssh-keygen -q -t ed25519 -C basedef -N '' -f "$work/host"
    openssl genpkey -algorithm ED25519 -out "$work/seed.pem"
    openssl pkey -in "$work/seed.pem" -outform DER -out "$work/secret.der"
    openssl pkey -in "$work/seed.pem" -pubout -outform DER -out "$work/public.der"
    tail -c 32 "$work/secret.der" | z32 >"$work/secret"
    tail -c 32 "$work/public.der" >"$work/public"
    z32 <"$work/public" >"$work/public.z32"
    [ "$(wc -c <"$work/secret")" = 52 ] && [ "$(wc -c <"$work/public.z32")" = 52 ] || die 'could not encode Ed25519 keys'
    od -An -v -tx1 "$work/public" | tr -d '[:space:]' >"$work/id"

    for path in "$etc" "$bin" "$state"; do mkdir "$path"; created="$path $created"; done
    useradd -r -U -M -d /nonexistent -s "$nologin" "$verify"
    users=$verify
    useradd -r -U -M -d "$state" -s "$nologin" "$roost_user"
    users="$roost_user $users"
    chmod 755 "$etc" "$bin"
    install -d -m 750 -g "$verify" "$etc/opk"
    install -d -m 750 -g "$roost_user" "$state" "$state/.ssh"
    install -m 755 "$work/opkssh" "$work/pigeons" "$bin/"
    install -m 600 "$work/host" "$host"
    install -m 640 -g "$roost_user" "$work/secret" "$key"
    install -m 640 -g "$roost_user" "$work/public.z32" "$key.pub"
    install -m 644 "$work/id" "$etc/roost"
else
    file "$etc/roost" 644
fi

# Require matching content and permissions on reruns. Never adopt a different
# issuer, a foreign unit or an unexpected key after an interrupted install.
managed() {
    if [ "$fresh" = 1 ]; then
        install -m "$3" -g "${4:-root}" "$1" "$2"
    else
        file "$2" "$3" "${4:-root}"
        cmp -s "$1" "$2" || drift "$2 or requested access policy"
    fi
}
sha256sum "$bin/opkssh" "$bin/pigeons" "$host" "$key" "$key.pub" "$etc/roost" >"$work/pins"
managed "$work/pins" "$etc/pins" 600
roost=$(cat "$etc/roost")
public=$(ssh-keygen -y -P '' -f "$host") || drift "$host"
host_key=$(printf '%s\n' "$public" | awk '$1=="ssh-ed25519" {print $2}')
printf '%s\n' "$roost" | grep -Eq '^[0-9a-f]{64}$' || drift 'roost identity'
printf '%s\n' "$host_key" | grep -Eq '^[A-Za-z0-9+/]{68}$' || drift 'SSH Host key'
printf '%s %s 12h\n' "$issuer" "$client_id" >"$work/providers"
printf '%s oidc:aud:%s %s\n' "$ssh_user" "$client_id" "$issuer" >"$work/auth_id"
managed "$work/providers" "$etc/opk/providers" 640 "$verify"
managed "$work/auth_id" "$etc/opk/auth_id" 640 "$verify"

# Some systems ship a separate PAM build; others have no PAM support.
if has sshd.pam; then sshd_bin=$(command -v sshd.pam); fi
[ -d /run/sshd ] || mkdir -m 755 /run/sshd
options=$("$sshd_bin" -T -f /dev/null -h "$host")
pam='' gssapi=''
if printf '%s\n' "$options" | grep -qi '^usepam '; then pam='UsePAM yes'; fi
if printf '%s\n' "$options" | grep -qi '^gssapiauthentication '; then gssapi='GSSAPIAuthentication no'; fi
permit_root=no
if [ "$ssh_user" = root ]; then permit_root=prohibit-password; fi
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
$pam
AuthenticationMethods publickey
PubkeyAuthentication yes
PasswordAuthentication no
KbdInteractiveAuthentication no
ChallengeResponseAuthentication no
HostbasedAuthentication no
$gssapi
AuthorizedKeysFile none
AuthorizedKeysCommand $(command -v env) -i PATH=/dev/null $bin/opkssh verify %u %k %t
AuthorizedKeysCommandUser $verify
Subsystem sftp internal-sftp
EOF
managed "$work/sshd_config" "$etc/sshd_config" 644
"$sshd_bin" -t -f "$etc/sshd_config"

if [ "$manager" = systemd ]; then
    # Don't depend on distro-specific sd_notify patches. Retain the verified
    # v0.10 unit when checking a pre-existing installation.
    service_type='exec'
    if [ "$fresh" = 0 ] && grep -qx 'Type=notify' "$units/$sshd.service"; then service_type=notify; fi
    check='/usr/bin/test /etc/opk -ef /etc/basedef-ssh/opk'
    if [ ! -x /usr/bin/test ]; then check="/bin/sh -ec 'test /etc/opk -ef $etc/opk'"; fi
    cat >"$work/$sshd" <<EOF
[Unit]
Description=basedef OIDC-only SSH listener
After=network.target

[Service]
Type=$service_type
BindReadOnlyPaths=$etc/opk:/etc/opk
InaccessiblePaths=-$home/.opk/auth_id -/var/log/opkssh.log
ExecStartPre=$check
ExecStartPre=$(command -v mkdir) -p -m 0755 /run/sshd
ExecStartPre=$sshd_bin -t -f $etc/sshd_config
ExecStart=$sshd_bin -D -e -f $etc/sshd_config
Restart=on-failure
RestartSec=3

[Install]
WantedBy=multi-user.target
EOF
    cat >"$work/$pigeons" <<EOF
[Unit]
Description=basedef Pigeons roost
BindsTo=$sshd.service
PartOf=$sshd.service
After=$sshd.service network-online.target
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
WantedBy=multi-user.target $sshd.service
EOF
else
    # opkssh reads /etc/opk. Bind only inside this listener's private mount
    # namespace, never over another SSH installation's policy on the Host.
    need unshare; need mount
    if has su-exec; then drop="$(command -v su-exec) $roost_user"
    else
        need setpriv
        setpriv --help 2>&1 | grep -q -- '--reuid' || die 'install util-linux setpriv or su-exec'
        drop="$(command -v setpriv) --reuid=$roost_user --regid=$roost_user --clear-groups --no-new-privs"
    fi
    [ -d /etc/opk ] || mkdir -m 755 /etc/opk
    cat >"$work/run-$sshd" <<EOF
#!/bin/sh
set -eu
umask 077
echo \$\$ > /run/$sshd.pid
mkdir -p -m 0755 /run/sshd
exec unshare -m --propagation private /bin/sh -ec '
    mount --bind $etc/opk /etc/opk
    mount -o remount,bind,ro /etc/opk
    test /etc/opk -ef $etc/opk
    if [ -f $home/.opk/auth_id ]; then
        test "\$(realpath $home/.opk/auth_id)" = $home/.opk/auth_id
        mount --bind /dev/null $home/.opk/auth_id
    fi
    exec $sshd_bin -D -e -f $etc/sshd_config'
EOF
    cat >"$work/run-$pigeons" <<EOF
#!/bin/sh
set -eu
umask 077
echo \$\$ > /run/$pigeons.pid
export HOME=$state
exec $drop $bin/pigeons roost --ssh-port 22222 >$ready
EOF
    for unit in $services; do
        managed "$work/run-$unit" "$bin/run-$unit" 755
        case $manager in
            openrc)
                cat >"$work/$unit" <<EOF
#!$(command -v openrc-run)
supervisor=supervise-daemon
command=$bin/run-$unit
respawn_delay=3
depend() {
    need localmount
    after net
    if [ "\$RC_SVCNAME" = $pigeons ]; then need $sshd; fi
}
EOF
                ;;
            runit|s6)
                if [ "$fresh" = 1 ]; then mkdir -m 755 "$units/$unit"; created="$units/$unit $created"; fi
                dir "$units/$unit" 755
                if [ -L "$scan/$unit" ]; then [ "$(readlink "$scan/$unit")" = "$units/$unit" ] || drift "$scan/$unit"; fi
                cp "$work/run-$unit" "$work/$unit" ;;
            dinit)
                printf 'type = process\ncommand = %s/run-%s\nrestart = true\n' "$bin" "$unit" >"$work/$unit"
                if [ "$unit" = "$pigeons" ]; then echo "depends-on = $sshd" >>"$work/$unit"; fi ;;
            sysv)
                cat >"$work/$unit" <<EOF
#!/bin/sh
### BEGIN INIT INFO
# Provides: $unit
# Required-Start: \$remote_fs \$network
# Required-Stop: \$remote_fs \$network
# Default-Start: 2 3 4 5
# Default-Stop: 0 1 6
# Short-Description: Private SSH ($unit)
### END INIT INFO
set -eu
pid=/run/$unit.pid
case \$1 in
  start) start-stop-daemon --start --background --pidfile "\$pid" --startas $bin/run-$unit ;;
  stop) start-stop-daemon --stop --retry TERM/10/KILL/3 --remove-pidfile --pidfile "\$pid" ;;
  status) start-stop-daemon --status --pidfile "\$pid" ;;
  restart) "\$0" stop && "\$0" start ;;
  *) exit 2 ;;
esac
EOF
                ;;
        esac
    done
fi
mode=755
if [ "$manager" = systemd ] || [ "$manager" = dinit ]; then mode=644; fi
for unit in $services; do
    path=$(unit_path "$unit")
    managed "$work/$unit" "$path" "$mode"
    if [ "$fresh" = 1 ]; then created="$path $created"; fi
done

# Label the dedicated port and files. opkssh runs under sshd_t and needs the
# upstream opkssh.te HTTP permission to retrieve the issuer's signing keys.
if [ -e /sys/fs/selinux/enforce ]; then
    need semodule; need restorecon
    cat >"$work/basedef_ssh.cil" <<EOF
(portcon tcp 22222 (system_u object_r ssh_port_t ((s0) (s0))))
(filecon "$etc/ssh_host_ed25519_key" file (system_u object_r sshd_key_t ((s0) (s0))))
(filecon "$bin/(opkssh|pigeons)" file (system_u object_r bin_t ((s0) (s0))))
(allow sshd_t http_port_t (tcp_socket (name_connect)))
EOF
    managed "$work/basedef_ssh.cil" "$etc/basedef_ssh.cil" 600
    if semodule -l | grep -Eq '^basedef_ssh([[:space:]]|$)'; then
        [ "$fresh" = 0 ] || drift 'SELinux module basedef_ssh'
    else
        semodule -i "$etc/basedef_ssh.cil" || die 'could not install the opkssh SELinux policy; review the Host policy'
    fi
    restorecon -R "$etc" "$bin" "$state"
    for unit in $services; do restorecon "$(unit_path "$unit")"; done
fi
# Preserve a complete installation and identity if service startup fails.
created='' users=''
if [ "$manager" = systemd ]; then
    ctl daemon-reload
    for unit in $services; do
        [ "$(ctl show -p FragmentPath --value "$unit.service")" = "$(unit_path "$unit")" ] &&
            [ -z "$(ctl show -p DropInPaths --value "$unit.service")" ] || drift "$unit overrides"
    done
fi
for unit in $services; do
    if ! active "$unit"; then
        if [ "$unit" = "$pigeons" ]; then rm -f "$ready"; fi
        started="$unit $started"
        service_action start "$unit" 9>&- 3>&-
    fi
    # A foreground sshd may not have bound its socket when the manager returns.
    attempts=0
    while :; do
        if [ "$unit" = "$sshd" ]; then
            if listener_ready; then break; fi
        elif [ -s "$ready" ] && [ "$(cat "$ready")" = "roost is running! id: $roost" ]; then break; fi
        attempts=$((attempts+1))
        [ "$attempts" -lt 100 ] || die "$unit did not become ready with the expected identity on 127.0.0.1:22222"
        sleep 0.1
    done
    active "$unit" || die "$unit did not stay running"
done
for unit in $services; do
    if ! enabled "$unit"; then
        enabling="$unit $enabling"
        service_action enable "$unit"
    fi
done
profile=$(printf '{"issuer":"%s","client_id":"%s","user":"%s","roost":"%s","host_key":"%s"}' \
    "$issuer" "$client_id" "$ssh_user" "$roost" "$host_key")
if [ "$first_boot" = 1 ]; then
    printf '%s\n' "$profile" > /root/basedef-ssh.json
    printf 'basedef SSH public profile: %s\n' "$profile" > /dev/console
    # Some cloud images select VGA as /dev/console even when the provider
    # exposes the boot log only on an additional active serial console.
    if [ -r /proc/consoles ]; then
        while read -r tty flags; do
            case $tty in ttyS[0-9]*|ttyAMA[0-9]*|hvc[0-9]*) ;; *) continue ;; esac
            case $flags in *'(EC'*) continue ;; *'(E'*) ;; *) continue ;; esac
            if [ -c "/dev/$tty" ]; then
                printf 'basedef SSH public profile: %s\n' "$profile" > "/dev/$tty"
            fi
        done </proc/consoles
    fi
else
    printf '%s\n' "$profile" >&3
fi
} </dev/null
