# Project layout and environment selection

[Docs](README.md) · [Initialize a Base](project.md) · [Manifest reference](manifest.md) · [Destinations](destinations.md)

Run basedef from the repository root. In v0.3.0 the default Manifest is `basedef/basedef.yml`. Choose **one** meaning for `basedef/basedef.prod.yml`:

- **Independent Manifest:** `--manifest basedef/basedef.prod.yml` reads that file alone. Use this when production should inherit nothing from development.
- **Destination overlay:** `-d prod` reads `basedef/basedef.yml` first and merges `basedef/basedef.prod.yml` into it. Use this when most settings are shared.

Don't use the same file for both. Even a complete production Manifest can inherit unwanted development Hosts or Services if you load it as an overlay.

## Two independent Manifests

In a new checkout, you can create both starters before editing them:

```sh
basedef init
basedef --manifest basedef/basedef.prod.yml init
```

The second command is optional. It creates a separate starter, not a copy of your edits or a production dotenv file. `init` refuses to overwrite an existing Manifest. If you already have a v0.2.x project, [migrate it instead](#migrate-an-existing-project).

Save this development Manifest as `basedef/basedef.yml`:

```yaml
base: shop-dev
hosts:
  edge: {address: local}
secrets: {env_file: basedef/secrets.dev}
services:
  web:
    hosts: [edge]
    artifact: nginx:alpine
    port: 80
accessories:
  postgres:
    hosts: [edge]
    artifact: postgres:16-alpine
    port: 5432
    volumes: [shop-dev-pg16:/var/lib/postgresql/data]
    env:
      secret: [POSTGRES_PASSWORD]
```

Save this complete production Manifest as `basedef/basedef.prod.yml`:

```yaml
base: shop-prod
hosts:
  edge: {address: deploy@prod.example.org}
secrets: {env_file: basedef/secrets.prod}
services:
  web:
    hosts: [edge]
    artifact: nginx:alpine
    port: 80
    replicas: 2
accessories:
  postgres:
    hosts: [edge]
    artifact: postgres:16-alpine
    port: 5432
    volumes: [shop-prod-pg16:/var/lib/postgresql/data]
    env:
      secret: [POSTGRES_PASSWORD]
```

Validate both locally:

```sh
basedef manifest check
basedef --manifest basedef/basedef.prod.yml manifest check
```

Expect `shop-dev: valid Manifest` and `shop-prod: valid Manifest`. Neither check contacts a Host or verifies secret values. `-c` is short for `--manifest`: `basedef -c basedef/basedef.prod.yml manifest check` runs the same production check. Repeat the selector on every production command.

The `.prod.yml` suffix **doesn't select a destination**. Without `secrets.env_file`, setup and Apply would use `basedef/secrets-common` then `basedef/secrets` for both environments. Here each `env_file` selects only the named file, relative to the repository root. Before setup, replace the example SSH address and privately set a different `POSTGRES_PASSWORD` in each [dotenv file](secrets.md). Keep both files owner-only (`0600`) and ignored by Git and Docker. Separate Base names don't isolate explicitly named Docker volumes, so the [PostgreSQL volumes](accessories.md) differ too.

## A shared Manifest with an overlay

Use a separate checkout for this alternative. Start with the development YAML above as `basedef/basedef.yml`, **omitting the entire `secrets:` line** so the default dotenv lookup applies. Save only this fragment as `basedef/basedef.prod.yml`:

```yaml
base: shop-prod
hosts:
  edge: {address: deploy@prod.example.org}
services:
  web: {replicas: 2}
accessories:
  postgres:
    volumes: [shop-prod-pg16:/var/lib/postgresql/data]
```

```sh
basedef manifest check
basedef -d prod manifest check
```

The first validates `shop-dev`. The second validates `shop-prod`, inheriting both images and replacing the volume list. For setup or Apply, both read `basedef/secrets-common` first. Development then reads `basedef/secrets`; production reads `basedef/secrets.prod` **instead**. Keep `POSTGRES_PASSWORD` in the environment-specific files. An inherited `env_file` would override this selection even with `-d prod`.

## Paths shared by both workflows

- Public enrollment pins follow the effective Base: `basedef/shop-dev.pins.yml` or `basedef/shop-prod.pins.yml`. Review and commit them with the YAML.
- Both environments share [hooks](hooks.md) in `basedef/hooks/`. For example, `basedef/hooks/pre-deploy` can check `BASEDEF_BASE` to distinguish environments.
- Neither selector changes directories. Git, `.gitignore` and `.dockerignore` stay at the repository root. For [builds](builders.md), the default context `.` is the repository, not `basedef/`. Relative context and Dockerfile paths start at the working directory.

## Migrate an existing project

v0.3.0 doesn't move v0.2.x files automatically or fall back to the old layout. Pause CI and builds while moving files. Keep existing Base names and volume names unchanged.

1. **Protect secrets before moving anything.** Add `basedef/secrets*` to both root ignore files, keeping `.basedef/secrets*`, `*.key` and existing exclusions. Check custom dotenv paths, nested contexts and Dockerfile-specific ignore files too. Ignore rules don't protect files already tracked by Git. Don't ignore the whole `basedef/` directory.
2. Create `basedef/` and `basedef/hooks/`. Move only the project files below, one at a time. If a destination exists, stop and reconcile it privately rather than overwriting it.

| Old project path | New path |
| --- | --- |
| `basedef.yml` and each `basedef.<destination>.yml` | Same filenames under `basedef/` |
| `.basedef/<base>.pins.yml` | `basedef/<base>.pins.yml` for every Base, contents unchanged |
| `.basedef/hooks/<name>` | `basedef/hooks/<name>`, preserving executable bits and sample suffixes |
| `.basedef/secrets`, `.basedef/secrets-common`, `.basedef/secrets.<destination>` | Same filenames under `basedef/`, including ignored files on each operator or CI runner |

**Never move or delete `.basedef/` wholesale.** Even when the project root is `$HOME`, leave `$HOME/.basedef/controller.key` private and in place. Never stage it or send it to a builder.

Update explicit `env_file` paths, hook scripts, CI file provisioning and Manifest selectors. Check that secrets remain ignored and owner-only. Run `basedef manifest check` and the appropriate production check above before resuming CI. Verify the expected Base and [public pins](control-and-ci.md) before contacting any Host.
