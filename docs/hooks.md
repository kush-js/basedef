# Run checks and notifications with hooks

[Docs](README.md) · [Builders](builders.md) · [Rollouts](rollout.md) · [Control and CI](control-and-ci.md)

How can you stop an unapproved API Release before the first Host pulls it? Put the check in `pre-deploy`. To prevent the image from being **published** in the first place, run the check earlier, in `pre-build` or in your build pipeline.

## Activate a hook

The CLI looks in `basedef/hooks/` under the directory where you run basedef. It doesn't switch directories for `-c` or `-d`. The scripts run on the workstation or CI runner, not in the agent, remote builder or Service container.

On Linux and macOS, `basedef init` creates executable `pre-build.sample`, `pre-deploy.sample` and `post-deploy.sample` files in a new project. Samples are inactive. To try a notification, review the sample, then, if there is no existing `post-deploy`, run:

```sh
cp -i basedef/hooks/post-deploy.sample basedef/hooks/post-deploy
chmod +x basedef/hooks/post-deploy
```

The sample prints the Base, workload and Release. For an existing project without samples, create `basedef/hooks` and save the scripts below under their exact names. Don't rerun `init` over an existing Manifest.

A missing hook is skipped. An existing hook that can't run **fails** the command. Use a shebang, Unix line endings and an interpreter available on the runner. Preserve the executable bit in version control. Disable a hook by moving it to an unused name such as `pre-deploy.disabled`, not by clearing its execute permission.

### Windows PowerShell

`basedef init` writes `pre-build.ps1.sample`, `pre-deploy.ps1.sample` and `post-deploy.ps1.sample`. Review a sample, remove the `.sample` suffix and make sure local policy permits executing the script. For example:

```powershell
Rename-Item basedef/hooks/post-deploy.ps1.sample post-deploy.ps1
```

Windows uses `powershell.exe -NoProfile -NonInteractive -File` for an active `.ps1` hook. In PowerShell, read `$env:BASEDEF_BASE`, `$env:BASEDEF_SERVICE` and `$env:BASEDEF_RELEASE`. Exit nonzero to stop the command. Without a `.ps1` hook, an existing extensionless hook runs via `sh` on PATH, so a shared repository can retain its shell scripts. Missing interpreters and failed scripts stop the operation rather than silently skipping the hook. On Unix, only extensionless hooks are active.

## What a hook receives

The CLI invokes the executable directly with no hook arguments, waits for it to exit and passes through its output. It inherits the operator's working directory and environment, with three values set by basedef:

- `BASEDEF_BASE` is the merged Manifest's Base name, not the `-d` argument. In the [example](examples/basedef.yml) it's `inference-demo`; the [production overlay](examples/basedef.prod.yml) changes it to `inference-prod`.
- `BASEDEF_SERVICE` is the workload key, including for accessories. Redis gets `redis`, not its Callsign `cache`.
- `BASEDEF_RELEASE` is the selected version, such as `v42` or `7-alpine`, not the full image path. For a digest pin it's the digest after `@`.

There is no supplied Host list, replica number, destination or Manifest path. Changes to a script's environment don't change the parent CLI. Dotenv files aren't exported into hooks, but exported CI tokens and other operator variables may already be present. Never dump the environment or enable shell tracing around credentials. Review hook code before running a privileged checkout.

## Reject the wrong Release before Deploy

Save this as `basedef/hooks/pre-deploy`. It requires an exact Base and Release match for `api`, including on a prebuilt Deploy. It deliberately leaves other workloads alone. `APPROVED_API_BASE` and `APPROVED_API_RELEASE` are inputs you supply, not built-in variables.

```sh
#!/bin/sh
set -eu
[ "$BASEDEF_SERVICE" = api ] || exit 0

if [ "${APPROVED_API_BASE:-}" != "$BASEDEF_BASE" ] ||
   [ "${APPROVED_API_RELEASE:-}" != "$BASEDEF_RELEASE" ]; then
  printf 'Refusing unapproved API Release %s on %s\n' \
    "$BASEDEF_RELEASE" "$BASEDEF_BASE" >&2
  exit 1
fi
```

