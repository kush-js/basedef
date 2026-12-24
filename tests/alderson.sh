#!/usr/bin/env bash
# Use a disposable rootful Linux Engine with TCP 443 free and all images cached.
set -euo pipefail
bin=$(realpath "${BASEDEF_BIN:-target/debug/basedef}")
: "${ALDERSON_IMAGE:?set a locally cached, digest-pinned Alderson image}"
work=$(mktemp -d)
base=inspect-$(< /proc/sys/kernel/random/uuid)
prefix=bd-$base
app_image=$prefix:demo
sidecar=$prefix-alderson
fixture=$prefix-check
host=api.example.org
python=python:3.13-alpine
isolated=(env -i "PATH=$PATH" "HOME=$work" DOCKER_HOST=unix:///var/run/docker.sock)
docker() { "${isolated[@]}" docker "$@"; }
bd() { "${isolated[@]}" "$bin" "$@"; }
cleanup() {
    docker ps -aq --filter "label=basedef.base=$base" | xargs -r "${isolated[@]}" docker rm -fv >/dev/null || :
    docker network rm "$prefix" "$prefix-wire" >/dev/null 2>&1 || :
    docker volume rm "$prefix-state" "$prefix-alderson-check" >/dev/null 2>&1 || :
    docker image rm "basedef-agent:$base" "$app_image" >/dev/null 2>&1 || :
    rm -rf -- "$work"
}
trap cleanup EXIT
trap 'exit 1' INT TERM
trap 'echo "Alderson ingress exercise failed at line $LINENO" >&2' ERR
cd "$work"

docker image inspect "$ALDERSON_IMAGE" "$python" caddy:2.11.9-alpine haproxy:3.4-alpine >/dev/null
openssl req -x509 -newkey rsa:2048 -nodes -keyout key.pem -out cert.pem -days 1 \
    -subj "/CN=$host" -addext "subjectAltName=DNS:$host" > /dev/null 2>&1
cat >app.py <<'PY'
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

class App(BaseHTTPRequestHandler):
    def reply(self, body):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.reply(b'ready')

    def do_POST(self):
        body = self.rfile.read(int(self.headers['Content-Length']))
        if self.path == '/drop':
            print('handled drop POST', flush=True)
            self.close_connection = True
            return
        self.reply(f'{self.command} {self.path}\n'.encode() + body)

ThreadingHTTPServer(('0.0.0.0', 8080), App).serve_forever()
PY
seed=$(docker create --pull=never --network none --label "basedef.base=$base" "$python" python /app.py)
docker cp app.py "$seed:/app.py"
docker commit "$seed" "$app_image" >/dev/null
docker rm "$seed" >/dev/null

mkdir basedef
(umask 077; printf "TLS_CERT='%s'\nTLS_KEY='%s'\n" "$(<cert.pem)" "$(<key.pem)" >basedef/secrets)
config() {
    cat >basedef/basedef.yml <<EOF
base: $base
hosts: {api: {address: local}}
services:
  api:
    artifact: $prefix
    hosts: [api]
    port: 8080
    health: {path: /health}
ingress:
  proxy: $1
  hosts: [api]
  routes: {$host: api}
  tls:
    certificate_pem: dotenv://TLS_CERT
    private_key_pem: dotenv://TLS_KEY
EOF
    if [[ $2 != off ]]; then
        printf '  alderson:\n    image: %s\n' "$ALDERSON_IMAGE" >>basedef/basedef.yml
        if [[ $2 == enforce ]]; then printf '    mode: enforce\n' >>basedef/basedef.yml; fi
    fi
}
request() {
    curl --noproxy '*' --silent --show-error --max-time 3 --cacert cert.pem \
        --resolve "$host:443:127.0.0.1" -H 'X-Forwarded-For: 203.0.113.29' \
        -H 'Cookie: demo=do-not-inspect' -H 'Authorization: Bearer demo-application-only' \
        --data 'sample body' -o result -w '%{http_code}' "https://$host$1"
}
app_response() {
    [[ $(request "$1") == 200 && $(<result) == "POST $1"$'\n'"sample body" ]]
}
absent() {
    if "$@" >/dev/null 2>&1; then
        echo "expected absent: $*" >&2
        return 1
    fi
}
scored() {
    docker run --rm --pull=never --network "container:$sidecar" "$python" python -c \
        'import json,urllib.request; print(json.load(urllib.request.urlopen("http://127.0.0.1:8080/healthz",timeout=2))["total_events_scored"])'
}
scored_request() {
    local before deadline
    before=$(scored)
    app_response '/echo%26demo?user-data=unchanged'
    deadline=$((SECONDS + 6))
    until [[ $(scored) -gt $before ]]; do
        (( SECONDS < deadline )) || return 1
        sleep 0.2
    done
}

# Controlled check responses test ingress policy independently from the preview
# model's prediction. Only benign requests reach the sample application.
cat >verdict.py <<'PY'
import os, socketserver, time
from http.server import BaseHTTPRequestHandler
from ipaddress import ip_address
from urllib.parse import parse_qs, unquote, urlsplit

path = '/basedef-inspect/check.sock'
if os.path.exists(path):
    os.unlink(path)

class Check(BaseHTTPRequestHandler):
    def do_GET(self):
        check = urlsplit(self.path)
        params = parse_qs(check.query)
        assert set(params) == {'method', 'path', 'route', 'client'}
        assert params['method'] == ['POST']
        assert params['route'] == ['api.example.org']
        assert ip_address(params['client'][0]) != ip_address('203.0.113.29')
        assert not any(name in self.headers for name in ['Cookie', 'Authorization'])
        original = unquote(params['path'][0])
        assert '?' not in original and check.path in ['/shadow', '/enforce']
        if original == '/delay':
            time.sleep(0.4)
        self.send_response(204 if original == '/drop' else 403)
        self.end_headers()
        print(f'matched {check.path} {original}', flush=True)

with socketserver.UnixStreamServer(path, Check) as server:
    Check.address_string = lambda self: 'local'
    os.chmod(path, 0o666)
    print('ready', flush=True)
    server.serve_forever()
PY
fixture_start() {
    docker stop "$sidecar" >/dev/null
    app_response '/offline'
    docker run -d --rm --pull=never --network none --name "$fixture" --label "basedef.base=$base" \
        -v "$prefix-alderson-check:/basedef-inspect" -v "$work/verdict.py:/verdict.py:ro" \
        "$python" python /verdict.py >/dev/null
    local deadline=$((SECONDS + 5))
    until docker logs "$fixture" 2>&1 | grep -Fx ready >/dev/null; do
        (( SECONDS < deadline )) || return 1
        sleep 0.1
    done
}
fixture_stop() {
    docker rm -f "$fixture" >/dev/null
    bd ingress sync
}

config caddy off
bd host bootstrap --offline
bd deploy api --local-image --version demo
app=$(docker ps -q --filter "label=basedef.base=$base" --filter 'label=basedef.service=api')
for proxy in caddy haproxy; do
    config "$proxy" off
    bd manifest apply
    absent docker inspect "$sidecar"
    app_response '/off'

    config "$proxy" shadow
    bd manifest check
    bd manifest apply
    [[ $(docker inspect -f '{{.HostConfig.NetworkMode}} {{len .HostConfig.PortBindings}}' "$sidecar") == 'none 0' ]]
    bd ingress logs --alderson -n 10 | grep -F 'aldersond ('
    scored_request
    fixture_start
    app_response '/echo%26demo?user-data=unchanged'
    docker logs "$fixture" 2>&1 | grep -Fx 'matched /shadow /echo&demo'
    fixture_stop

    config "$proxy" enforce
    bd manifest apply
    scored_request
    fixture_start
    [[ $(request '/echo%26demo?user-data=unchanged') == 403 && $(<result) != *'sample body'* ]]
    docker logs "$fixture" 2>&1 | grep -Fx 'matched /enforce /echo&demo'
    [[ $(request '/drop') == 502 ]]
    app_response '/delay'
    fixture_stop
    config "$proxy" off
    bd manifest apply
    app_response '/disabled-again'
    absent docker inspect "$sidecar"
    absent docker volume inspect "$prefix-alderson-check"
    echo "$proxy: disabled, scored shadow and enforce, verdict and timeout behavior, clean removal"
done
[[ $(docker logs "$app" 2>&1 | grep -Fc 'handled drop POST') == 2 ]]
