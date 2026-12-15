#!/bin/sh
# Run after Astro and Pagefind so the generated site and its CLI ship together.
set -eu
cd "$(dirname "$0")/../.."
version=$(sed -n 's/^default_version=//p' install.sh)
expected=$(sed -n 's/^version = "\(.*\)"/v\1/p' Cargo.toml)
[ -n "$version" ] && [ "$version" = "$expected" ] || {
    echo 'Installer and Cargo versions do not match' >&2
    exit 1
}
out="site/dist/downloads/$version"
mkdir -p "$out"
for arch in x86_64 aarch64; do
    target=$arch-unknown-linux-musl
    binary="${CARGO_TARGET_DIR:-target}/$target/release/basedef"
    file "$binary" | grep -Eq 'ELF 64-bit.*(statically linked|static-pie linked)' || {
        echo "Build the static $target release first" >&2
        exit 1
    }
    name=basedef-$target.gz
    gzip -n -9 -c "$binary" > "$out/$name"
    (cd "$out" && sha256sum "$name" > "$name.sha256")
done
