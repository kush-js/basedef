# Development and verification

[Docs](README.md) · [Architecture](architecture.md) · [Agent skill](agent-skill.md)

## Build and run from a checkout

Use a current stable Rust toolchain with Cargo, `rustfmt`, a native C toolchain and Git on Linux, macOS or Windows. Windows releases use MSVC; macOS builds need the Xcode Command Line Tools. `Cargo.lock` is committed. See [installation](getting-started.md#build-the-cli) for static builds.

```sh
cargo build --locked
./target/debug/basedef --help
./target/debug/basedef -c docs/examples/basedef.yml manifest check
./target/debug/basedef -c docs/examples/basedef.yml -d prod manifest check
./target/debug/basedef -c docs/examples/three-host.yml manifest check
```

For custom test Manifests, work in a separate directory so `basedef/` files, hooks and build paths cannot accidentally point at a real application. Do not use a production Docker Engine as a test fixture.

### Bundle offline bootstrap on desktop

There is one Cargo binary target. On each enrolled Host, the same Linux executable runs in the agent and Switchboard containers. Ordinary desktop source builds support registry-based enrollment. The official macOS and Windows releases additionally embed both Linux Docker imports so the same single executable works offline. Neither a VM helper nor a separate `basedef-agent` executable is installed.

To reproduce that packaging, use the **same revision** to build static Linux musl binaries for x86-64 and ARM64 on native Linux builders. In the directory holding each `basedef` binary, run this with `arch=amd64` or `arch=arm64` as appropriate:

```sh
tar --owner=0 --group=0 --mode=0755 --mtime=@0 -cf - basedef | gzip -n -9 > "linux-$arch.tar.gz"
```

Collect the two trusted archives in `bundles/` on the build machine. Set `BASEDEF_BUNDLE_DIR` to its absolute path, then run `cargo build --release --locked --features bundled-agents`. The archives are **build inputs**, not additional operator downloads. The CLI streams the selected payload directly to Docker and verifies its version before granting access to the Docker socket.

## Build the static docs

Use Node.js 24 and npm. The Astro project lives in `site/`. Edit the Markdown in `docs/`, not the generated HTML. For a new guide, also add its filename and navigation label to `site/src/guides.ts`. Keep the YAML under `docs/examples/`; the website renders and serves those same files.

```sh
cd site
npm ci
npm run build
npm run preview
```

The build generates HTML, diagrams, a Pagefind search index, both installers and downloadable examples in `site/dist/`. No server, Pages Functions or Worker is needed. Use `npm run dev` while writing and the production preview to test search.

To add a guide, use one `#` title and `##` sections for the on-page contents. Link to sibling Markdown files with relative paths, including anchors when needed. The site rewrites those links at build time. The navigation order also determines the previous and next guides. Check both the expanded desktop section and the mobile **Browse guides** menu.

The [application examples](examples.md) and [three-Host lab](multi-host.md) embed their linked YAML on the site. Keep the downloadable files authoritative. Test new examples locally with `manifest check`, merging fragments into the documented starting configuration. For live exercises use an isolated Engine and follow the cleanup steps in each walkthrough.

## Publish a CLI release

Update the version in `Cargo.toml` and `Cargo.lock`, review the changes, and push the tested commit to `main`. For an **unpublished** version, derive the tag from Cargo using `jq` and push it from that commit:

```sh
tag=$(cargo metadata --locked --no-deps --format-version 1 | jq -er '"v" + .packages[0].version')
git tag "$tag"
git push origin "$tag"
```

The [release workflow](../.github/workflows/release.yml) runs on `v*` tags. It rejects tags that don't match Cargo. Native Linux x86-64 and ARM64 runners build the static executables and prepare the two compressed Docker imports. Intel and Apple silicon macOS runners and AMD64 and ARM64 Windows runners then build and test their own single-file CLIs. Each platform tests installation from a private local mirror before publication. Both Windows PowerShell and PowerShell 7 are covered. The publish job uses `GITHUB_TOKEN` with `contents: write` and `packages: write`.

For a pre-release check, dispatch the workflow with the branch as `--ref` and no `tag` input. This builds and tests native artifacts without publishing a GitHub Release or registry image.

The [agent image](../.github/agent.Dockerfile) contains only `/basedef` from the verified archives. The job publishes `ghcr.io/kush-js/basedef:<tag>`, checks the platform index and compares both image executables byte-for-byte with their release binaries. The main repository also tests upgrading a disposable offline agent to the published image. It then creates the [GitHub Release](https://github.com/kush-js/basedef/releases) with six `.gz` archives, their SHA-256 checksums and `VERSION`. Only the Linux executables are included in the agent image. Only the latest stable release promotes its verified image index to `latest`. Prereleases such as `-rc.1` get a versioned tag only.

On first publication, GitHub makes personal packages private even when the repository is public. An owner must [change the package visibility](https://docs.github.com/en/packages/learn-github-packages/configuring-a-packages-access-control-and-visibility#configuring-visibility-of-packages-for-your-personal-account) to make anonymous pulls work. This is irreversible. Verify a clean unauthenticated pull separately from the workflow's authenticated checks.

If an existing tag has no workflow run and no release, use `gh workflow run release.yml --ref main -f tag="$tag"` with `tag` set to that unpublished tag. This still builds the tagged source, not the current branch. Don't move a published tag. To backfill **only** the image for a published version, run `gh workflow run release.yml --ref main -f tag=v0.5.0 -f image_only=true` with the intended tag. That mode reuses the release archives and does not update `latest` or change GitHub Release files.

Never commit built executables or publish them to Pages. The installer resolves GitHub's latest stable release once, then fetches both the checksum and archive from that tag. New CLI releases don't require a website deployment.

## Publish the website

Cloudflare Pages serves the static guides, examples, `install.sh` and `install.ps1` on [basedef.sh](https://basedef.sh). To replace production, run these commands from the repository root with an authenticated Wrangler CLI:

```sh
npm --prefix site ci
npm --prefix site run build
npx wrangler pages deploy site/dist --project-name basedef --branch main
```

## Fast checks

```sh
cargo fmt --check
cargo test --locked --all-targets
./tests/installer.sh
```

After Cargo dependencies are cached, the ordinary suite needs no live cloud account or Docker daemon. It exercises local files, CLI subprocesses and loopback networking. Docker-dependent Rust tests are explicitly ignored in this run. To narrow a change:

```sh
cargo test --locked --test cli
cargo test --locked --test automation --test output
cargo test --locked --bin basedef secrets::
cargo test --locked --bin basedef control::
cargo test --locked --bin basedef wire::
cargo test --locked --bin basedef tls::
basedef --manifest docs/examples/upstream.yml manifest check
```

## Docker checks

Use a disposable local Linux Engine at `/var/run/docker.sock`. Both the agent and Switchboard mount that socket. The integration runner targets that socket even if a different context is active. You need Bash, Docker CLI and Buildx, `jq`, OpenSSL, `timeout`, `ldd`, tar and ordinary Linux core utilities. Allow image pulls if not cached. The scripts use private networks and ephemeral loopback ports and create real images, containers and volumes.

```sh
./tests/all.sh
```

The runner executes the regular tests and the opt-in checks below. Do not run all ignored tests with one bare `--ignored`: the ACME tests need their harness and isolated CA.

| Entry point | What it demonstrates |
| --- | --- |
| `tests/cli.rs` | Project scaffolding, remote setup approval, CLI parsing, destinations and aliases, hook failures, secret redaction and denied access. |
| `cargo test --locked --test automation` | JSON and JSONL framing, local plans, aliases, validation, approval and stdin handling with no live Hosts. |
| `cargo test --locked --test output` | CLI output files, failures and OTLP transport with isolated local credentials. |
| `cargo test --locked --test telemetry -- --ignored` | Application stdout/stderr, Docker log reads and driver options, credential rotation, opt-out, replica replacement and agent restart against a private OTLP receiver. Requires cached `nginx:alpine`. |
| `tests/installer.sh` | Offline installation using local test archives, checksum and version failures, and preservation of an existing executable. Requires Bash, a C compiler, curl, gzip and `sha256sum` or `shasum`. |
| `tests/installer.ps1 -Binary path\to\basedef.exe` | Windows-only local mirror, hashes, version selection, invalid archive and replacement protections. Run with both Windows PowerShell 5.1 and PowerShell 7. |
| `cargo test --locked --bin basedef -- --ignored --exact ingress::tests::docker_haproxy ingress::docker_tests::docker_proxy_switch` | Real proxy configuration, SNI, ALPN and forwarding, reload, certificate swap, engine handoff, rollback and private connector-origin behavior. Have both proxy images available. |
| `cargo test --locked --bin basedef -- --ignored --exact ingress::upstream_tests::docker_haproxy_iroh_upstream_only` | A real HAProxy across two independent local iroh peers, including health failure and re-entry. Requires Linux Docker and `haproxy:3.4-alpine`. |
| `BASEDEF_BIN=/path/to/basedef ALDERSON_IMAGE=… ./tests/alderson.sh` | Caddy and HAProxy in front of an echo app. Exercises a real [Alderson image](ingress.md#experimental-alderson), shadow and enforce modes, missing or slow scorer, and cleanup. Use a disposable Linux Engine with TCP 443 free, a static basedef binary, and cached Alderson, Caddy, HAProxy and `python:3.13-alpine` images. |
| `./tests/acme.sh` | Let's Encrypt's Pebble test CA, not the public service. Exercises the agent challenge responder and Caddy issuance, storage reuse and renewal. |
| `./tests/upgrade.sh` | Local agent swaps, identity checks, preserved environment, an open Redis connection and fresh Wire lookups and calls during upgrade. Requires cached `nginx:alpine` and `redis:7-alpine`. |
| `BASEDEF_BIN=/path/to/basedef IROH_RELAY_BIN=/path/to/iroh-relay ./tests/private-iroh.sh` | Private HTTPS relay control, scoped CI `deploy -P`, federated Redis traffic and temporary laptop access on internal Docker networks. Includes an unreachable relay, TLS trust checks and pin-preserving re-enrollment. Requires a static Linux basedef build, the [official static iroh-relay v1.7.0](https://github.com/n0-computer/iroh/releases/tag/v1.7.0), curl, and cached `nginx:alpine`, `redis:7-alpine` and `registry:2` on a rootful local Engine. |
| `./tests/health.sh` | Live replica restart, automatic rollback, repeated setup, accessory isolation and maintenance locks on a disposable local Engine. |
| `./tests/docker.sh` | Registry push and prebuilt pull, private DNS, secrets, health gating, lock refusal, rollback, pruning, Host replacement and accessory lifecycle. Requires the built debug CLI and the nginx and Redis images. `BASEDEF_BIN` can select another Linux build when running this script directly. |

On interruption, inspect resources from that run and remove only what it created. Do not use `docker system prune`. Local tests do not establish public DNS reachability, a working Cloudflare account, live GitHub OIDC issuance, a real vault sync or connectivity between physical sites. Verify those in an isolated environment before a production rollout.

## Source map

| Topic | Entry points |
| --- | --- |
| CLI and Manifest | [cli.rs](../src/cli.rs), [manifest.rs](../src/manifest.rs) |
| Bootstrap, control and permissions | [host.rs](../src/host.rs), [upgrade.rs](../src/host/upgrade.rs), [control.rs](../src/control.rs), [auth.rs](../src/control/auth.rs), [github.rs](../src/control/github.rs), [rpc.rs](../src/rpc.rs) |
| Agent state and Releases | [agent.rs](../src/agent.rs), [health recovery](../src/agent/recovery.rs), [deploy.rs](../src/deploy.rs), [docker.rs](../src/docker.rs), [build.rs](../src/build.rs) |
| Wire and Switchboard | [wire.rs](../src/wire.rs), [DNS](../src/wire/dns.rs), [bridge](../src/wire/bridge.rs), [router.rs](../src/wire/router.rs), [sidecars.rs](../src/wire/sidecars.rs), [peer TLS](../src/wire/tls.rs) |
| Workstation Wire membership | [Commands](../src/laptop.rs), [native routing](../src/laptop/names.rs), [persistence](../src/laptop/startup.rs), [join protocol](../src/wire/join.rs) |
| Ingress and ACME | [ingress.rs](../src/ingress.rs), [Caddy](../src/ingress/caddy.rs), [tls.rs](../src/tls.rs) |
| Log export | [Deployment output](../src/output.rs), [OTLP](../src/otel.rs), [application forwarding](../src/agent/logs.rs) |
| Secret adapters | [secrets.rs](../src/secrets.rs), [dotenv](../src/secrets/dotenv.rs), [Deadbolt](../src/secrets/deadbolt.rs), [1Password](../src/secrets/onepassword.rs) |

For changes to commands or configuration, update the [CLI reference](commands.md), [Manifest reference](manifest.md), affected examples and the [installable skill](../skills/basedef/SKILL.md). Keep credentials, generated pins for test Hosts and builds out of the commit.
