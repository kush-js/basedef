# Working on basedef

basedef deploys Services to Linux Hosts with plain Docker and connects them over private Wires. Keep the operator CLI and per-Host agent in one Rust binary. Run the agent in a container, not a Host service. Do not introduce Compose, Swarm or an external control plane.

## Before changing behavior

- Follow the request from `src/cli.rs` through Manifest validation, RPC authorization and the Host operation. Keep enrollment, control, application traffic and public ingress separate.
- Validate the complete Manifest before any build, push or Host mutation. Check the applied configuration on the receiving agent too. Keep administrative operations out of Deploy-only credentials.
- Preserve private defaults. A port alone must not register an inbound Wire route. Never publish the Docker socket, weaken peer pins or expose secret values in commands, logs, tests or examples.
- Treat Docker access as root-equivalent. Use isolated projects, unique Base names and disposable resources. Never deploy to a real Base, change DNS, rotate credentials, issue a release or delete user resources without explicit authorization.

## Keep docs and agent skills current

**Every user-visible change must update the corresponding Markdown documentation and agent skill in the same change.** Treat outdated examples and instructions as bugs.

- Update `README.md`, the relevant guides under `docs/`, command and Manifest references, example YAML and the architecture diagram when affected. For changed defaults or incompatible behavior include upgrade steps and limitations.
- Update `skills/basedef/SKILL.md` and the affected files in `skills/basedef/references/`. Keep the installed skill self-contained. Review command examples, permissions, failure handling and safe alternatives against the actual CLI.
- Keep `docs/` the source of truth for the static Astro site. Add new guides to `site/src/guides.ts`. Do not edit generated output. Use Base, Host, Site, Wire, Service, Deploy, Manifest, Callsign, Switchboard, Artifact, Release and Status consistently.

## Verification and delivery

- Use `cargo fmt --check` and the focused `cargo test --locked` targets for changed behavior and callers. Add regression coverage for edge cases, especially access boundaries, stale routes and failed rollouts.
- For container behavior use the relevant isolated Docker exercises in `tests/`. Read their prerequisites in `docs/development.md` first. Check actual connections and negative cases, not just Status or DNS. Clean up only resources created for the test.
- Validate example Manifests with `basedef -c docs/examples/basedef.yml manifest check` and the `-d prod` overlay. Build the site with `npm --prefix site run build` and inspect affected pages, links, diagrams and code samples. Check skill discovery with `npx skills add . --list --no-telemetry`.
- Never commit executables, release archives, local credentials, agent state or generated site output. Publish CLI binaries only through `.github/workflows/release.yml` and GitHub Releases. Report the checks actually run and distinguish local tests from provider verification.
