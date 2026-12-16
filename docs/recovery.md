# Recover a failed Deploy or Host

[Docs](README.md) · [Operations](operations.md) · [Readiness](rollout.md) · [Troubleshooting](troubleshooting.md)

The CLI reported an error. Is the old Release still serving? That depends on **which Host failed and when**. Pause competing pipelines first. Don't start with another `setup`, a lock release or a global Docker prune.

## Establish what is serving

Use the same checkout, Base, destination and filters as the failed command. This example uses the adapted [production overlay](examples/basedef.prod.yml), where `api` runs on `edge`. Use a read-authorized controller, not a Deploy-only credential.

```sh
basedef -d prod --host edge lock status
basedef -d prod --host edge status api
basedef -d prod --host edge service releases api
basedef -d prod --host edge audit
basedef -d prod --host edge host logs -n 40 -t
```

Read the evidence together:

- **Status** reports a fresh probe, not just the last successful Deploy. `healthy 2/2` means the ready count matches the installed desired count. It doesn't verify the public route, a successful login or a database write.
- **Release history** prints `current` first and `retained` below. Compare the version, Docker image ID and container IDs per Host. Two rows can share a version if a tag was deployed again. Don't infer identical bytes from a tag alone.
- **Audit** is a local journal. A line starts with Unix seconds and a Host key, followed by an event such as `start deploy api`, `ok deploy api`, `failed deploy api`, `Manifest applied` or `lock acquired`. `exec api` denotes a successful execution, not its output. Audit doesn't contain the operator's hook logs and is not a complete security log.
- **Traffic** is the final check. Probe the real hostname or make a request from a Wire member. For a failed candidate, current application logs may already belong to the previous Release. Use the agent and CI logs too.

A `start` without a terminal event is ambiguous: work may still be running, or the agent or audit write might have failed. Don't replay a migration or webhook based solely on this observation.

## Choose the recovery action

Check `basedef --host edge audit` for `health restart` or `health rollback` before issuing another operation. [Automatic recovery](health.md) runs independently per Host; compare the version, image ID and replica count on every placement.

| Last reliable evidence | Likely boundary | Next action |
| --- | --- | --- |
| Apply failed during `deploy` | No Service rollout started; some Hosts may have new settings | Check each Host’s audit log. Fix configuration or permissions before retrying. |
| Builder or `pre-build` failed | No new image from that build; Apply may already have changed infrastructure | Fix the build context, hook or builder credentials. Don't roll back a running Service for a build-only failure. |
| Push succeeded, `pre-deploy` failed | Registry may have the image; no Host rollout for that workload yet | Resolve the hook failure and verify the approved immutable image before using `-P`. |
| Pull failed on a Host | Image selection, egress, credentials or architecture | Verify the installed repository and [pull identity](registry.md). Compare the other Hosts. |
| `candidate rejected` | Creation, secrets, readiness or activation | Verify the previous Release is serving. An accessory may already have stopped; check its recovery separately. |
| `serving Release` followed by an error | Traffic may have switched before drain, stop or prune failed | Check live traffic and retained containers. Fix the failed maintenance step, not necessarily the image. |
| `post-deploy` failed | The rollout completed for that workload | Inspect the new Release. Resolve notification or automation failure separately. |
| CLI connection lost | No final result delivered | Query each Host. A disconnected client doesn't cancel a remote mutation already accepted by an agent. |

## Repair only the affected placements

Suppose `api` is deployed on `edge-a` and `edge-b`, and a rollout to `v42` failed on `edge-b`. These are example Host keys, **not** those in the download. Ask for both histories first:

```sh
basedef --host edge-a,edge-b service releases api
basedef --host edge-a,edge-b status api
```

If `edge-a` serves `v42`, `edge-b` serves `v41` and the cause was a repaired registry outage, finish only the missing placement:

```sh
basedef --host edge-b deploy api -P --version v42
```

If `v42` is faulty, `v41` is still retained and its code is compatible with current schema and credentials, revert only the upgraded Host **instead**:

```sh
basedef --host edge-a rollback v41 --service api
```

Without a version, rollback uses each Host's previous retained entry; those can differ. If the target isn't retained, use an approved prebuilt tag from the registry rather than deleting the journal. If the fault is configuration, restore the correct Manifest and secret sources separately. Recheck both Hosts, exact routes and traffic before resuming automation.

## Use a lock for maintenance, not for deployment

`basedef --host edge lock acquire` creates a persistent lock on **that Host**. It prevents new Apply, Deploy, pull, rollback, lifecycle, pairing, ingress sync and pruning operations, including your own. A mutation already in progress may complete first. The lock doesn't stop application traffic, freeze reconciliation, disable authorized `exec`, block local builds and pushes or prevent a Docker administrator from making changes.

Before maintenance, use `lock status` and `audit`. If a lock is already held, find who is maintaining the Host. The stored state is just locked or unlocked; it has no automatic lease expiry or ownership handoff. Record ownership and the release plan in your incident or deployment process.

```sh
basedef --host edge lock status
basedef --host edge audit
```

After explicit approval and verification that maintenance has ended, use `basedef --host edge lock release` and recheck `lock status`. A multi-Host acquire or release can partially succeed. Resolve it Host by Host. Never wire an unconditional release into a CI error trap.

## When the agent itself is offline

1. From a trusted management path, confirm the machine and clock. On systemd, check `systemctl is-enabled docker.service` and `systemctl is-active docker.service` **before** a Docker CLI call triggers socket activation.
2. On that Engine, inspect only the intended Base. For `inference-prod`, use `docker ps -a --filter label=basedef.base=inference-prod` and `docker logs --tail 50 bd-inference-prod-agent`. Treat logs as sensitive. `basedef host logs` cannot bypass an unreachable control agent.
3. Verify Docker access, disk space, state volume, network bindings and agent version. A stopped known agent can be started by an authorized `host bootstrap` with the original inventory. A missing identity is a different incident: don't automatically create a new one and overwrite trust.
4. When control returns, inspect `host status`, the live Release history and `switchboard routes` on both ends. Check an actual new connection. A broken database pool needs reconnects; [never assume a lost COMMIT failed](networking.md#postgresql-over-tcp).

## Restore data and identity separately

Before a failure, keep a reviewed Manifest, public pins, registry digests, secret recovery procedures, application-consistent database backups and protected copies of the [agent and companion volumes](architecture.md#what-the-agent-retains). Test restoration on an isolated network. Don't attach a copy of live agent state to a second connected machine.

**If the same Engine survives**, preserve `bd-<base>-state`, container IDs, networks, named data and helper volumes. Replacing just the agent isn't a reason to recreate the database. Verify the operator and expected pins before any authorized recovery operation.

**If the Engine is lost**, Release journals alone cannot recreate Docker objects. The old container IDs and images may not exist. Fence the old writer, restore application data using the database's own procedure, provision a replacement, verify its identity and coordinate changes to all caller and foreign-peer pins. A replacement under a new Host key can be enrolled alongside a healthy old placement for a stateless migration. Follow [the placement procedure](operations.md#move-or-retire-a-workload). Never use that overlapping pattern for two independent database writers.

Restore one dependency at a time. Confirm reads and writes, reconnect callers, then switch external traffic. Revoke retired Host access, vault membership and provider credentials. A replacement machine does not inherit traffic, secrets or public trust merely by taking the same address.
