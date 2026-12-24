# Using and distributing the basedef skill

[Docs](README.md) · [Skill source](../skills/basedef/SKILL.md) · [Agent Skills specification](https://agentskills.io/specification)

Skill **v1.15.0** targets [basedef v0.15.0](getting-started.md#install-basedef). It covers [experimental Alderson ingress](ingress.md#experimental-alderson), [private iroh relays](iroh.md#use-your-own-relays), [local CLI updates](upgrading.md#update-the-local-cli), [developer Wire access](wire-join.md), [Deploy locks](deployments.md#automatic-deploy-locks), [agent handoff](upgrading.md#upgrade-an-enrolled-host) and [colored logs](logging.md#read-color-coded-logs). It distinguishes [private SSH setup](opkssh.md) on existing Linux Hosts from cloud-init on new VPSs, checks the Host account and service manager, explains how to preview Deploys and interpret JSON and JSONL, and covers troubleshooting Services, Wire, ingress, credentials and logs. It is not the **Host agent**. Installing or updating the skill neither installs the `basedef` binary nor authorizes changes.

## Install from GitHub

Run this in the **application project** where the coding agent should use the skill. The [Skills CLI](https://github.com/vercel-labs/skills#readme) requires Node.js 22.20 or newer with `npx`. Review the skill and choose your agent when prompted.

```sh
npx skills add kush-js/basedef --list
npx skills add kush-js/basedef --skill basedef
npx skills list
```

To target one agent explicitly use, for example, `npx skills add kush-js/basedef --skill basedef --agent codex --project`. Use `--global` instead of `--project` only for a user-wide installation.

## Update an existing installation

```sh
npx skills check
npx skills update basedef
basedef --version
```

The first two commands check installed skills and refresh just `basedef`. The last checks the operator CLI separately. Confirm `basedef host --help` lists `access` and `cloud-init` before using those commands. [Upgrading from v0.9.x](upgrading.md#from-v09x-to-v0100) doesn't require replacing Host agents.

## Prompts to try

- “Check whether I can use the same Redis connection string on my laptop. Explain temporary and persistent joins without changing the machine.”
- “Review this `basedef/basedef.yml` and its production overlay. Show the effective Host list, public listeners and missing secret references. Don't contact any Hosts.”
- “We built API image `v42` separately. Plan a canary on Host `api` using the installed configuration. Don’t apply local edits or contact any Hosts.”
- “Which [Cloudflare token permissions](cloudflare.md#cloudflare-token-permissions) does my production Manifest need? Don't read secrets or modify the zone.”
- “The orange-cloud endpoint returns 526. Separate edge and origin checks. Don't change the zone or print secret values.”
- “Prepare cloud-init for a new Linux VPS using our restricted OIDC issuer and the approved Linux account. Save user data locally; do not contact the VPS or deploy anything.”

A good response identifies the destination and target Hosts, separates read-only checks from changes, and states what would prove success. A plan is not a deployment.

## Give an agent a local preflight

First confirm `basedef --help` and `basedef deploy --help` list the flags. These two commands need no Host connection:

```sh
basedef --json manifest check
basedef --json --host api deploy api -P --version v42 --skip-apply --dry-run
```

Ask the agent to report the Base, Service, image, Release targets and Apply targets. Never convert a plan into a Deploy without permission. For approved live reads, use `--json status api` and bounded logs. [Event fields, exit codes and live streams](commands.md#automation-and-internal-entry-points)

## Test a local checkout

From the basedef repository root, list candidates without installing anything. To smoke-test the package itself, copy it into an empty disposable project. The example disables install telemetry for this local test.

```sh
npx skills add . --list --no-telemetry
source_dir="$PWD"
scratch="$(mktemp -d)"
(
  cd "$scratch"
  npx skills add "$source_dir" --skill basedef --agent codex --project --copy --yes --no-telemetry
  npx skills list
)
```

Confirm the installed `SKILL.md` includes the `name` and `description` frontmatter and all the referenced files are present. The copied skill must work without a basedef source checkout. Its relative links stay inside `skills/basedef/`. The optional `skills-ref validate skills/basedef` command uses the [reference validator](https://agentskills.io/specification#validation).

## Publish on skills.sh

There is **no separate upload or npm package** for a public repository skill.

1. Put the entry point at `skills/basedef/SKILL.md`. Keep `name: basedef` identical to the directory name, describe when to activate it and keep bundled references beneath that directory. Update the root README with usage and installation instructions.
2. Review the files for credentials and unintended commands. Commit the skill directory, README and documentation and push them to the public repository's default branch. Here that's `kush-js/basedef`, branch `main`.
3. Confirm GitHub discovery with `npx skills add kush-js/basedef --list`. The listing should name `basedef`. This checks discovery without installing it.
4. Share `npx skills add kush-js/basedef --skill basedef` with users. According to the [skills.sh FAQ](https://skills.sh/docs/faq), real installations reported through the CLI's anonymous telemetry drive automatic listing and ranking. A push or `--list` alone is **not** a leaderboard submission. There is no guaranteed indexing time or rank.
5. Check later with `npx skills find basedef --owner kush-js` or search [skills.sh](https://skills.sh/). Update the skill by pushing reviewed changes to the same path; existing users can run the update command above.

The [Skills CLI documentation](https://skills.sh/docs/cli) describes telemetry and how users can opt out with `DISABLE_TELEMETRY=1`. A `skills.sh.json` file only [customizes a repository page](https://skills.sh/docs/customize); it isn't required for discovery.
