# Environment variables and files

[Docs](README.md) · [Secret references](secrets.md) · [Deadbolt and 1Password](secret-providers.md) · [Services](services.md)

Suppose two Services share a logging level, only the API should get a signing key, and Redis needs neither. Put shared defaults in top-level `env`. Put everything else on the workload that uses it. Choose separately **where a value comes from** and **how the container receives it**.

## Choose the delivery method

| Manifest key | What the workload gets | Suitable for |
| --- | --- | --- |
| `env.clear` | Ordinary environment variables with literal string values | Log level, region, private connection hostname |
| `env.secret` | Environment variables resolved from references when a Release is created | Applications that read a token or password from their environment |
| `env.files` | Read-only files named `/run/secrets/NAME` | Applications that accept a file path, multiline signing keys and certificates |

These are runtime settings, not Docker build arguments. `env.secret` is **not** Docker Swarm secrets: Docker administrators can inspect container environment values. File delivery avoids placing the value in the workload environment, but a process with permission to read the file or control Docker can still read it.

## Work through the effective values

The following is a complete example. It uses an existing API image that can run as UID 1000 and understands `SIGNING_KEY_PATH`. Replace the image references and SSH destinations before deployment. The worker has a separate image; the Redis cache is illustrative and must not hold real data without application authentication and persistence.

```yaml
base: accounts
hosts:
  edge: {address: deploy@edge.example.org}
  jobs: {address: deploy@jobs.example.org}
  data: {address: deploy@data.example.org}
env:
  clear:
    LOG_LEVEL: info
    METRICS_ENABLED: "true"
  secret:
    METRICS_KEY: dotenv://DEFAULT_METRICS_KEY
services:
  api:
    hosts: [edge]
    artifact: registry.example.org/accounts/api:v42
    user: "1000:1000"
    port: 3000
    health: {path: /health}
    env:
      clear:
        LOG_LEVEL: warn
        SIGNING_KEY_PATH: /run/secrets/SIGNING_KEY
      secret:
        METRICS_KEY: dotenv://API_METRICS_KEY
        SESSION_KEY: dotenv://SESSION_KEY
      files:
        SIGNING_KEY: file:///state/credentials/signing.pem
  worker:
    hosts: [jobs]
    artifact: registry.example.org/accounts/worker:v42
accessories:
  cache:
    hosts: [data]
    artifact: redis:7-alpine
    callsign: cache
    port: 6379
```

| Workload | Effective settings | Operator dotenv keys needed on its Host |
| --- | --- | --- |
| `api` | `LOG_LEVEL=warn`, metrics enabled, API-specific metrics key, session key, signing key path and file | `API_METRICS_KEY`, `SESSION_KEY` |
| `worker` | `LOG_LEVEL=info`, metrics enabled and the default metrics key | `DEFAULT_METRICS_KEY` |
| `cache` | No inherited application variables or files | None |

Service entries replace inherited entries **within the same map**. The API's override prevents `DEFAULT_METRICS_KEY` from being sent to `edge`. Don't define a variable as both clear and secret, even across scopes. A top-level variable is not a fallback that an accessory can request by omission.

`SIGNING_KEY_PATH` is just an application setting. The key under `files` becomes the filename. The source `file:///state/credentials/signing.pem` is a regular text file you must provision **inside the agent on `edge`**. It is neither a path in your checkout nor the application's own mount. Use a vault reference instead if your operator cannot securely provision that file.

## Pick one syntax for each secret map

When every value in a map comes from the operator's dotenv file, the API's `env.secret` above can be shortened to:

```yaml
secret: [METRICS_KEY:API_METRICS_KEY, SESSION_KEY]
```

`DESTINATION:SOURCE` has **no space** after the colon. A bare `SESSION_KEY` means `SESSION_KEY:SESSION_KEY`. Don't put `env://TOKEN` in this list; use a mapping to mix adapters. `env.files` always uses a mapping. Reference keys use names such as `API_KEY`, not shell assignments or paths.

`dotenv://NAME` reads the operator file for Apply. `env://NAME` reads the **agent's** environment. A value exported only in a CI build does not populate the agent. See [secret source lookup](secrets.md#start-with-an-env-file) for destination files, `secrets.env_file` and precedence. Quote boolean-like and numeric clear values as strings. Don't rely on shell evaluation of the YAML.

## Apply and check in stages

1. Prepare only the required keys in the operator's private `.basedef/secrets` and protect them from Git, Docker builds and terminal logs. Have the agent-local signing file ready after enrollment. For a destination, supply the destination-specific files instead.
2. On enrolled Hosts with their verified pins, review and apply the Manifest. Check one Host's references at a time if you need to isolate a failure.

```sh
basedef manifest check
basedef manifest apply
basedef --host edge secrets check
basedef --host jobs secrets check
```

The CLI reads operator dotenv files only when a selected Host needs values. A required missing or empty key fails preflight. A malformed entry in a file being read can fail parsing even if that key isn't requested. The agent stores its own private plaintext snapshot. Keep backups protected. A global registry, Wire or ingress reference may require other keys for that Host; the table above assumes none.

`secrets check` resolves the installed references but doesn't authenticate to your application. To deploy the tagged images after approval, run `basedef deploy api -P` and `basedef deploy worker -P`. Check their Status. If the API image contains `sh`, this command checks availability **without printing values**:

```sh
basedef --host edge service exec api sh -ec 'test -n "$SESSION_KEY" && test -s "$SIGNING_KEY_PATH" && test -r "$SIGNING_KEY_PATH"'
```

A successful, silent command means the first current replica on that Host has a nonempty variable and readable, nonempty file. It doesn't validate the key format or every replica. Test an application operation that actually uses the key. Avoid dumping `env`, files or unfiltered Docker metadata.

## Rotate or remove a value

- **File secret ownership:** new Releases get a separate secret volume. Files use mode `0400` and the numeric UID from `user` (default 0). If the image itself switches to a non-root account, specify the correct numeric UID; an image username isn't enough. Don't mount a second volume over `/run/secrets`.
- **New value, same name:** update the source, refresh the [agent snapshot or provider](secrets.md#rotate-and-verify) and recreate the affected workload. A Docker restart reuses the original environment and volume. Replacing an agent doesn't refresh existing application containers either.
- **Removing access:** check for inherited values, remove the effective reference, apply and recreate consumers. Old retained containers or secret volumes may still hold previous values. Revoke the old credential at the issuer after verifying new access. A rollback resolves today's references, not the credentials that existed when the old image was built.

For registry, TLS and transport credentials, the consumer may be the agent or a helper rather than an application. Follow the [registry](registry.md), [certificate](certificates.md) or [Wire](networking.md) procedure instead of rolling unrelated Services.
