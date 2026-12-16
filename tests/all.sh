#!/usr/bin/env bash
# Run the offline Rust suite plus opt-in integration tests on local Linux Docker.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo test --locked --all-targets
tests/installer.sh

# The agent and Rust Docker tests use this socket directly. Keep CLI fixtures
# and their cleanup on the same Engine, regardless of the user's active context.
unset DOCKER_CONTEXT DOCKER_TLS_VERIFY DOCKER_CERT_PATH BASEDEF_BIN
export DOCKER_HOST=unix:///var/run/docker.sock
for image in haproxy:3.4-alpine redis:7-alpine nginx:alpine; do
    docker image inspect "$image" >/dev/null 2>&1 || docker pull "$image"
done
cargo test --locked --bin basedef -- --ignored --exact \
    ingress::tests::docker_haproxy ingress::docker_tests::docker_proxy_switch \
    ingress::upstream_tests::docker_haproxy_iroh_upstream_only
tests/acme.sh
tests/docker.sh
tests/upgrade.sh
tests/health.sh
cargo test --locked --test telemetry -- --ignored
