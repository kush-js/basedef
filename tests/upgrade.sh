#!/usr/bin/env bash
# Local Linux Engine with nginx:alpine and redis:7-alpine cached. No registry or public ports.
set -euo pipefail
bin=$(realpath "${BASEDEF_BIN:-target/debug/basedef}")
work=$(mktemp -d)
base=upgrade-$(< /proc/sys/kernel/random/uuid)
prefix=bd-$base
agent=$prefix-agent
switchboard=$prefix-switchboard
tag=basedef-agent:$base
isolated=(env -i "PATH=$PATH" "HOME=$work" DOCKER_HOST=unix:///var/run/docker.sock)
docker() { "${isolated[@]}" docker "$@"; }
declare -A imports=()
cleanup() {
    docker ps -aq --filter "label=basedef.base=$base" | xargs -r "${isolated[@]}" docker rm -fv >/dev/null || :
    docker network rm "$prefix" "$prefix-wire" >/dev/null 2>&1 || :
    docker volume rm "$prefix-state" >/dev/null 2>&1 || :
    docker image rm "$tag" "$prefix:broken" "${!imports[@]}" >/dev/null 2>&1 || :
    rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 1' INT TERM
trap 'echo "Host upgrade failed at line $LINENO" >&2; [[ ! -s output ]] || cat output >&2' ERR
cd "$work"

# Check both streams before exposing diagnostics, including on expected failures.
capture() {
    local status=0
    "$@" >output 2>&1 || status=$?
    if grep -Fq 'bd-upgrade-canary' output; then
        echo 'Agent secret disclosed in output' >&2
        exit 1
    fi
    return "$status"
}
bd() { capture "${isolated[@]}" "$bin" "$@"; }
importing() {
    # An offline import moves the tag, leaving its previous image dangling.
    local id
    if id=$(docker image inspect -f '{{.Id}}' "$tag" 2>/dev/null); then
        imports[$id]=1
    fi
    capture "${isolated[@]}" "$@"
}
upgrade() { importing "$@" "$bin" --host dev host upgrade --offline; }
reject() {
    local status=0
    "$@" || status=$?
    # Exclude CLI usage errors and failures to launch the helper itself.
    if (( status != 1 )) || [[ ! -s output ]]; then
        echo "Expected rejection from $1, got exit $status" >&2
        cat output >&2
        exit 1
    fi
}
container_record() { docker inspect -f '{{.Id}} {{.Image}} {{.State.StartedAt}}' "$1"; }
identity() { printf '"Identity"\n' | docker exec -i "$agent" /basedef internal-rpc; }
workload_record() {
    local id
    id=$(docker ps -q --no-trunc --filter "label=basedef.base=$base" --filter "label=basedef.service=$1")
    container_record "$id"
}
continuity() {
    local expected=$1 file workers
    # Also catch stopped backups and candidates left behind after a failure.
    workers=$(docker ps -aq --no-trunc --filter "name=^/$agent(-next|-previous)?$")
    [[ $workers == "${expected%% *}" && $(container_record "$agent") == "$expected" ]]
    [[ $(container_record "$switchboard") == "$board" ]]
    [[ $(workload_record api) == "$api" && $(workload_record cache) == "$cache" ]]
    cmp enrolled.yml "$pins"
    [[ $(identity) == "$keys" ]]
    [[ $(docker inspect -f '{{range .Mounts}}{{if eq .Destination "/state"}}{{.Name}}{{end}}{{end}}' "$agent") == "$prefix-state" ]]
    for file in host.json manifest.json; do
        docker cp "$agent:/state/$file" current.json
        cmp "$file" current.json
    done
    bd secrets check
    bd status api
    grep -Fq 'api healthy 1/1' output
    bd service exec api wget -T 3 -qO /dev/null http://api.wire/
    capture docker logs "$agent"
    capture docker logs "$switchboard"
}

# Use Docker exec, not the administrative channel that changes hands. nc has
# one socket and no reconnect logic; Redis assigns each connection a unique ID.
live_upgrade() {
    local caller=${api%% *} client before after traffic deadline start finish
    mkfifo requests replies
    docker exec -i "$caller" nc redis.dev.wire 6379 <requests >replies &
    client=$!
    exec 3>requests 4<replies
    printf 'CLIENT ID\r\n' >&3
    IFS= read -r -t 5 before <&4
    [[ ${before%$'\r'} =~ ^:[0-9]+$ ]]

    # A fresh curl per request forces a new lookup and TCP connection. The
    # local Engine shares the Host's monotonic uptime clock with the workload.
    docker exec "$caller" sh -ec '
        while [ ! -e /tmp/upgrade-finished ]; do
            read -r start _ </proc/uptime
            code=$(curl -fsS --max-time 3 --retry 0 -o /dev/null -w "%{http_code}" http://api.wire/)
            [ "$code" = 200 ]
            read -r finish _ </proc/uptime
            echo "$start $finish"
            sleep 0.02
        done
    ' >samples &
    traffic=$!
    deadline=$((SECONDS + 10))
    until [[ -s samples ]]; do
        (( SECONDS < deadline ))
        sleep 0.05
    done
    read -r start _ </proc/uptime
    upgrade
    read -r finish _ </proc/uptime
    docker exec "$caller" touch /tmp/upgrade-finished
    wait "$traffic"
    awk -v start="$start" -v finish="$finish" \
        '$1 > start && $2 < finish { sampled=1 } END { exit !sampled }' samples

    printf 'CLIENT ID\r\n' >&3
    IFS= read -r -t 5 after <&4
    [[ $after == "$before" ]]
    printf 'QUIT\r\n' >&3
    exec 3>&-
    wait "$client"
    exec 4<&-
}

docker image inspect nginx:alpine redis:7-alpine >/dev/null
docker network create --internal --label "basedef.base=$base" "$prefix" >/dev/null
mkdir basedef
pins=basedef/$base.pins.yml
cat >basedef/basedef.yml <<EOF
base: $base
hosts: {dev: {address: local}}
boot: {drain: 0}
services:
  api:
    artifact: nginx:alpine
    hosts: [dev]
    callsign: api
    port: 80
    health: {path: /, timeout: 5}
    env:
      secret: {TEST_VALUE: 'env://UPGRADE_VALUE'}
accessories:
  cache:
    artifact: redis:7-alpine
    hosts: [dev]
    callsign: redis
    port: 6379
EOF

# Valid but unrelated public keys isolate a missing agent from missing pins.
bd auth id
other=$(<output)
mv .basedef other-controller
bd auth id
admin=$(<output)
printf 'dev:\n  endpoint: %s\n  wire: %s\n' "$admin" "$other" >"$pins"
bd manifest check
reject upgrade
[[ -z $(docker ps -aq --filter "name=^/$agent$") ]]
rm "$pins"

# Only bootstrap receives the synthetic value. Keep it out of argv, too.
value=$'bd-upgrade-canary-first=one\nbd-upgrade-canary-second=two'
digest=$(printf %s "$value" | sha256sum)
importing bash -c 'export UPGRADE_VALUE="$(cat)"; exec "$@"' bash \
    "$bin" host bootstrap --offline --env UPGRADE_VALUE <<<"$value"
unset value
importing "$bin" setup --offline --local-image
cp "$pins" enrolled.yml
keys=$(identity)
read -r name endpoint wire <<<"$keys"
[[ $name == dev && -n $endpoint && -n $wire ]]
original=$(container_record "$agent")
board=$(container_record "$switchboard")
api=$(workload_record api)
cache=$(workload_record cache)
docker cp "$agent:/state/host.json" host.json
docker cp "$agent:/state/manifest.json" manifest.json
grep -Fq "$admin" host.json
continuity "$original"

# Each pin is syntactically valid. Neither mismatch may even restart the agent.
for key in "$endpoint" "$wire"; do
    sed "s/$key/$other/" enrolled.yml >"$pins"
    bd manifest check
    reject upgrade
    [[ $(container_record "$agent") == "$original" ]]
done
cp enrolled.yml "$pins"

# Reject a truncated binary before cutover.
mkdir broken
printf '\177ELF' >broken/basedef
chmod +x broken/basedef
reject upgrade "BASEDEF_AGENT_BINARY=$work/broken/basedef"
continuity "$original"

# Docker access is sufficient to upgrade, not a request to admit this new
# operator or apply the local policy edits to the running Base.
mv other-controller/controller.key .basedef/controller.key
cat >>basedef/basedef.yml <<EOF
control:
  policy:
    controllers: [{id: '$other', scopes: [read]}]
EOF
live_upgrade
read -r old_id old_image _ <<<"$original"
upgraded=$(container_record "$agent")
read -r id image _ <<<"$upgraded"
[[ $id != "$old_id" && $image != "$old_image" ]]
[[ -z $(docker ps -aq --filter "id=$old_id") ]]
continuity "$upgraded"

# Bypass only the operator's version probe. Even a candidate that fails to
# start on the Engine must leave the serving worker's StartedAt unchanged.
bad=$(tar -C broken -cf - basedef | docker image import - "$prefix:broken")
reject capture docker run --rm --pull=never --network none --label "basedef.base=$base" \
    -v /var/run/docker.sock:/var/run/docker.sock --entrypoint /basedef "$image" \
    internal-upgrade "$base" dev "$endpoint" "$wire" "$bad"
continuity "$upgraded"

# The real pre-deploy hook runs inside the automatic reservation. Quiescing
# must be refused, and the same worker must still accept the pending Release.
mkdir basedef/hooks
cat >basedef/hooks/pre-deploy <<'EOF'
#!/bin/sh
set -eu
"$TEST_BIN" lock status | grep -F 'locked (automatic Deploy'
status=0
"$TEST_BIN" --host dev host upgrade --offline >refused 2>&1 || status=$?
cat refused
test "$status" = 1
EOF
chmod +x basedef/hooks/pre-deploy
importing "TEST_BIN=$bin" "$bin" redeploy api --local-image
[[ -s refused ]]
old_api=$api
api=$(workload_record api)
[[ $api != "$old_api" ]]
continuity "$upgraded"

# A fresh Release must resolve the exact multiline value from the new agent,
# not from the pre-upgrade replica's already-populated environment.
bd service exec api sh -ec 'printf %s "$TEST_VALUE" | sha256sum'
grep -Fq "${digest%% *}" output
printf 'Offline Host upgrade, pin checks, enrollment, continuous Wire traffic, staging rejection, Deploy overlap and multiline secrets passed.\n'
