#!/usr/bin/env bash
# Offline tests for install.sh. Uses file:// release fixtures and compiled
# native fixture binaries; never contacts the network or installs for real.
set -euo pipefail
cd "$(dirname "$0")/.."

installer=$PWD/install.sh
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
trap 'exit 1' INT TERM

unset BASEDEF_INSTALL_DIR BASEDEF_VERSION BASEDEF_DOWNLOAD_BASE FIXTURE_MARKER
export HOME="$work/home"
export TMPDIR="$work/tmp"
releases=$work/releases
latest=$releases/latest/download/VERSION
mkdir -p "$HOME" "$TMPDIR" "$releases/latest/download"

fail() {
    printf 'installer test: %s\n' "$*" >&2
    exit 1
}

assert_contains() {
    grep -Fq -- "$2" "$1" || fail "$3: missing '$2' in $(cat "$1")"
}

command -v cc >/dev/null 2>&1 || fail "a C compiler is required (cc)"

case $(uname -s) in
    Linux) platform=unknown-linux-musl; stat_mode=(-c %a) ;;
    Darwin) platform=apple-darwin; stat_mode=(-f %Lp) ;;
    *) fail "no installer test fixture for $(uname -s)" ;;
esac
case $(uname -m) in
    x86_64 | amd64) triple=x86_64-$platform ;;
    aarch64 | arm64) triple=aarch64-$platform ;;
    *) fail "no installer test fixture for architecture $(uname -m)" ;;
esac

if command -v sha256sum >/dev/null 2>&1; then
    hash=(sha256sum)
else
    hash=(shasum -a 256)
fi

cat >"$work/fixture.c" <<'EOF'
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static void mark(void) {
    const char *path = getenv("FIXTURE_MARKER");
    FILE *file;

    if (path == NULL || *path == '\0')
        return;
    file = fopen(path, "w");
    if (file != NULL)
        fclose(file);
}

int main(int argc, char **argv) {
    mark();
    if (argc == 2 && strcmp(argv[1], "--version") == 0) {
        puts("basedef " FIXTURE_VERSION);
        return 0;
    }
    if (argc == 2 && strcmp(argv[1], "--help") == 0) {
        puts("basedef installer fixture");
        return 0;
    }
    return 2;
}
EOF

build_binary() {
    local version=$1 output=$2
    cc -O2 -DFIXTURE_VERSION="\"$version\"" -o "$output" "$work/fixture.c"
}

publish() {
    local directory=${3:-$releases}/download/$1 asset=basedef-${4:-$triple}.gz
    mkdir -p "$directory"
    gzip -n -c "$2" >"$directory/$asset"
    (cd "$directory" && "${hash[@]}" "$asset" >"$asset.sha256")
}

run_install() {
    local base=$1
    shift
    env HOME="$HOME" TMPDIR="$TMPDIR" PATH=/usr/bin:/bin \
        BASEDEF_DOWNLOAD_BASE="$base" "$@" sh "$installer"
}

run_stream_install() {
    local base=$1
    shift
    env HOME="$HOME" TMPDIR="$TMPDIR" PATH=/usr/bin:/bin \
        BASEDEF_DOWNLOAD_BASE="$base" "$@" sh -s <"$installer"
}

expect_success() {
    local description=$1 base=$2
    shift 2
    if ! run_install "$base" "$@" >"$work/stdout" 2>"$work/stderr"; then
        cat "$work/stdout" "$work/stderr" >&2
        fail "$description: installer failed"
    fi
}

expect_failure() {
    local description=$1 base=$2
    shift 2
    if run_install "$base" "$@" >"$work/stdout" 2>"$work/stderr"; then
        fail "$description: installer unexpectedly succeeded"
    fi
}

build_binary 0.1.0 "$work/binary-0.1.0"
build_binary 0.2.0 "$work/binary-0.2.0"
build_binary 0.4.1 "$work/binary-0.4.1"
build_binary 0.9.0 "$work/binary-0.9.0"
publish v0.1.0 "$work/binary-0.1.0"
publish v0.2.0 "$work/binary-0.2.0"

