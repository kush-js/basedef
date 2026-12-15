#!/bin/sh
# Executed on the selected remote Host only, via `ssh ... sh -s`.
set -eu
[ "$(uname -s)" = Linux ] || { echo 'A Linux Host is required' >&2; exit 1; }
# A socket-activated daemon can answer `docker version` but leave every
# container offline after a reboot until someone touches the Docker socket.
enable_at_boot() {
    if [ "$(systemctl is-enabled docker.service 2>/dev/null || :)" = disabled ] &&
        systemctl is-active --quiet docker.service; then
        echo 'Enabling Docker Engine at boot'
        "$@" systemctl enable docker.service
    fi
}

if docker --host unix:///var/run/docker.sock version >/dev/null 2>&1; then
    echo 'Reusing Docker Engine'
    if [ "$(id -u)" -eq 0 ]; then
        enable_at_boot
    else
        enable_at_boot sudo -n
    fi
    exit 0
fi

user=$(id -un)
if [ "$(id -u)" -ne 0 ]; then
    sudo -n true || { echo 'Use root or a trusted SSH user with non-interactive sudo' >&2; exit 1; }
    set -- sudo -n
else
    set --
fi

# A fixed script and positional arguments keep account names out of shell code.
"$@" sh -se -- "$user" <<'ROOT'
user=$1
if ! command -v docker >/dev/null; then
    . /etc/os-release
    case "$ID" in
        debian|ubuntu) ;;
        *) echo 'Automatic installation supports Debian and Ubuntu. Install Docker Engine manually and use host bootstrap.' >&2; exit 1 ;;
    esac
    command -v systemctl >/dev/null || { echo 'Automatic installation requires systemd' >&2; exit 1; }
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
    systemctl enable --now docker
fi

# If Docker is present but stopped or broken, don't upgrade or reconfigure it.
docker --host unix:///var/run/docker.sock version >/dev/null || {
    echo 'Cannot reach the existing Docker Engine at /var/run/docker.sock. Repair or start it before enrollment.' >&2
    exit 1
}
if [ "$user" != root ]; then
    echo "Granting $user root-equivalent Docker group access"
    usermod -aG docker -- "$user"
fi
ROOT
enable_at_boot "$@"
