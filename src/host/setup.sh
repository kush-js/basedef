#!/bin/sh
# Executed on the selected remote Host only, via `ssh ... sh -s`.
set -eu
[ "$(uname -s)" = Linux ] || { echo 'A Linux Host is required' >&2; exit 1; }
# A socket-activated daemon can answer `docker version` but leave every
# container offline after a reboot until someone touches the Docker socket.
user=$(id -un)
admin() {
    if [ "$(id -u)" -eq 0 ]; then "$@"
    elif command -v sudo >/dev/null && sudo -n true; then sudo -n "$@"
    elif command -v doas >/dev/null && doas -n true; then doas -n "$@"
    else
        echo 'Use root or a trusted SSH user with non-interactive sudo or doas' >&2
        exit 1
    fi
}

enable_at_boot() {
    if [ -d /run/systemd/system ] && [ "$(systemctl is-enabled docker.service 2>/dev/null || :)" = disabled ] &&
        systemctl is-active --quiet docker.service; then
        echo 'Enabling Docker Engine at boot'
        admin systemctl enable docker.service
    elif [ -d /run/openrc ] && [ ! -L /etc/runlevels/default/docker ] && rc-service docker status >/dev/null; then
        admin rc-update add docker default
    fi
}

if docker --host unix:///var/run/docker.sock version >/dev/null 2>&1; then
    echo 'Reusing Docker Engine'
    enable_at_boot
    exit 0
fi

# Only elevate on the remote Host when setup actually needs it.
admin sh -se -- "$user" <<'ROOT'
user=$1
has() { command -v "$1" >/dev/null 2>&1; }
manual() { echo 'Install and start Docker Engine (API 1.44+) with the native package and service manager, then use host bootstrap.' >&2; exit 1; }

install_deb() {
    suite=${UBUNTU_CODENAME:-${VERSION_CODENAME:?missing distribution codename}}
    repo=https://download.docker.com/linux/$ID
    export DEBIAN_FRONTEND=noninteractive
    apt-get update
    apt-get install -y --no-install-recommends --no-remove ca-certificates curl

    # Scope the verified Docker key to this repository. Never replace an administrator's source.
    source=/etc/apt/sources.list.d/basedef-docker.list
    key=/etc/apt/keyrings/basedef-docker.asc
    temp=$(mktemp -d)
    trap 'rm -rf "$temp"' EXIT
    curl -fsSL --proto '=https' "$repo/gpg" -o "$temp/docker.asc"
    echo "1500c1f56fa9e26b9b8f42452a553675796ade0807cdce11975eb98170b3a570  $temp/docker.asc" | sha256sum -c -
    echo "deb [arch=$(dpkg --print-architecture) signed-by=$key] $repo $suite stable" > "$temp/docker.list"
    install -d -m 0755 /etc/apt/keyrings
    install -m 0644 "$temp/docker.asc" "$key"
    install -m 0644 "$temp/docker.list" "$source"
    apt-get update
    apt-get install -y --no-install-recommends --no-remove docker-ce docker-ce-cli containerd.io
}

install_rpm() {
    # Use the signed upstream repository for this transaction only. Never
    # replace a conflicting runtime or a locally managed repository.
    repo=https://download.docker.com/linux/$1
    if ! has curl; then "$rpm_tool" -y install curl ca-certificates; fi
    temp=$(mktemp -d)
    trap 'rm -rf "$temp"' EXIT
    curl -qfsSL --proto '=https' --proto-redir '=https' "$repo/gpg" -o "$temp/docker.asc"
    echo "e6c650e0700b1bf4868b693b30761b926844befc8a0acb7ac0dd9b1faf1b7423  $temp/docker.asc" | sha256sum -c -
    "$rpm_tool" -y --repofrompath="basedef-docker,$repo/\$releasever/\$basearch/stable" \
        --setopt=basedef-docker.gpgcheck=1 --setopt="basedef-docker.gpgkey=file://$temp/docker.asc" \
        install docker-ce docker-ce-cli containerd.io
}

if ! has docker; then
    if [ -d /run/systemd/system ] && has systemctl; then init=systemd
    elif [ -d /run/openrc ] && has rc-update && has rc-service; then init=openrc
    elif has update-rc.d && has service; then init=sysv
    elif has sv && [ -d /var/service ]; then init=runit
    elif has dinitctl; then init=dinit
    else manual; fi

    # OS metadata selects a vendor repository, not eligibility for enrollment.
    ID=''
    if [ -r /etc/os-release ]; then . /etc/os-release; fi
    if has apk; then
        apk add --no-cache docker docker-openrc
    elif has apt-get; then
        case "$ID" in
            debian|ubuntu) install_deb ;;
            *) apt-get update; DEBIAN_FRONTEND=noninteractive apt-get install -y --no-remove docker.io ;;
        esac
    elif has dnf || has yum; then
        rpm_tool=dnf
        if ! has dnf; then rpm_tool=yum; fi
        case "$ID" in
            fedora|centos) install_rpm "$ID" ;;
            rhel|rocky|almalinux|ol) install_rpm rhel ;;
            amzn) "$rpm_tool" -y install docker ;;
            *) "$rpm_tool" -y install moby-engine docker-cli ;;
        esac
    elif has pacman; then pacman -S --needed --noconfirm docker
    elif has zypper; then zypper --non-interactive install docker
    elif has xbps-install; then xbps-install -y docker
    else manual; fi

    case "$init" in
        systemd) systemctl enable --now docker.service ;;
        openrc) rc-update add docker default; rc-service docker start ;;
        sysv) update-rc.d docker defaults; service docker start ;;
        runit) [ -d /etc/sv/docker ] || manual; ln -s /etc/sv/docker /var/service/docker; sv up /var/service/docker ;;
        dinit) dinitctl enable docker ;;
    esac

    # OpenRC and other foreground supervisors can return before dockerd binds.
    waited=0
    while [ ! -S /var/run/docker.sock ] && [ "$waited" -lt 60 ]; do
        sleep 1
        waited=$((waited+1))
    done
fi

# If Docker is present but stopped or broken, don't upgrade or reconfigure it.
docker --host unix:///var/run/docker.sock version >/dev/null || {
    echo 'Cannot reach the existing Docker Engine at /var/run/docker.sock. Repair or start it before enrollment.' >&2
    exit 1
}
if [ "$user" != root ]; then
    echo "Granting $user root-equivalent Docker group access"
    if has usermod; then usermod -aG docker -- "$user"; else addgroup "$user" docker; fi
fi
ROOT
enable_at_boot
