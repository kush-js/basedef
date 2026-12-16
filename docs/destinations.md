# Destinations, anchors and aliases

[Docs](README.md) · [Manifest reference](manifest.md) · [Secret files](secrets.md#start-with-an-env-file) · [Commands](commands.md#aliases)

A destination is a file selection. It isn't a separate cluster, credential store or safety boundary. Before running `basedef -d prod deploy api`, work out which files are read, which values survive the merge and which machines receive the command.

## Start with one Base

Create a directory named `config` in a disposable project. Save this as `config/app.yml`:

```yaml
base: shop-stage
hosts:
  a: {address: deploy@stage-a.example.org, tags: [web, canary]}
  b: {address: deploy@stage-b.example.org, tags: [web]}
x-runtime: &runtime
  artifact: registry.example.org/team/shop
  logging:
    driver: json-file
    options: {max-size: '10m', max-file: '3'}
services:
  api:
    <<: *runtime
    hosts: [a]
    callsign: api
    port: 3000
    health: {path: /health, timeout: 30}
    env:
      clear: {REGION: east, LOG_LEVEL: debug}
      secret: [SESSION_KEY]
  worker:
    <<: *runtime
    hosts: [b]
    cmd: [bin/jobs]
aliases:
  recent: [logs, api, --lines, '20']
  where-api: [callsign, api]
```

The `x-runtime` mapping gives both Services the same repository and Docker logging settings. Top-level `x-` keys disappear after YAML merges. `<<` is a YAML merge, not a recursive template engine: replacing a nested mapping in a Service can replace the entire inherited mapping. Use separate anchors for nested values you intend to share.

## Apply an overlay locally

Save this second file beside the first as `config/app.prod.yml`. It is a **fragment**, not a standalone Manifest.

```yaml
base: shop-prod
hosts:
  a: {address: deploy@prod-a.example.org, tags: [web]}
  b: {address: deploy@prod-b.example.org, tags: [web, canary]}
services:
  api:
    hosts: [b, a]
    replicas: 2
    health: {timeout: 60}
    env:
      clear: {LOG_LEVEL: info}
      secret: [SESSION_KEY, PAYMENT_KEY]
aliases:
  recent: [logs, api, --lines, '100']
  canary: [status, api, --tag, canary]
```

Run the following from the **project root**, not from `config/`:

```sh
basedef -c config/app.yml manifest check
basedef -c config/app.yml -d prod manifest check
basedef -c config/app.yml -d prod --host b where-api
```

Expect `shop-stage: valid Manifest`, `shop-prod: valid Manifest` and `api.b.wire:3000`. None of these commands contacts a Host. For a detailed local inspection use `basedef -c config/app.yml -d prod manifest`. It prints clear values, public pins, paths and reference names, not the remote agent's copy. Don't paste the entire result into a shared channel.

| Setting | Effective production value | Why |
| --- | --- | --- |
| `base` | `shop-prod` | A scalar replaces the old value. |
| `api.hosts` | `[b, a]` | A list replaces the entire original list. The order matters for Deploy batches. |
| `api.replicas` | 2 per Host, 4 total | Replicas apply independently on each placement. |
| `api.health` | `/health`, timeout 60 | Destination mappings merge recursively. The original path survives. |
| `api.env.clear` | `REGION=east`, `LOG_LEVEL=info` | Only the matching key changes. |
| `api.env.secret` | `SESSION_KEY` and `PAYMENT_KEY` | The new list must name both keys. |
| `worker` | Still assigned to `b` | Omitting a Service doesn't remove it. The production address for `b` applies to it too. |
| `recent` | 100 lines | Alias expansions are lists, so this one replaces the 20-line version. |

An empty mapping doesn't erase existing keys. An empty list replaces a list, but the resulting field must still be valid: `hosts: []` is invalid for a workload. `wires: []` also requires omitting the Callsign. To remove an inherited optional setting, ensure the **merged** configuration represents its absence; inspect the result before applying, especially for public routes.

## Know which files travel together

| Input | Default invocation | With `-c config/app.yml -d prod` |
| --- | --- | --- |
| YAML | `basedef/basedef.yml` | `config/app.yml` then `config/app.prod.yml` |
| Public pins | `basedef/<base>.pins.yml` | `basedef/shop-prod.pins.yml` for this example |
| Dotenv | `basedef/secrets-common` then `basedef/secrets` | `basedef/secrets-common` then `basedef/secrets.prod` |
| Hooks | `basedef/hooks/` | Same directory |
| Relative build paths | Current working directory | Same working directory, not `config/` |

A `.yaml` Manifest selects a `.prod.yaml` overlay. A missing requested overlay is an error. Anchors are local to one file, so `*runtime` cannot be used in `app.prod.yml`. `secrets.env_file` overrides the normal dotenv lookup with a single explicit file. A distinct Base name doesn't change named Docker volumes, bind paths, image repositories, external databases or domains. Review each of those separately.

## Use command aliases without a shell

An alias is a list of arguments for one built-in command. Quote numbers and booleans so they remain strings. Additional arguments follow the expansion. No shell, pipeline or command substitution runs implicitly. You cannot chain Manifest aliases.

In this example these commands contact enrolled Hosts and require read access:

```sh
basedef -c config/app.yml -d prod --host b recent --grep timeout
basedef -c config/app.yml -d prod canary
```

The first runs `logs api --lines 100 --grep timeout` on `b`. The second expands to `status api --tag canary`, which also selects `b`. `canary` doesn't exist in the staging Manifest. A conflicting `--site` or `--host` still intersects with the expansion. Avoid specifying the same single-valued option twice.

Since v0.2.1, `basedef where-api -c config/app.yml -d prod --host b` also selects the production definition. For an `exec` alias, put selectors **before the alias**: flags after the executable belong to the program, including `psql -c` and `psql -d`. Review alias definitions and [hooks](hooks.md) in an unfamiliar checkout before running them.

## Promote the same image

After independent enrollment, secrets setup and approval in each Base, promote a registry tag without rebuilding it. The production example starts with just `b`:

```sh
basedef -c config/app.yml -d prod --host b deploy api -P --version v42 --skip-apply
basedef -c config/app.yml -d prod --host b status api
basedef -c config/app.yml -d prod --host b service releases api
```

Verify the application, then target `a` with the same explicit tag. Here `--skip-apply` keeps the installed settings; without it, an operator Deploy applies the overlay to the selected Hosts. Apply the reviewed overlay to all affected Hosts first, including callers affected by placement changes. For a safe promotion and rollback plan, see [rollouts](rollout.md).
