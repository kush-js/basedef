# Issue, verify and rotate HTTPS certificates

[Docs](README.md) · [Ingress](ingress.md) · [Cloudflare](cloudflare.md) · [Secrets](secrets.md)

How do you prove `api.example.org` reaches the right Host, serves the right certificate **and** returns the API's response? Check these separately. A ready Release can sit behind an expired certificate, and a proxy with a valid certificate can have no healthy backends.

Start with an adapted [example Manifest](examples/basedef.yml) saved as `basedef/basedef.yml`, without the production overlay. [Deploy privately](getting-started.md#staged-enrollment-for-multiple-hosts) first. The examples assume `api` on `edge` serves HTTP on container port `3000` and returns `200` at `/health`. Substitute your own names, addresses and email.

## Get a certificate on one public Host

Use direct [TLS-ALPN-01](https://letsencrypt.org/docs/challenge-types/) only when Let's Encrypt can reach the **same** proxy on TCP 443 for every route. A CDN terminating TLS, a second ingress Host or an upstream that strips ALPN breaks this arrangement. Use [DNS-01](cloudflare.md) or supplied PEMs instead. A Tunnel needs neither.

1. Check that Host TCP 443 is free. Allow inbound TCP 443 through the firewall and NAT, and outbound DNS and HTTPS for issuance and renewal. Check the Host clock. Don't open port 80 for a challenge or redirect: basedef publishes neither there. Leave `3000` private.
2. Point the public A and, if applicable, AAAA records at `edge`. Check public DNS from outside your network. Fix stale IPv6 answers even if your own client uses IPv4. Check any CAA policy on the name and its parents permits Let's Encrypt.

```sh
dig +short A api.example.org
dig +short AAAA api.example.org
dig +short CAA api.example.org
basedef --host edge status api
```

3. For a first test on a **non-live** endpoint, add this top-level block. Staging still **exposes the application** and requests real validation, but the certificate isn't publicly trusted. Don't change an existing production listener to staging for a rehearsal.

```yaml
ingress:
  hosts: [edge]
  proxy: caddy
  routes: {api.example.org: api}
  tls:
    email: ops@example.org
    staging: true
```

4. Check locally, then apply as an administrator. `email` is optional. Automatic issuance allows at most 100 distinct route names. Applying to an existing Release can start issuance immediately. On a fresh Host with only local routes and no routed Release yet, Apply can defer ingress until Deploy. Explicit `ingress sync` can start it sooner, even without an application to serve.

```sh
basedef manifest check
basedef manifest apply
basedef --host edge ingress logs -n 50
basedef --host edge host logs -n 50
```

## Inspect the served leaf, then enable production

From an external client, inspect the public certificate without reading any keys. `-servername` sends Server Name Indication (SNI), selecting the TLS site before HTTP starts.

```sh
openssl s_client -connect api.example.org:443 -servername api.example.org </dev/null |
  openssl x509 -noout -issuer -dates -ext subjectAltName -fingerprint -sha256
```

Look for the intended issuer, DNS name and validity window. Trust errors are expected in staging. This pipeline displays metadata; **it doesn't establish trust**. Set `staging: false`, run `basedef manifest check` and `basedef manifest apply` again. Allow for interruption: direct Caddy changes its storage mount and replaces the container. Repeat the inspection, then verify trust and the application:

```sh
openssl s_client -connect api.example.org:443 -servername api.example.org \
  -verify_hostname api.example.org -verify_return_error -brief </dev/null
curl -fsS -w '\nHTTP %{http_code}\n' https://api.example.org/health
curl --noproxy '*' --resolve api.example.org:443:192.0.2.10 \
  -fsS -w '\nHTTP %{http_code}\n' https://api.example.org/health
```

The last request is for a **direct or DNS-only** origin. Replace the example IP with each real ingress address. It keeps SNI, hostname verification and HTTP `Host` consistent. Using an IP URL with just a `Host` header does not. If only the pinned request works, compare normal DNS and routing. A `421` points to an SNI/Host mismatch; a trusted handshake followed by `503` calls for [backend checks](load-balancers.md). Require the expected body and `200`, not a redirect.

## Keep renewal working

- **Direct Caddy:** Caddy obtains and renews the certificates. The agent checks local HTTPS for every name with a shared three-minute deadline, skipping trust verification only in staging. This isn't an application health check. Preserve the `/data` volume `bd-<base>-caddy-production` and its separate `bd-<base>-caddy-staging` counterpart if used. Check `ingress logs` for issuer failures.
- **Direct HAProxy:** set `proxy: haproxy` instead. HAProxy sends `acme-tls/1` challenges to the agent's internal responder while terminating ordinary HTTPS itself. Don't publish the responder port. The agent also handles **DNS-01 for either engine**. It keeps the ACME account and combined key and certificate in `bd-<base>-state`, under `/state/acme/production` or `/state/acme/staging`. Protect the whole volume, including `account.json` and `haproxy.pem`, even with Caddy DNS-01.

For agent-managed ACME, one certificate covers the exact route set. Adding **or removing** a name can require a new order. The agent normally rechecks configuration hourly and attempts renewal in the final third of certificate life, or final half for lifetimes under ten days. If maintenance fails it can reuse a still-valid matching pair, checking public trust in production. Watch `host logs` for maintenance warnings and monitor served expiry independently. Successful reconciliation doesn't guarantee a new certificate.

After fixing DNS, firewall or credential access, use `basedef --host edge ingress sync` to reconcile the **installed** configuration. It doesn't force reissuance or upload edits. Don't delete state to trigger renewal.

## Check a supplied certificate before installing it

On a trusted machine, keep `leaf.pem`, `intermediates.pem` and the single unencrypted `key.pem` outside the project and build contexts. Restrict key access to its owner. Check the leaf, chain and **public** key fingerprints:

```bash
set -o pipefail
openssl x509 -in leaf.pem -noout -dates -ext subjectAltName -fingerprint -sha256
openssl verify -purpose sslserver -verify_hostname api.example.org \
  -untrusted intermediates.pem leaf.pem
openssl pkey -in key.pem -check -noout
openssl x509 -in leaf.pem -pubkey -noout | openssl dgst -sha256
openssl pkey -in key.pem -pubout | openssl dgst -sha256
```

Stop on any error or if the **last two** digests differ. Repeat hostname verification for every route. For private trust, use `-CAfile` with the intended CA bundle on `openssl verify`; omit `-untrusted intermediates.pem` if there are no intermediates. Don't publish a key, print it with `-text` or paste it into YAML.

Replace the entire `ingress.tls` mapping above with these fields. This example uses a [paired Deadbolt vault](secrets.md#pair-a-deadbolt-host). Store the leaf followed by its intermediates as one PEM value in `fullchain`, and only the matching key in `key`, in item `api-v2` of vault `prod`.

```yaml
certificate_pem: deadbolt://prod/api-v2/fullchain
private_key_pem: deadbolt://prod/api-v2/key
```

Omit `email`, `staging` and `tunnel`. For an orange-cloud origin also keep the [proxied Cloudflare settings](cloudflare.md); Origin CA isn't normally trusted by browsers. The agent checks the pair, every certificate's dates and coverage of all routes, **not** the issuer's trustworthiness. A wildcard SAN like `*.example.org` covers `api.example.org`, not `example.org` or `a.api.example.org`. Routes themselves must be literal names.

## Rotate without losing the previous pair

Publish both new fields under a new item before switching both references together. Retain the old, still-valid pair for recovery. Use `manifest check` and `manifest apply`, then `basedef --host edge secrets check` and repeat the external checks. Compare the served leaf fingerprint with the local one for direct origins. Repeat for every ingress Host before retiring old material.

If only existing vault or agent-file contents changed, wait for both values to be available and run `ingress sync`. Dotenv changes require Apply. A mismatched pair fails before a normal reload replaces the serving pair. If clients reject the new chain, restore the previous good references and apply again. Rolling back the Service doesn't restore TLS. To return to automatic issuance, prepare the challenge path first, then remove **both** PEM references together.
