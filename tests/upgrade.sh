#!/usr/bin/env bash
# Local Linux Engine with nginx:alpine already cached. No registry or public ports.
set -euo pipefail
bin=$(realpath "${BASEDEF_BIN:-target/debug/basedef}")
work=$(mktemp -d)
base=upgrade-$(< /proc/sys/kernel/random/uuid)
prefix=bd-$base
agent=$prefix-agent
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
agent_record() { docker inspect -f '{{.Id}} {{.Image}} {{.State.StartedAt}}' "$agent"; }
identity() { printf '"Identity"\n' | docker exec -i "$agent" /basedef internal-rpc; }
api_record() {
    local id
    id=$(docker ps -q --no-trunc --filter "label=basedef.base=$base" --filter label=basedef.service=api)
    docker inspect -f '{{.Id}} {{.State.StartedAt}}' "$id"
}
continuity() {
    local file
    cmp enrolled.yml "$pins"
    [[ $(identity) == "$keys" && $(api_record) == "$api" ]]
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
}

docker image inspect nginx:alpine >/dev/null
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
original=$(agent_record)
api=$(api_record)
docker cp "$agent:/state/host.json" host.json
docker cp "$agent:/state/manifest.json" manifest.json
grep -Fq "$admin" host.json
continuity

# Each pin is syntactically valid. Neither mismatch may even restart the agent.
for key in "$endpoint" "$wire"; do
    sed "s/$key/$other/" enrolled.yml >"$pins"
    bd manifest check
    reject upgrade
    [[ $(agent_record) == "$original" ]]
done
cp enrolled.yml "$pins"

# Reject a truncated binary before cutover.
mkdir broken
printf '\177ELF' >broken/basedef
chmod +x broken/basedef
reject upgrade "BASEDEF_AGENT_BINARY=$work/broken/basedef"
[[ $(agent_record) == "$original" ]]

# Docker access is sufficient to upgrade, not a request to admit this new
# operator or apply the local policy edits to the running Base.
mv other-controller/controller.key .basedef/controller.key
cat >>basedef/basedef.yml <<EOF
control:
  policy:
    controllers: [{id: '$other', scopes: [read]}]
EOF
upgrade
read -r old_id old_image _ <<<"$original"
upgraded=$(agent_record)
read -r id image _ <<<"$upgraded"
[[ $id != "$old_id" && $image != "$old_image" ]]
continuity

# Bypass only the operator's version probe. The good helper must really stop
# the agent, fail to start this candidate, then restart the original container.
bad=$(tar -C broken -cf - basedef | docker image import - "$prefix:broken")
reject capture docker run --rm --pull=never --network none --label "basedef.base=$base" \
    -v /var/run/docker.sock:/var/run/docker.sock --entrypoint /basedef "$image" \
    internal-upgrade "$base" dev "$endpoint" "$wire" "$bad"
restored=$(agent_record)
[[ $restored == "$id $image "* && $restored != "$upgraded" ]]
continuity

# A fresh Release must resolve the exact multiline value from the new agent,
# not from the pre-upgrade replica's already-populated environment.
bd redeploy api --local-image
[[ $(api_record) != "$api" ]]
bd service exec api sh -ec 'printf %s "$TEST_VALUE" | sha256sum'
grep -Fq "${digest%% *}" output
printf 'Offline Host upgrade, pin checks, enrollment, private traffic, rollback and multiline secrets passed.\n'