download_base=file://$releases
printf 'v0.1.0\n' > "$latest"
default_dir=$HOME/.local/bin
default_destination=$default_dir/basedef

# Each mirror exposes just the expected asset, containing a native executable.
# Limit PATH to exercise the macOS shasum fallback even on Linux with both tools.
tools=$work/tools
mkdir "$tools"
for tool in sh curl gzip mktemp mkdir rm cat grep chmod mv; do
    ln -s "$(command -v "$tool")" "$tools/$tool"
done
if command -v shasum >/dev/null 2>&1; then
    ln -s "$(command -v shasum)" "$tools/shasum"
    ln -s "$(command -v perl)" "$tools/perl"
else
    ln -s "$(command -v sha256sum)" "$tools/sha256sum"
fi
cat >"$tools/uname" <<'EOF'
#!/bin/sh
case $1 in
    -s) printf '%s\n' "$TEST_OS" ;;
    -m) printf '%s\n' "$TEST_MACHINE" ;;
    *) exit 1 ;;
esac
EOF
chmod +x "$tools/uname"

check_target() {
    local root=$work/$1-$2
    publish v0.1.0 "$work/binary-0.1.0" "$root" "$3"
    expect_success "$1 $2" "file://$root" PATH="$tools" TEST_OS="$1" TEST_MACHINE="$2" \
        BASEDEF_VERSION=v0.1.0 BASEDEF_INSTALL_DIR="$root/bin"
    cmp -s "$work/binary-0.1.0" "$root/bin/basedef" || fail "$1 $2: wrong binary"
}

check_target Linux x86_64 x86_64-unknown-linux-musl
check_target Linux aarch64 aarch64-unknown-linux-musl
check_target Darwin x86_64 x86_64-apple-darwin
check_target Darwin arm64 aarch64-apple-darwin
expect_failure "unsupported OS" "$download_base" PATH="$tools" TEST_OS=FreeBSD TEST_MACHINE=x86_64
assert_contains "$work/stderr" "unsupported operating system" "unsupported OS"
expect_failure "unsupported CPU" "$download_base" PATH="$tools" TEST_OS=Darwin TEST_MACHINE=i386
assert_contains "$work/stderr" "unsupported architecture" "unsupported CPU"

# A fresh install resolves the latest release, creates a real executable, and
# explains PATH without editing the user's shell files.
expect_success "default install" "$download_base"
[ -f "$default_destination" ] && [ -x "$default_destination" ] ||
    fail "default install: basedef is missing or not executable"
[ ! -L "$default_destination" ] || fail "default install: destination is a symlink"
[ "$(stat "${stat_mode[@]}" "$default_destination")" = 755 ] ||
    fail "default install: destination mode is not 755"
cmp -s "$work/binary-0.1.0" "$default_destination" ||
    fail "default install: installed bytes differ from the release fixture"
[ "$("$default_destination" --version)" = "basedef 0.1.0" ] ||
    fail "default install: installed binary reports the wrong version"
assert_contains "$work/stdout" "Installed basedef 0.1.0 at $default_destination" "default install"
assert_contains "$work/stdout" "$default_dir is not on PATH" "default install"
assert_contains "$work/stdout" "export PATH=\"$default_dir:\$PATH\"" "default install"
[ -z "$(find "$default_dir" -name '.basedef-install.*' -print)" ] ||
    fail "default install: temporary file was left in the install directory"
[ -z "$(find "$TMPDIR" -name 'basedef.*' -print)" ] ||
    fail "default install: temporary directory was left behind"

# Once the directory is on PATH, the guidance is replaced by the run hint.
expect_success "PATH present" "$download_base" PATH="$default_dir:/usr/bin:/bin"
assert_contains "$work/stdout" "Run: basedef --version" "PATH present"
if grep -Fq -- "is not on PATH" "$work/stdout"; then
    fail "PATH present: installer printed unnecessary PATH guidance"