Test the refusal by invoking the script directly. This should exit with status 1 without building or contacting a Host:

```sh
chmod +x basedef/hooks/pre-deploy
BASEDEF_BASE=inference-demo BASEDEF_SERVICE=api BASEDEF_RELEASE=v42 \
  APPROVED_API_BASE=inference-demo APPROVED_API_RELEASE=v41 \
  basedef/hooks/pre-deploy
```

After approval, with the example installed and `v42` already published, this invocation actually deploys to `edge`:

```sh
APPROVED_API_BASE=inference-demo APPROVED_API_RELEASE=v42 \
  basedef --host edge deploy api -P --version v42 --skip-apply
```

In CI, source those inputs from a protected approval step. A developer can change or omit a local script. Use [Host authorization](control-and-ci.md) and protected registry tags for enforcement. Matching a mutable tag doesn't prove the image bytes are unchanged.

## Check source before publishing

For a repository that requires clean builds, save this as `basedef/hooks/pre-build` and make it executable. Commit the hook itself before trying the check.

```sh
#!/bin/sh
set -eu
changes=$(git status --porcelain)
if [ -n "$changes" ]; then
  printf 'Refusing to build %s from a dirty checkout\n' "$BASEDEF_SERVICE" >&2
  exit 1
fi
```

The CLI has already selected the version when `pre-build` starts. This check still runs with an explicit `--version`, which otherwise bypasses Git-based version selection. It covers the whole checkout and fails if Git can't inspect it. It also affects `build dev`. It won't run for `deploy -P`, so don't rely on it to approve a prebuilt image.

## Count invocations and handle failure

**Apply precedes the hooks.** A normal `deploy` applies the full Manifest and required dotenv values once before any `pre-build` or `pre-deploy` hook. A failing hook cannot prevent or undo those changes. If the hook should guard only a code rollout, use `--skip-apply` and approve configuration separately.

There are three events, each at most once **per selected workload per invocation**, not per Host or replica:

1. `pre-build` runs before automatic registry login and Buildx. `build dev`, `build push` and `build deliver` run this hook only. `build pull` runs none.
2. `pre-deploy` runs after any build and push, before the first Host batch for that workload. It also runs for `redeploy`, `deploy -P`, `--local-image` Deploys and Service or accessory `boot` and `reboot`.
3. `post-deploy` runs only after **all** Host batches for that workload succeed, including drain, stop and pruning where applicable. It isn't a failure handler. Rollback, `start`, `stop`, `restart`, removal and `manifest apply` trigger none of these hooks.

Without a Service argument, `basedef deploy` finishes `api` before starting `inference` in the example. A nonzero exit stops the command and skips later work. A failed `pre-deploy` may leave a pushed image; a failed `post-deploy` leaves the new Release installed. A Host failure can leave mixed versions without a `post-deploy` notification. Inspect [Status and Release history](operations.md#recover-a-partial-rollout) before retrying. Separate canary and promotion invocations run separate hooks, so make notifications safe to repeat.

`setup api` has already enrolled and applied to selected Hosts before deployment hooks run. With all example Hosts selected it boots `redis` and runs its deployment hooks before building `api`. A guard on `api` can't undo that work. A Deploy-only CI credential also can't run `status` from a hook; use a separate reader or an application check with its own timeout.

## Keep database migrations separate

A hook isn't a once-only migration runner. Retries, multiple Services and canaries can repeat it. Run schema changes as a separately authorized, serialized step with a database-side migration record. If using `service exec`, select one Host and remember it runs on the first **current** replica, not an unstarted candidate. Before the first Deploy there may be no replica at all.

Apply backward-compatible schema additions first. Keep old and new Releases working while Hosts roll, verify the new application, then remove obsolete schema only after the rollback window. Rolling back an image doesn't undo a migration.
