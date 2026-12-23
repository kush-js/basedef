#!/usr/bin/env bash
# Opt-in: two disposable Bases on one local Linux Docker Engine.
set -euo pipefail
umask 077

fail() { printf 'private iroh: %s\n' "$*" >&2; exit 1; }
: "${BASEDEF_BIN:?set BASEDEF_BIN to a static Linux basedef build}"
: "${IROH_RELAY_BIN:?set IROH_RELAY_BIN to the official static iroh-relay v1.7.0 binary}"
bin=$(realpath "$BASEDEF_BIN")
relay_bin=$(realpath "$IROH_RELAY_BIN")
[[ -x $bin && -x $relay_bin ]] || fail 'both binaries must be executable'
[[ -S /var/run/docker.sock ]] || fail 'requires the local /var/run/docker.sock'

work=$(mktemp -d)
run=$(</proc/sys/kernel/random/uuid)
api_base=private-api-$run
db_base=private-db-$run
api_net=bd-$api_base
db_net=bd-$db_base
relay=private-relay-$run
runner=private-operator-$run
laptop=private-laptop-$run
registry=private-registry-$run
fixture="basedef.test.private-iroh=$run"
relay_name=relay-$run.invalid
relay_url=https://$relay_name:8443/
redis_name=cache.db.lab.wire
http_url=http://api.api.lab.wire/
api_manifest=$work/api/basedef/basedef.yml
api_pins=$work/api/basedef/$api_base.pins.yml
db_pins=$work/db/basedef/$db_base.pins.yml
local_env=(env -i "PATH=$PATH" "HOME=$work/operator" DOCKER_HOST=unix:///var/run/docker.sock)
artifact=
old_image=

docker() { "${local_env[@]}" docker "$@"; }
enroll() { local project=$1; shift; (cd "$work/$project" && "${local_env[@]}" "$bin" "$@"); }
op() { local project=$1; shift; docker exec -w "/projects/$project" "$runner" /basedef "$@"; }
lap() { docker exec -w /project "$laptop" "$@"; }
ci() {
    docker exec -i -w /projects/api -e HOME=/ci "$runner" sh -ec '
        read -r BASEDEF_DEPLOY_TOKEN
        export BASEDEF_DEPLOY_TOKEN
        exec /basedef "$@"
    ' sh "$@" <<<"$token"
}

cleanup() {
    local result=$? base filter ids
    if ((result != 0)); then
        [[ ! -s $work/join.log ]] || cat "$work/join.log" >&2
        docker logs --tail 30 "$relay" >&2 || :
    fi
    for filter in "$fixture" "basedef.base=$api_base" "basedef.base=$db_base"; do
        ids=$(docker ps -aq --filter "label=$filter") || continue
        if [[ -n $ids ]]; then xargs -r "${local_env[@]}" docker rm -fv <<<"$ids" >/dev/null || :; fi
    done
    for base in "$api_base" "$db_base"; do
        docker network rm "bd-$base" "bd-$base-wire" >/dev/null 2>&1 || :
        docker volume rm "bd-$base-state" >/dev/null 2>&1 || :
        docker image rm "basedef-agent:$base" >/dev/null 2>&1 || :
    done
    if [[ -n $old_image && $(docker image inspect -f '{{len .RepoTags}}' "$old_image" 2>/dev/null) == 0 ]]; then
        docker image rm "$old_image" >/dev/null 2>&1 || :
    fi
    if [[ -n $artifact ]]; then docker image rm "$artifact:relayed" >/dev/null 2>&1 || :; fi
    rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 1' INT TERM
trap 'printf "private iroh failed at line %s\n" "$LINENO" >&2' ERR

ready() {
    local what=$1 deadline=$((SECONDS + 15))
    shift
    until "$@"; do
        ((SECONDS < deadline)) || fail "not ready: $what"
        sleep 0.2
    done
}
assert_rejected() {
    local why=$1 rc=0
    shift
    "$@" >"$work/rejected" 2>&1 || rc=$?
    if [[ $rc != 1 ]] || ! grep -Fq -- "$why" "$work/rejected"; then
        cat "$work/rejected" >&2
        fail "expected exit 1 with '$why', got exit $rc"
    fi
}
private_networks() {
    local names networks internal
    names=$(docker inspect -f '{{range $name, $_ := .NetworkSettings.Networks}}{{println $name}}{{end}}' "$@" | awk 'NF && !seen[$0]++')
    [[ -n $names ]] || fail 'a fixture has no Docker networks'
    mapfile -t networks <<<"$names"
    internal=$(docker network inspect -f '{{.Internal}}' "${networks[@]}" | sort -u)
    [[ $internal == true ]] || fail 'unexpected non-internal network'
}

docker image inspect nginx:alpine redis:7-alpine registry:2 >/dev/null
mkdir -p "$work"/{operator,relay,api/basedef,db/basedef}
for base in "$api_base" "$db_base"; do
    docker network create --internal --label "basedef.base=$base" "bd-$base" >/dev/null
done

issue_ca() {
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 2 \
        -subj "/CN=$1" -addext 'basicConstraints=critical,CA:TRUE' \
        -addext 'keyUsage=critical,keyCertSign,cRLSign' -keyout "$work/$1.key" -out "$work/$1.pem"
}
issue_ca relay-ca
issue_ca extra-ca
openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
    -subj "/CN=$relay_name" -keyout "$work/relay/server.key" -out "$work/server.csr"
printf '%s\n' "subjectAltName=DNS:$relay_name" 'extendedKeyUsage=serverAuth' >"$work/server.ext"
openssl x509 -req -in "$work/server.csr" -CA "$work/relay-ca.pem" -CAkey "$work/relay-ca.key" \
    -CAcreateserial -days 2 -extfile "$work/server.ext" -out "$work/relay/server.pem"
cat >"$work/relay/config.toml" <<EOF
http_bind_addr = "0.0.0.0:8080"
enable_quic_addr_discovery = false
enable_metrics = false
relay_urls = ["$relay_url"]
[tls]
https_bind_addr = "0.0.0.0:8443"
cert_mode = "Manual"
manual_cert_path = "/tls/server.pem"
manual_key_path = "/tls/server.key"
EOF
docker run -d --pull=never --name "$relay" --label "$fixture" --network "$api_net" --network-alias "$relay_name" \
    -v "$relay_bin:/iroh-relay:ro" -v "$work/relay:/tls:ro" --entrypoint /iroh-relay nginx:alpine -c /tls/config.toml >/dev/null
docker network connect --alias "$relay_name" "$db_net" "$relay"
relay_ip=$(docker inspect -f "{{(index .NetworkSettings.Networks \"$api_net\").IPAddress}}" "$relay")
ready 'relay HTTPS' curl -fs --max-time 2 --noproxy '*' --cacert "$work/relay-ca.pem" \
    --resolve "$relay_name:8443:$relay_ip" "${relay_url}healthz" -o /dev/null

# The Engine pulls from a loopback registry. The iroh endpoints have only
# internal networks and never get the registry or Docker administrator credential.
docker run -d --pull=never --name "$registry" --label "$fixture" -p 127.0.0.1::5000 registry:2 >/dev/null
registry_addr=$(docker port "$registry" 5000/tcp)
ready 'local registry' curl -fs --max-time 2 --noproxy '*' "http://$registry_addr/v2/" -o /dev/null
artifact=$registry_addr/$api_base/nginx
docker tag nginx:alpine "$artifact:relayed"
docker push "$artifact:relayed"
docker image rm "$artifact:relayed" >/dev/null

docker run -d --pull=never --name "$laptop" --label "$fixture" --network "$api_net" \
    --user 0:0 -e HOME=/root -v "$bin:/basedef:ro" -v "$work/api:/project:ro" \
    --entrypoint sleep redis:7-alpine 3600 >/dev/null
laptop_id=$(lap /basedef auth id)
profile() {
    local url=$1; shift
    # Port 8442 deliberately has no listener. The explicitly configured
    # reachable relay must still work without lookup or public fallback.
    printf 'iroh:\n  relays: ["https://%s:8442/", "%s"]\n' "$relay_name" "$url"
    if (($#)); then
        printf '  ca_pem: |\n'
        sed 's/^/    /' "$@"
    fi
}
cat >"$work/api.yml" <<EOF
base: $api_base
hosts: {api: {address: local}}
control:
  transport: iroh
  policy:
    controllers: [{id: '$laptop_id', scopes: [wire], wire: lab}]
services:
  api: {artifact: '$artifact', hosts: [api], callsign: api, wires: [default, lab], port: 80}
EOF
cat >"$work/db.yml" <<EOF
base: $db_base
hosts: {db: {address: local}}
control: {transport: iroh}
accessories:
  redis: {artifact: 'redis:7-alpine', hosts: [db], callsign: cache, wires: [lab], port: 6379}
EOF
for project in api db; do
    { cat "$work/$project.yml"; printf 'wires: {lab: {}}\n'; profile "$relay_url" "$work/relay-ca.pem"; } \
        >"$work/$project/basedef/basedef.yml"
    enroll "$project" host bootstrap --offline
done
wire_pin() { awk '$1 == "wire:" {gsub(/["\047]/, "", $2); print $2}' "$1"; }
cat >>"$work/api.yml" <<EOF
wires:
  lab:
    peers:
      db: {base: '$db_base', key: '$(wire_pin "$db_pins")', imports: {cache: 6379}}
EOF
cat >>"$work/db.yml" <<EOF
wires:
  lab:
    peers:
      api: {base: '$api_base', key: '$(wire_pin "$api_pins")', exports: [cache]}
EOF
write_api() { { cat "$work/api.yml"; profile "$@"; } >"$api_manifest"; }
write_api "$relay_url" "$work/relay-ca.pem"
{ cat "$work/db.yml"; profile "$relay_url" "$work/relay-ca.pem"; } >"$work/db/basedef/basedef.yml"

# Only enrollment uses basedef's local Docker channel. Neither the operator
# nor the laptop has an Engine socket or an external network.
docker run -d --pull=never --name "$runner" --label "$fixture" --network "$api_net" \
    --user "$(id -u):$(id -g)" -e HOME=/operator -v "$work/operator:/operator:ro" \
    -v "$work/api:/projects/api:ro" -v "$work/db:/projects/db:ro" -v "$bin:/basedef:ro" \
    --entrypoint sleep nginx:alpine 3600 >/dev/null
private_networks "$relay" "$runner" "$laptop" "$api_net-agent" "$api_net-switchboard" "$db_net-agent" "$db_net-switchboard"
for project in api db; do
    op "$project" manifest check
    op "$project" manifest apply
done
op db accessory boot redis --local-image
op db accessory exec redis redis-cli --raw SET private-check "$run" | grep -E '(^|[[:space:]])OK$'
token=$(op api auth token --service api --ttl 300)
ci deploy api -P --version relayed
assert_rejected 'CI credentials allow only Deploy operations' ci status api
unset token
op api status api | grep -F 'api healthy 1/1 Release relayed'
redis_from_api() {
    op api service exec api sh -ec 'printf "GET private-check\r\nQUIT\r\n" | timeout 8 nc "$1" 6379' sh "$redis_name" | grep -F "$run"
}
redis_from_api

# A valid CA rotation reaches the old agent, but must not be applied or reused.
write_api "$relay_url" "$work/relay-ca.pem" "$work/extra-ca.pem"
op api manifest check
assert_rejected 'host bootstrap --replace' op api manifest apply
assert_rejected 'host bootstrap --replace' enroll api host bootstrap --offline
old_image=$(docker inspect -f '{{.Image}}' "$api_net-agent")
cp "$api_pins" "$work/original.pins.yml"
enroll api host bootstrap --replace --offline
cmp "$work/original.pins.yml" "$api_pins"
op api manifest apply
redis_from_api

for bad_url in "https://user@$relay_name:8443/" "${relay_url}?token=fixture"; do
    write_api "$bad_url" "$work/relay-ca.pem"
    assert_rejected 'iroh.relays' op api manifest check
done
# The same reachable URL must fail TLS without the test CA, not use a fallback.
write_api "$relay_url"
op api manifest check
assert_rejected 'Host api' op api status api
write_api "$relay_url" "$work/relay-ca.pem" "$work/extra-ca.pem"

assert_rejected 'control request denied; check credentials and permissions' lap /basedef status api
assert_rejected 'Wire join denied' lap /basedef wire join --wire default --yes
lap /basedef wire join --host api --wire lab --yes >"$work/join.log" 2>&1 &
join=$!
joined() { lap /basedef wire status --wire lab | grep -F 'connected  temporary' >/dev/null; }
ready 'temporary laptop membership' joined
[[ $(lap timeout 8 redis-cli --raw -h "$redis_name" -p 6379 GET private-check) == "$run" ]]
lap wget -T 5 -qO- "$http_url" | grep -F 'Welcome to nginx'

# A warm laptop and its gateway share a subnet; a direct fallback could keep
# this local nginx route alive even though both federated relaying and RPC fail.
docker stop -t 2 "$relay" >/dev/null
if lap wget -T 5 -qO /dev/null "$http_url"; then fail 'laptop traffic survived the relay outage'; fi
lap /basedef wire leave --wire lab
wait "$join"
lap /basedef wire status --wire lab | grep -F 'No matching Wire sessions.'
if lap grep -Fq "$redis_name" /etc/hosts; then fail 'wire leave left a laptop host mapping'; fi
assert_rejected 'Host api' op api status api

printf 'Private iroh control, federated Wire, CA and relay failures, replacement pins, and temporary laptop access passed.\n'