fi

# BASEDEF_VERSION selects another published release and BASEDEF_INSTALL_DIR
# works with spaces and creates missing parents.
custom_dir="$work/custom install/bin"
expect_success "version and directory override" "$download_base" \
    BASEDEF_VERSION=v0.2.0 BASEDEF_INSTALL_DIR="$custom_dir"
[ "$("$custom_dir/basedef" --version)" = "basedef 0.2.0" ] ||
    fail "version override: installed binary reports the wrong version"
assert_contains "$work/stdout" "Installed basedef 0.2.0 at $custom_dir/basedef" \
    "version override"

# An existing destination symlink is replaced atomically; its target is not
# overwritten.
symlink_dir=$work/symlink-bin/bin
mkdir -p "$symlink_dir"
cp "$work/binary-0.1.0" "$work/symlink-target"
ln -s "$work/symlink-target" "$symlink_dir/basedef"
expect_success "symlink destination" "$download_base" \
    BASEDEF_VERSION=v0.2.0 BASEDEF_INSTALL_DIR="$symlink_dir"
[ ! -L "$symlink_dir/basedef" ] || fail "symlink destination: symlink was followed"
cmp -s "$work/binary-0.2.0" "$symlink_dir/basedef" ||
    fail "symlink destination: new binary was not installed"
cmp -s "$work/binary-0.1.0" "$work/symlink-target" ||
    fail "symlink destination: symlink target was modified"

# All failure paths below must leave the existing installation byte-for-byte
# and mode-for-mode intact.
cp "$default_destination" "$work/previous"
previous_mode=$(stat "${stat_mode[@]}" "$default_destination")

# Bad remote checksum, with a valid gzip of a real binary. The fixture marks
# its execution, proving the checksum is rejected before anything is run.
publish v0.9.0 "$work/binary-0.9.0"
printf '%064d  basedef-%s.gz\n' 0 "$triple" \
    >"$releases/download/v0.9.0/basedef-$triple.gz.sha256"
executed=$work/executed-bad-checksum
expect_failure "bad checksum" "$download_base" \
    FIXTURE_MARKER="$executed" BASEDEF_VERSION=v0.9.0
assert_contains "$work/stderr" "checksum mismatch" "bad checksum"
[ ! -e "$executed" ] ||
    fail "bad checksum: downloaded binary was executed before verification"
cmp -s "$work/previous" "$default_destination" ||
    fail "bad checksum: existing install was changed"
[ "$(stat "${stat_mode[@]}" "$default_destination")" = "$previous_mode" ] ||
    fail "bad checksum: existing install mode changed"
[ "$("$default_destination" --version)" = "basedef 0.1.0" ] ||
    fail "bad checksum: existing install no longer runs"
[ -z "$(find "$default_dir" -name '.basedef-install.*' -print)" ] ||
    fail "bad checksum: temporary file was left behind"

# A correctly hashed asset whose binary reports a different version is not
# installed.
publish v0.3.0 "$work/binary-0.4.1"
executed=$work/executed-version-mismatch
expect_failure "version mismatch" "$download_base" \
    FIXTURE_MARKER="$executed" BASEDEF_VERSION=v0.3.0
assert_contains "$work/stderr" "downloaded binary reports 'basedef 0.4.1', expected 'basedef 0.3.0'" \
    "version mismatch"
[ -e "$executed" ] ||
    fail "version mismatch: fixture binary was not run for its version check"
cmp -s "$work/previous" "$default_destination" ||
    fail "version mismatch: existing install was changed"

