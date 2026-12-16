#!/usr/bin/env bash
# Live health recovery on a local Linux Engine with nginx:alpine already cached.
set -euo pipefail
bin=$(realpath "${BASEDEF_BIN:-target/debug/basedef}")
work=$(mktemp -d)
base=health-$(< /proc/sys/kernel/random/uuid)
prefix=bd-$base
isolated=(env -i "PATH=$PATH" "HOME=$work" DOCKER_HOST=unix:///var/run/docker.sock)
docker() { "${isolated[@]}" docker "$@"; }
bd() { "${isolated[@]}" "$bin" "$@"; }
cleanup() {
    docker rm -fv "$prefix-agent" >/dev/null 2>&1 || :
    docker ps -aq --filter "label=basedef.base=$base" | xargs -r "${isolated[@]}" docker rm -fv >/dev/null || :
    docker network rm "$prefix" "$prefix-wire" >/dev/null 2>&1 || :
    docker volume rm "$prefix-state" >/dev/null 2>&1 || :
    docker image rm "basedef-agent:$base" "$prefix:v1" "$prefix:v2" >/dev/null 2>&1 || :
    rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 1' INT TERM
trap 'echo "Health recovery failed at line $LINENO" >&2' ERR
cd "$work"

# Keep even the agent's ordinary egress bridge internal. Commit different files
# into two local images without a registry, builder or published listener.
docker network create --internal --label "basedef.base=$base" "$prefix" >/dev/null
seed=$(docker create --pull=never --network none --label "basedef.base=$base" nginx:alpine)
for tag in v1 v2; do
    echo "$tag" >version
    docker cp version "$seed:/version"
    docker commit "$seed" "$prefix:$tag" >/dev/null
done

# Only container startup recreates /health. Removing it leaves nginx running
# and returning 404, even across a reload, until the agent intervenes.
mkdir basedef
cat >basedef/basedef.yml <<EOF
base: $base
hosts:
  dev: {address: local}
boot: {drain: 0, retain: 3}
x-server: &server
  artifact: $prefix:v1
  hosts: [dev]
  cmd: [sh, -ec, 'cat /version > /usr/share/nginx/html/health; exec nginx -g "daemon off;"']
  port: 80
  health: {path: /health, timeout: 2}
services:
  api:
    <<: *server
    replicas: 2
  web:
    <<: *server
    health: {path: /health, timeout: 2, on_failure: rollback}
  observe:
    <<: *server
    health: {path: /health, timeout: 2, on_failure: none}
accessories:
  cache: *server
EOF

running() {
    docker ps -q --no-trunc --filter "label=basedef.base=$base" --filter "label=basedef.service=$1" | sort
}
started() { docker inspect -f '{{.State.StartedAt}}' "$1"; }
image() { docker inspect -f '{{.Image}}' "$1"; }
body() { docker exec "$1" wget -T 2 -qO- http://127.0.0.1/health; }
break_probe() { docker exec "$1" rm /usr/share/nginx/html/health; }

wait_for() {
    local deadline=$((SECONDS + 30))
    until "$@"; do
        if (( SECONDS >= deadline )); then
            echo "Timed out waiting for $*" >&2
            bd status >&2
            bd audit >&2
            return 1
        fi
        sleep 0.5
    done
}
recovered() {
    bd status "$1" | grep -F "$1 healthy $2" >/dev/null &&
        bd audit | grep -w "$1" | grep -w "$3"
}

# The selected Host owns only an accessory, although the Base has Services.
cat >basedef/basedef.data.yml <<'EOF'
hosts: {edge: {}}
services:
  api: {hosts: [edge]}
  web: {hosts: [edge]}
  observe: {hosts: [edge]}
EOF
bd -d data --host dev setup --offline --local-image
cache=$(running cache)
cache_start=$(started "$cache")
[[ $(body "$cache") == v1 && -z $(running api) ]]
bd -d data --host dev setup --offline --local-image
[[ $(running cache) == "$cache" && $(started "$cache") == "$cache_start" ]]

bd setup --local-image
web=$(running web)
previous=$(image "$web")
[[ $(body "$web") == v1 ]]
break_probe "$cache"

# Repeating setup must not replace a long-lived dependency, even when degraded.
bd setup api --local-image | grep -F 'cache: keeping existing accessory'
[[ $(running cache) == "$cache" && $(started "$cache") == "$cache_start" ]]

# A normal Deploy changes both Services, not the unhealthy accessory.
applied=$(bd audit | grep -c 'Manifest applied')
bd deploy --local-image --version v2
[[ $(bd audit | grep -c 'Manifest applied') == $((applied + 1)) ]]
bd service releases web | grep -F "retained v1 $previous "
web=$(running web)
[[ $(image "$web") != "$previous" && $(body "$web") == v2 ]]
bd service stop web
observe=$(running observe)
observe_start=$(started "$observe")
break_probe "$observe"

# Leave web stopped for an entire incident on api. Only the failed replica
# should restart, even with an older Release available for both Services.
api=$(running api)
mapfile -t replicas <<<"$api"
[[ ${#replicas[@]} == 2 ]]
failed=${replicas[0]}
sibling=${replicas[1]}
failed_start=$(started "$failed")
sibling_start=$(started "$sibling")
break_probe "$failed"
bd status api | grep -F 'api degraded 1/2 Release v2'
wait_for recovered api '2/2 Release v2' restart
[[ $(running api) == "$api" && $(started "$failed") != "$failed_start" ]]
[[ $(started "$sibling") == "$sibling_start" && $(body "$failed") == v2 ]]
bd status web | grep -F 'web stopped 0/1 Release v2'
[[ -z $(running web) ]]

bd service start web
web_start=$(started "$web")
bd lock acquire
break_probe "$web"
# Hold the lock beyond the first probe and the full two-second failure window.
sleep 5
bd status web | grep -F 'web degraded 0/1 Release v2'
[[ $(started "$web") == "$web_start" ]]
bd lock release
wait_for recovered web '1/1 Release v1' rollback
# Cutover can precede shutdown of the old container. Require a single server.
rolled_back() {
    local id
    id=$(running web) || return 1
    [[ -n $id && $id != *$'\n'* && $(image "$id") == "$previous" && $(body "$id") == v1 ]]
}
wait_for rolled_back

# Failure of the recovered Release must not bounce traffic back to v2.
restored=$(running web)
restored_start=$(started "$restored")
break_probe "$restored"
wait_for recovered web '1/1 Release v1' restart
[[ $(running web) == "$restored" && $(started "$restored") != "$restored_start" ]]
bd status observe | grep -F 'observe degraded 0/1 Release v2'
[[ $(running observe) == "$observe" && $(started "$observe") == "$observe_start" ]]
bd status cache | grep -F 'cache degraded 0/1 Release v1'
[[ $(running cache) == "$cache" && $(started "$cache") == "$cache_start" ]]
printf 'Targeted restart, automatic rollback, loop prevention, monitor-only, Deploy lock, stopped Service and accessory isolation passed.\n'
