#!/bin/sh
# basedef installer. POSIX sh, Linux and macOS amd64/arm64. No root and no Host changes.
#
#   curl -fsSL https://basedef.sh/install.sh | sh
#
# BASEDEF_VERSION       release tag to install (default: latest stable GitHub Release)
# BASEDEF_INSTALL_DIR   absolute install directory (default: $HOME/.local/bin)
# BASEDEF_DOWNLOAD_BASE GitHub Releases root or an equivalent HTTPS or file:// mirror
set -eu

die() {
    printf 'basedef installer: %s\n' "$*" >&2
    exit 1
}

need() {
    command -v "$1" >/dev/null 2>&1 || die "required command not found: $1"
}

install_dir=${BASEDEF_INSTALL_DIR:-}
if [ -z "$install_dir" ]; then
    [ -n "${HOME:-}" ] || die "HOME is not set; set BASEDEF_INSTALL_DIR"
    install_dir=$HOME/.local/bin
fi
case $install_dir in
    /*) ;;
    *) die "BASEDEF_INSTALL_DIR must be an absolute path (got '$install_dir')" ;;
esac
while [ "$install_dir" != / ] && [ "${install_dir%/}" != "$install_dir" ]; do
    install_dir=${install_dir%/}
done
destination=$install_dir/basedef
if [ -d "$destination" ]; then
    die "$destination is a directory; remove it or choose another BASEDEF_INSTALL_DIR"
fi

download_base=${BASEDEF_DOWNLOAD_BASE:-https://github.com/kush-js/basedef/releases}
while [ "${download_base%/}" != "$download_base" ]; do
    download_base=${download_base%/}
done
case $download_base in
    https://?*) secure=1 ;;
    file:///* | file://localhost/* | file://127.0.0.1/*) secure=0 ;;
    *)
        die "BASEDEF_DOWNLOAD_BASE must be an https:// URL (or file:// for offline tests)"
        ;;
esac

os=$(uname -s)
case $os in
    Linux) platform=unknown-linux-musl ;;
    Darwin) platform=apple-darwin ;;
    *) die "unsupported operating system '$os'; install on Linux or macOS" ;;
esac
machine=$(uname -m)
case $machine in
    x86_64 | amd64) arch=x86_64 ;;
    aarch64 | arm64) arch=aarch64 ;;
    *) die "unsupported architecture '$machine'; install on amd64 or arm64" ;;
esac
triple=$arch-$platform

need curl
need gzip
need mktemp
if command -v sha256sum >/dev/null 2>&1; then
    sha256() { sha256sum; }
else
    need shasum
    sha256() { shasum -a 256; }
fi

tmpdir=$(mktemp -d "${TMPDIR:-/tmp}/basedef.XXXXXX") || die "cannot create a temporary directory"
archive=$tmpdir/basedef.gz
checksum_file=$tmpdir/basedef.gz.sha256
tmp_binary=
cleanup() {
    [ -z "$tmp_binary" ] || rm -f "$tmp_binary"
    [ -z "$tmpdir" ] || rm -rf "$tmpdir"
}
trap cleanup 0
trap 'exit 1' HUP INT TERM

if ! mkdir -p "$install_dir"; then
    die "cannot create install directory: $install_dir"
fi
if [ ! -d "$install_dir" ] || [ ! -w "$install_dir" ]; then
    die "install directory is not writable: $install_dir"
fi

download() {
    if [ "$secure" -eq 1 ]; then
        curl -q -fsSL --proto '=https' --proto-redir '=https' --tlsv1.2 \
            --retry 2 --retry-delay 1 -o "$2" "$1"
    else
        curl -q -fsS --proto '=file' -o "$2" "$1"
    fi
}

# Resolve latest once so publication can't switch versions between the two downloads.
version=${BASEDEF_VERSION:-}
if [ -z "$version" ]; then
    download "$download_base/latest/download/VERSION" "$tmpdir/VERSION" ||
        die "could not resolve the latest basedef release"
    version=$(cat "$tmpdir/VERSION")
fi
case $version in
    *[!A-Za-z0-9._+-]*) die "BASEDEF_VERSION must look like v1.2.3 or v1.2.3-rc.1" ;;
esac
if ! printf '%s\n' "$version" |
    grep -Eq '^v[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z][0-9A-Za-z.+-]*)?$'; then
    die "BASEDEF_VERSION must look like v1.2.3 or v1.2.3-rc.1"
fi

asset=$download_base/download/$version/basedef-$triple.gz
printf 'Downloading basedef %s for %s...\n' "$version" "$triple"
download "$asset.sha256" "$checksum_file" ||
    die "could not download checksum: $asset.sha256"
download "$asset" "$archive" || die "could not download: $asset"

checksum=
read -r checksum _ <"$checksum_file" || true
case $checksum in
    '' | *[!0123456789abcdef]*)
        die "checksum file does not start with a lowercase SHA-256: $asset.sha256"
        ;;
esac
[ "${#checksum}" -eq 64 ] ||
    die "checksum file does not start with a 64-character SHA-256: $asset.sha256"

actual=$(sha256 <"$archive") || die "cannot hash downloaded archive"
actual=${actual%%[[:space:]]*}
if [ "$actual" != "$checksum" ]; then
    die "checksum mismatch for $asset; refusing to install"
fi

tmp_binary=$(mktemp "$install_dir/.basedef-install.XXXXXX") ||
    die "cannot create a temporary file in $install_dir"
if ! gzip -dc "$archive" >"$tmp_binary"; then
    die "downloaded archive is not valid gzip; refusing to install"
fi
chmod 755 "$tmp_binary" || die "cannot make $tmp_binary executable"
if ! reported=$("$tmp_binary" --version 2>/dev/null); then
    die "downloaded binary failed to run; refusing to install"
fi
expected="basedef ${version#v}"
if [ "$reported" != "$expected" ]; then
    die "downloaded binary reports '$reported', expected '$expected'; refusing to install"
fi

mv -f "$tmp_binary" "$destination" || die "cannot install to $destination"
tmp_binary=
printf 'Installed basedef %s at %s\n' "${version#v}" "$destination"

case ":${PATH:-}:" in
    *":$install_dir:"*) printf 'Run: basedef --version\n' ;;
    *)
        printf '\n%s is not on PATH. Add it to your shell configuration:\n' "$install_dir"
        printf '  export PATH="%s:$PATH"\n\n' "$install_dir"
        printf 'Then open a new shell (or run the export) and verify:\n'
        printf '  basedef --version\n'
        ;;
esac