# A correctly hashed but corrupt gzip is rejected.
mkdir -p "$releases/download/v0.5.0"
printf 'not a gzip stream\n' >"$releases/download/v0.5.0/basedef-$triple.gz"
(cd "$releases/download/v0.5.0" && "${hash[@]}" "basedef-$triple.gz" >"basedef-$triple.gz.sha256")
expect_failure "corrupt gzip" "$download_base" BASEDEF_VERSION=v0.5.0
assert_contains "$work/stderr" "not valid gzip" "corrupt gzip"
cmp -s "$work/previous" "$default_destination" ||
    fail "corrupt gzip: existing install was changed"

# Missing assets fail before touching the existing install.
expect_failure "missing release" "$download_base" BASEDEF_VERSION=v0.6.0
assert_contains "$work/stderr" "could not download checksum" "missing release"
cmp -s "$work/previous" "$default_destination" ||
    fail "missing release: existing install was changed"

# Malformed input and insecure transport are rejected before downloading.
expect_failure "relative install directory" "$download_base" BASEDEF_INSTALL_DIR=relative
assert_contains "$work/stderr" "must be an absolute path" "relative install directory"
expect_failure "unsafe version" "$download_base" BASEDEF_VERSION='v0.1.0/../../tmp'
assert_contains "$work/stderr" "BASEDEF_VERSION must look like" "unsafe version"
expect_failure "newline version" "$download_base" \
    BASEDEF_VERSION=$'v0.1.0\nhttps://example.invalid'
assert_contains "$work/stderr" "BASEDEF_VERSION must look like" "newline version"
expect_failure "plain HTTP" "http://127.0.0.1:1"
assert_contains "$work/stderr" "must be an https:// URL" "plain HTTP"
expect_failure "remote file mirror" "file://example.invalid/releases"
assert_contains "$work/stderr" "must be an https:// URL" "remote file mirror"

# A directory at the destination is never removed or installed over.
directory_destination=$work/directory-install/basedef
mkdir -p "$directory_destination"
expect_failure "directory destination" "$download_base" \
    BASEDEF_INSTALL_DIR="$work/directory-install"
assert_contains "$work/stderr" "is a directory" "directory destination"
[ -d "$directory_destination" ] || fail "directory destination: directory was removed"

# A bad or missing latest pointer must not destroy a working installation.
printf 'v0.1.0/../v0.2.0\n' > "$latest"
expect_failure "unsafe release pointer" "$download_base"
assert_contains "$work/stderr" "BASEDEF_VERSION must look like" "unsafe release pointer"
rm "$latest"
expect_failure "missing release pointer" "$download_base"
assert_contains "$work/stderr" "could not resolve the latest" "missing release pointer"
cmp "$work/previous" "$default_destination"
expect_success "pinned install without latest" "$download_base" BASEDEF_VERSION=v0.1.0

# A new release is picked up without changing or redeploying the installer.
printf 'v0.2.0\n' > "$latest"
expect_success "replacement" "$download_base"
[ "$("$default_destination" --version)" = "basedef 0.2.0" ] ||
    fail "replacement: existing install was not replaced"
[ -z "$(find "$default_dir" -name '.basedef-install.*' -print)" ] ||
    fail "replacement: temporary file was left behind"

# The canonical curl | sh entrypoint reads the whole script from stdin and
# installs into a fresh directory.
stream_dir=$work/stream-install
if ! run_stream_install "$download_base" BASEDEF_INSTALL_DIR="$stream_dir" \
    >"$work/stdout" 2>"$work/stderr"; then
    cat "$work/stdout" "$work/stderr" >&2
    fail "stdin install: installer failed"
fi
cmp -s "$work/binary-0.2.0" "$stream_dir/basedef" ||
    fail "stdin install: installed bytes differ from the release fixture"
assert_contains "$work/stdout" "Installed basedef 0.2.0 at $stream_dir/basedef" "stdin install"
[ -z "$(find "$TMPDIR" ! -path "$TMPDIR" -print)" ] ||
    fail "temporary files were left behind"

printf 'Installer success, checksum, version, gzip, PATH, symlink and preservation tests passed.\n'
