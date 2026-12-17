# Registry access for builders and Hosts

[Docs](README.md) · [Builders](builders.md) · [Secret sources](secrets.md) · [Control and CI](control-and-ci.md)

Why can CI push `api:v42` while the `api` Host can't pull it? There are three separate permissions: the builder writes to the registry, the operator requests a Deploy, and the Host reads from the registry. A successful push tests only the first. Give the builder a writer account and the Hosts a separate read-only account.

## Configure private pulls

Start with the [example Manifest](examples/basedef.yml) as `basedef/basedef.yml`, substituting your repositories and enrolled Hosts. Add this block at the top level, alongside `services`:

```yaml
registry:
  server: registry.example.org
  username: deploy-pull
  password: dotenv://REGISTRY_PULL_PASSWORD
```

The Manifest has one registry credential. `server` is a hostname with an optional port, without a scheme, path or trailing slash. It never prefixes or rewrites `artifact`. The agent compares the part of the image **before the first slash** to `server` exactly.

- `registry.example.org/team/api` on Host `api` and `registry.example.org/team/inference` on Host `inference` both match. Grant the account read access to both repositories. All matching repositories share this identity; it isn't scoped by a path such as `team/`.
- The `redis:7-alpine` accessory on `db` doesn't match. Its pull receives no credentials from this block. Neither would `team/api` or `mirror.example.org/team/api`.
- For a registry on port 5443, use `server: registry.example.org:5443` **and** `artifact: registry.example.org:5443/team/api` for the API. The `:5443` is part of the server, not a Release tag. Change every intended repository and builder login to match.

For the original hostname, store `REGISTRY_PULL_PASSWORD` alongside `SESSION_KEY` in the operator's private `basedef/secrets`. Keep that file out of Git and Docker builds. An administrator can now review and install the configuration:

```sh
basedef manifest check
basedef manifest
basedef manifest apply
```

Apply sends the **whole** Manifest to selected agents and can reconcile infrastructure. Review unrelated edits first. Dotenv values are scoped per Host: in this example `api` and `inference` receive the registry value; `db` doesn't. The agent stores its private [dotenv snapshot](secrets.md) and resolves the password for each matching pull. It supplies authentication to the Docker Engine for that request, not to the Service environment. A login in a laptop or Host user's shell is not the agent's credential.

## Keep push credentials on the builder

For the split accounts above, use the builder's Docker credential helper, CI registry integration or an interactive Docker login. This example prompts for the writer's credential, then publishes a new tag without contacting agents:

```sh
docker login --username release-writer registry.example.org
basedef build push api --version v42
```

Use the same Docker client configuration for login and Buildx. The writer may also need access to private base images and a separate [build cache](builders.md). Don't give the Hosts write access to fix a cache export failure.

### When basedef runs Docker login

`basedef registry login` is an explicit **local** login as `registry.username`. It passes the password over stdin to Docker. With the example it would install the **pull** account on the workstation, potentially replacing the writer. Only run it when you want that identity there. `--host api` doesn't make it a remote login.

- `dotenv://NAME` reads the operator's file, respecting `-d` and `secrets.env_file`. For example, `basedef -d prod registry login` uses the production overlay and, by default, `basedef/secrets-common` then `basedef/secrets.prod`.
- `env://NAME` reads an exported **operator** variable for login. For a Host pull the same reference reads the **agent's** environment, which is provisioned separately.
- Other [Host secret sources](secrets.md) can supply a pull password but aren't supported by `registry login`. Authenticate Docker independently.

There is also **automatic login**. After `pre-build`, before each build that pushes, basedef logs in if the configured password is `env://NAME` and that variable is present in the operator process. This check doesn't require the Service's repository to match `registry.server`. It doesn't run for `dotenv://`, `build dev` or prebuilt Deploys. With separate accounts, keep that pull variable unset in the build job. In particular, exporting it for `setup --env NAME` can also change the builder login if `setup` builds a Service.

## Test a pull without switching traffic

Once `v42` exists, check the installed references as an administrator, then ask the Host to fetch the image:

```sh
basedef --host api secrets check
basedef --host api build pull api --version v42
```

`secrets check` resolves all applicable references on `api`; it doesn't ask the registry to accept them. `build pull` requires Deploy access, writes to the Host image store and creates no Release. The CLI prints its local image selection, but the agent constructs the actual image from the **installed** repository and requested version. If the repository changed, compare against the last approved Apply. `deploy api -P --version v42` will pull again.

## Identify the failing step

The agent deliberately omits registry error bodies. A Docker pull stream can produce only `failed to pull …; check registry credentials, tag and platform`. Use the registry's access records and an authorized reader to narrow it down:

```sh
docker buildx imagetools inspect registry.example.org/team/api:v42
```

- **Final 401 or access denied:** an initial [authentication challenge](https://docs.docker.com/reference/api/registry/auth/) can be normal. If the retry fails, verify the exact server and port, account, token expiry and repository permissions. Check the identity used at the failing step, not just the one used for inspection.
- **404 or unknown manifest:** verify repository, case, tag or digest under an account with read access. Was the tag actually pushed, or only loaded with `build dev`? Check for a Git or dirty suffix. Don't assume private content is missing until access is confirmed.
- **No matching platform:** compare the published platforms with the **Server** OS/Arch from `docker version` on the target Engine, not the CI client's CPU. Publish a new tag covering the missing architecture or correct a single-platform digest pin.
- **No registry request:** check Host selection, control authorization, locks, secret resolution, DNS, TLS trust and egress from the failing machine. `localhost` on a remote Engine isn't your laptop.

## Rotate one account at a time

For a pull rotation, keep the old credential valid while provisioning the new one. Update the dotenv file and repeat Apply, or [refresh the configured source](secrets.md#rotate-and-verify). A changed username or reference also requires Apply. Test `build pull` for each affected repository and Host with a known tag before revoking the old credential. A pull-only password change doesn't require recreating running containers. If the test fails, restore the prior source and refresh it before retrying.

Rotate the writer in Docker or CI independently and verify the next authorized push. `basedef registry logout` removes the local Docker login for the configured server, even if it was the writer. It neither updates Host snapshots nor revokes a token at the registry.
