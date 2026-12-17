#!/usr/bin/env bash
# Opt-in integration test against a local Linux Docker Engine. No public listeners.
set -euo pipefail
bin=$(realpath "${BASEDEF_BIN:-target/debug/basedef}")
work=$(mktemp -d)
base=smoke-$(basename "$work" | cut -d. -f2 | tr '[:upper:]' '[:lower:]')
prefix=bd-$base
cd "$work"
export HOME="$work" DEMO_VALUE=redacted-smoke-value
unset BASEDEF_DEPLOY_TOKEN BASEDEF_GITHUB_AUDIENCE BASEDEF_AGENT_BINARY
cleanup() {
    docker rm -fv "$prefix-agent" >/dev/null 2>&1 || :
    docker ps -aq --filter "label=basedef.base=$base" | xargs -r docker rm -fv >/dev/null || :
    docker rm -fv "$prefix-registry" >/dev/null 2>&1 || :
    docker network rm "$prefix" "$prefix-wire" >/dev/null 2>&1 || :
    docker volume ls -q --filter "name=^$prefix-" | xargs -r docker volume rm >/dev/null || :
    docker image rm "basedef-agent:$base" >/dev/null 2>&1 || :
    if [[ -n ${repo:-} ]]; then
        docker image rm "$repo:v1" "$repo:v2" "$repo:bad" >/dev/null 2>&1 || :
    fi
    rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 1' INT TERM

# Failures must be for the intended reason, not a bad CLI invocation, absent
# Docker image, or a disconnected agent.
reject() {
    local reason=$1
    shift
    if "$bin" "$@" >failure.log 2>&1; then
        echo "Unexpected success: $*" >&2
        exit 1
    fi
    grep -F "$reason" failure.log || { cat failure.log >&2; exit 1; }
    if grep -Fq "$DEMO_VALUE" failure.log; then
        echo 'Secret disclosed in failure output' >&2
        exit 1
    fi
}

api_containers() {
    docker ps -aq --filter "label=basedef.base=$base" --filter 'label=basedef.service=api' | sort
}

api_volumes() {
    docker volume ls -q --filter "name=^$prefix-svc-api-.*-secrets$" | sort
}

docker run --name "$prefix-registry" -d -p 127.0.0.1::5000 registry:2 >/dev/null
repo=$(docker port "$prefix-registry" 5000/tcp)/api
mkdir -m 700 basedef
cat > basedef/basedef.yml <<EOF
base: $base
hosts:
  dev: {address: local}
wires: {asia: {}, africa: {}}
boot: {drain: 0, retain: 3}
services:
  api:
    artifact: $repo
    hosts: [dev]
    callsign: api
    wires: [default, asia]
    replicas: 2
    port: 80
    health: {path: /health, timeout: 5}
    env:
      secret: {TEST_ENV: 'env://DEMO_VALUE'}
      files: {TEST_FILE: 'env://DEMO_VALUE'}
  docs:
    artifact: nginx:alpine
    hosts: [dev]
    callsign: docs
    wires: [default, asia, africa]
    port: 80
    env:
      secret: [SHARED, DOCS_KEY:ORIGIN_KEY]
      files: {CREDENTIAL: 'dotenv://ORIGIN_KEY'}
  worker:
    artifact: nginx:alpine
    hosts: [dev]
    port: 80
accessories:
  cache:
    artifact: redis:7-alpine
    hosts: [dev]
    callsign: redis
    port: 6379
EOF
printf 'FROM nginx:alpine\nCOPY version /usr/share/nginx/html/health\n' > Dockerfile
echo v1 >version
"$bin" host setup --offline --env DEMO_VALUE
cp "basedef/$base.pins.yml" enrolled.yml
agent_id=$(docker inspect -f '{{.Id}}' "$prefix-agent")
"$bin" host setup
test "$agent_id" = "$(docker inspect -f '{{.Id}}' "$prefix-agent")"
cmp enrolled.yml "basedef/$base.pins.yml"
printf 'SHARED=shared\nORIGIN_KEY=common\n' >basedef/secrets-common
printf 'ORIGIN_KEY="private value=one"\nUNRELATED=not-for-this-service\n' >basedef/secrets
printf 'basedef/secrets*\n' >.dockerignore
"$bin" setup docs --local-image
"$bin" service exec docs sh -ec '
    test "$SHARED" = shared
    test "$DOCS_KEY" = "private value=one"
    test "$(cat /run/secrets/CREDENTIAL)" = "$DOCS_KEY"
    test -z "${ORIGIN_KEY+x}${UNRELATED+x}"
'
"$bin" accessory exec cache sh -ec 'test -z "${SHARED+x}${DOCS_KEY+x}"'
[[ -z $(docker ps -aq --filter "name=^/$prefix-deadbolt$") ]]
# A destination uses its own file over common keys. No provider, pairing or
# agent environment is required, even if conflicting values are exported.
printf 'base: %s\n' "$base" >basedef/basedef.prod.yml
printf 'ORIGIN_KEY=production\n' >basedef/secrets.prod
ORIGIN_KEY=operator "$bin" -d prod deploy docs --local-image
"$bin" service exec docs sh -ec '
    test "$SHARED" = shared
    test "$DOCS_KEY" = production
    test "$(cat /run/secrets/CREDENTIAL)" = "$DOCS_KEY"
'
[[ -z $(docker ps -aq --filter "name=^/$prefix-deadbolt$") ]]
[[ -z $(docker volume ls -q --filter "name=^$prefix-deadbolt-state$") ]]
printf 'ORIGIN_KEY=rotated\n' >basedef/secrets
"$bin" manifest apply
mv basedef/secrets saved-env
"$bin" deploy docs --local-image --skip-apply
"$bin" service exec docs sh -ec 'test "$DOCS_KEY" = rotated && test "$(cat /run/secrets/CREDENTIAL)" = rotated'
mv saved-env basedef/secrets
"$bin" service stop docs
"$bin" status docs | grep -F 'docs stopped 0/1'
"$bin" --json status docs | jq -e '.ok and any(.results[]; .event == "status" and .host == "dev" and .service == "docs" and .state == "stopped" and .ready == 0 and .replicas == 1)'
"$bin" switchboard routes | grep -F 'docs.wire:80 -> unavailable'
"$bin" service start docs
"$bin" status docs | grep -F 'docs healthy 1/1'
"$bin" --jsonl status docs | jq -se 'any(.[]; .event == "status" and .state == "healthy" and .ready == .replicas) and last.ok'
"$bin" --json service exec docs echo 'not deployed' | jq -e '.ok and any(.results[]; .event == "exec" and .line == "not deployed")'

"$bin" deploy api --version v1
"$bin" secrets check
"$bin" status | grep -F 'api healthy 2/2'
"$bin" service exec api sh -ec '
    test -n "$TEST_ENV"
    test "$TEST_ENV" = "$(cat /run/secrets/TEST_FILE)"
    test "$(stat -c %a /run/secrets/TEST_FILE)" = 400
    # BusyBox test -w can succeed as root even on a read-only mount.
    ! touch /run/secrets/write-probe
'
"$bin" service exec api wget -qO- http://api.wire/health | grep -F v1
"$bin" service exec api wget -qO- http://docs.wire/ | grep -F 'Welcome to nginx'
"$bin" service exec api sh -c 'printf "PING\r\n" | nc -w 1 redis.dev.wire 6379' | grep -F PONG
"$bin" service exec api wget -qO- http://api.dev.wire/health | grep -F v1
"$bin" service exec api wget -qO- http://docs.dev.asia.wire/ | grep -F 'Welcome to nginx'
"$bin" service exec docs wget -qO- http://docs.africa.wire/ | grep -F 'Welcome to nginx'
"$bin" service exec docs nslookup redis.dev.wire switchboard.wire | grep -F 'redis.dev.wire'
"$bin" deploy worker --local-image
"$bin" service exec worker wget -qO- http://api.wire/health | grep -F v1
"$bin" service exec worker sh -ec '
    for target in worker.wire worker.dev.wire cache.dev.wire docs.asia.wire api.elsewhere.wire; do
        if nslookup "$target" >/dev/null 2>&1; then echo "Unexpected public route: $target"; exit 1; fi
    done
'
africa_ip=$("$bin" service exec docs sh -c 'getent hosts docs.africa.wire | cut -d" " -f1' | awk '{print $NF}')
test -n "$africa_ip"
"$bin" service exec api sh -ec 'if wget -T 3 -qO- "http://$1/"; then exit 1; fi' sh "$africa_ip"
[[ -z $(docker ps -aq --filter "name=^/$prefix-call-") ]]
test "$(docker ps --filter "label=basedef.base=$base" --filter "label=basedef.component=agent" -q | wc -l)" = 1
"$bin" switchboard routes >routes
"$bin" --json switchboard routes | jq -e '.ok and any(.results[]; .event == "route" and .address == "api.wire:80" and .target != "unavailable")'
grep -F 'api.wire:80' routes
grep -F 'redis.dev.wire:6379' routes
grep -F 'switchboard.wire:53' routes
! grep -E 'worker[.]|cache[.]' routes
"$bin" logs api --grep health --since 1 --timestamps | grep -F /health
[[ -z $("$bin" logs api --grep never-in-the-access-log) ]]
"$bin" lock acquire
"$bin" lock status | grep -F '[dev] locked'
reject 'Deploy lock is held' deploy -P api --version v1
"$bin" lock release

# Hold a release-only command between reservation and rollout. A competing
# Apply must fail before it writes state or invokes a deployment hook.
mkdir -p basedef/hooks
mkfifo entered proceed
cat >basedef/hooks/pre-deploy <<'HOOK'
#!/bin/sh
if [ "${HOLD:-}" != yes ]; then touch unexpected-hook; exit 20; fi
echo ready >entered
read -r _ <proceed
exit 12
HOOK
chmod +x basedef/hooks/pre-deploy
HOLD=yes timeout 30 "$bin" redeploy docs --local-image >held.log 2>&1 &
held=$!
timeout 10 cat entered | grep -Fx ready
"$bin" lock status | grep -F 'locked (automatic Deploy'
"$bin" status api | grep -F 'healthy 2/2'
"$bin" audit >audit-before
reject 'reserve all Hosts' deploy api -P --version v1
reject 'reserve all Hosts' accessory reboot cache --local-image
reject 'reserve all Hosts' rollback v1 --service api
reject 'lock status' lock release
"$bin" audit | cmp - audit-before
test ! -e unexpected-hook
timeout 10 sh -c 'echo release >proceed'
if wait "$held"; then echo 'Expected hook failure' >&2; exit 1; fi
grep -F 'hook pre-deploy' held.log
rm basedef/hooks/pre-deploy entered proceed
"$bin" lock status | grep -F '[dev] unlocked'

# One unreachable Host must release the other reservation without applying.
printf 'hosts: {unreachable: {}}\n' >basedef/basedef.partial.yml
reject 'no pinned endpoint' -d partial deploy api -P --version v1
"$bin" lock status | grep -F '[dev] unlocked'
"$bin" audit | cmp - audit-before

# Re-resolve a missing file secret only on the next Deploy. The failed
# candidate must leave neither a writer container nor its volume behind.
before=$(api_containers)
volumes=$(api_volumes)
[[ $(wc -l <<<"$before") == 2 && -n $volumes ]]
cat >basedef/basedef.missing.yml <<'EOF'
services:
  api:
    env:
      files: {TEST_FILE: 'env://ABSENT_VALUE'}
EOF
"$bin" -d missing manifest apply
reject 'ABSENT_VALUE' secrets check
reject 'ABSENT_VALUE' deploy api -P --version v1 --skip-apply
[[ $(api_containers) == "$before" && $(api_volumes) == "$volumes" ]]
[[ -z $(docker ps -aq --filter "label=basedef.base=$base" --filter 'label=basedef.component=secret-writer') ]]
"$bin" manifest apply
"$bin" status api | grep -F 'api healthy 2/2 Release v1'

echo v2 >version
"$bin" build push api --version v2
"$bin" build pull api --version v2
[[ $(api_containers) == "$before" ]]
printf 'services: {api: {env: {clear: {RELEASE_NOTE: from-overlay}}}}\n' >basedef/basedef.rollout.yml
cp basedef/secrets basedef/secrets.rollout
"$bin" -d rollout deploy api -P --version v2
"$bin" service exec api sh -ec 'test "$RELEASE_NOTE" = from-overlay'
"$bin" service exec api wget -qO- http://api.wire/health | grep -F v2
"$bin" service exec worker wget -qO- http://api.dev.wire/health | grep -F v2
before=$(api_containers)
volumes=$(api_volumes)
printf 'FROM nginx:alpine\n' >Dockerfile
reject 'failed readiness' deploy api --version bad
[[ $(api_containers) == "$before" && $(api_volumes) == "$volumes" ]]
"$bin" status | grep -F 'api healthy 2/2 Release v2'
"$bin" service exec api wget -qO- http://api.wire/health | grep -F v2
# A failed rollback must not stop the serving replicas.
reject 'no matching retained Release' rollback unknown --service api
"$bin" service releases api | grep -F 'current v2 '
"$bin" --json service releases api | jq -e '.ok and any(.results[]; .event == "release" and .state == "current" and .version == "v2" and (.containers | length) == 2)'
"$bin" rollback v1 --service api
"$bin" service exec api wget -qO- http://api.wire/health | grep -F v1
[[ -z $(docker ps --filter "network=$prefix" --format '{{.Ports}}' | grep -- '->' || :) ]]
"$bin" audit | grep -F 'failed deploy api'
printf 'boot: {retain: 1}\n' >basedef/basedef.prune.yml
"$bin" -d prune manifest apply
"$bin" prune api
[[ $(api_containers | wc -l) == 2 && $(api_volumes | wc -l) == 1 ]]
reject 'no matching retained Release' rollback v2 --service api
# A warm client must reconnect without waiting for stale ARP entries to expire.
"$bin" service exec worker wget -T 3 -qO- http://api.dev.wire/health | grep -F v1
# Hold the running CLI at Manifest read while its install path disappears.
cp "$bin" running-cli
mkfifo bootstrap.yml
./running-cli -c bootstrap.yml host bootstrap --replace --offline --env DEMO_VALUE &
bootstrap=$!
{ rm running-cli; cat basedef/basedef.yml; } >bootstrap.yml
wait "$bootstrap"
rm bootstrap.yml
cmp enrolled.yml "basedef/$base.pins.yml"
"$bin" service exec worker wget -T 3 -qO- http://api.dev.wire/health | grep -F v1
"$bin" secrets check
"$bin" redeploy docs --local-image
"$bin" service exec docs sh -ec 'test "$DOCS_KEY" = common'
"$bin" status | grep -F 'api healthy 2/2 Release v1'
"$bin" service exec api wget -qO- http://api.wire/health | grep -F v1
"$bin" service remove api --yes
[[ -z $(api_containers) && -z $(api_volumes) ]]
"$bin" status api | grep -F 'api not deployed'
"$bin" accessory stop cache
"$bin" status cache | grep -F 'cache stopped 0/1'
"$bin" accessory start cache
"$bin" accessory exec cache redis-cli ping | grep -F PONG
printf 'Docker rollout, private routing, secrets, rejection, rollback, pruning and recovery passed.\n'
