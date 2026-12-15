#!/usr/bin/env bash
# Exercise the real ACME client, TLS-ALPN-01 responder, and multi-SAN issuance
# with Let's Encrypt's local test CA. Neither process publishes a port.
set -euo pipefail
binary=$(cargo test --no-run --message-format=json | jq -r 'select(.profile.test and .target.name=="basedef" and .executable!=null) | .executable')
work=$(mktemp -d)
ca=ghcr.io/letsencrypt/pebble:latest
id=$(docker create "$ca")
client=
cleanup() {
    if [[ $? != 0 ]]; then docker logs "$id" || :; fi
    docker rm -f "$id" >/dev/null
    if [[ -n $client ]]; then docker image rm "$client" >/dev/null; fi
    rm -rf "$work"
}
trap cleanup EXIT
docker cp "$id:/test/certs/pebble.minica.pem" "$work/pebble.minica.pem"
docker cp "$id:/test/config/pebble-config.json" "$work/default.json"
start_ca() {
    docker rm -f "$id" >/dev/null
    jq --argjson port "$1" '.pebble.tlsPort = $port' "$work/default.json" >"$work/config.json"
    id=$(docker run -d --network none --add-host api.basedef.test:127.0.0.1 --add-host www.basedef.test:127.0.0.1 \
        -e PEBBLE_VA_NOSLEEP=1 -e PEBBLE_WFE_NONCEREJECT=0 -v "$work/config.json:/test/config/local.json:ro" \
        "$ca" -config /test/config/local.json)
}
start_ca 9443
cp "$binary" "$work/test-runner"
mapfile -t libs < <(ldd "$binary" | awk '{for(i=1;i<=NF;i++) if ($i ~ /^\//) print substr($i,2)}')
client=$(tar -chf - -C "$work" test-runner pebble.minica.pem -C / "${libs[@]}" | docker image import -)
docker run --rm --network "container:$id" "$client" /test-runner --ignored --exact tls::tests::pebble_issuance --nocapture
start_ca 8443
PEBBLE_CONTAINER="$id" PEBBLE_ROOT="$work/pebble.minica.pem" \
    "$binary" --ignored --exact ingress::docker_tests::docker_caddy_acme --nocapture
