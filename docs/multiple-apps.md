# Deploy multiple applications on one Base

[Docs](README.md) · [Quick reference](quick-reference.md) · [Wire addresses](networking.md) · [Deploy from CI](ci-recipes.md)

**Use one Base and two Services** when your API and inference server belong to the same environment. They can live in different repositories, run on different machines and ship on different schedules. You don't need a Base per application.

The API on Host `api` calls `http://inference.wire:8000`. You can replace the API without restarting inference or changing that address. Already using two Bases? [Choose whether to connect them](#when-to-split-wires-or-bases) before changing your layout.

```mermaid
flowchart LR
  subgraph Platform[Base: platform-prod]
    A[Host: api] -->|inference.wire:8000| I[Host: inference]
  end
```

## Put both Services in one Manifest

Run `basedef init` in the project that owns the environment. Replace the starter `basedef/basedef.yml` with the example below. **If you already have a Base**, add the new Host and Service to its existing Manifest instead. Keep the other workloads, routes, credentials and Base name.

[Download api-inference.yml](examples/api-inference.yml)

Change the SSH destinations and registry repositories. The example expects each process to listen on its container interface (`0.0.0.0:3000` for the API, `0.0.0.0:8000` for inference) and return HTTP 2xx on `/health`. The API must actually read `INFERENCE_URL`; basedef sets the variable but doesn't modify your application. Host placement alone does not grant GPU device access.

- **One Wire:** omitting `wires` on both Services joins them to `default`. `wire.transport: iroh` selects the transport between Hosts. Neither application port is published on a Host.
- **One receiver:** `callsign: inference` plus `port: 8000` registers `inference.wire:8000`. The API can call it without its own Callsign. To allow calls back, add `callsign: api` to `services.api`, apply the change and use `api.wire:3000`. A Service key alone never creates a Wire name.
- **One machine instead of two:** keep just `api` in `hosts` and set both Services to `hosts: [api]`. Use `address: local` for a local Docker Engine. The URL stays the same and the traffic stays local. Don't declare two Host names for one Engine.
- **Public API, private model:** add [ingress](ingress.md) on Host `api` routing your public hostname to the API Service only. A proxy on the same Host can reach the API by its container port. A [remote proxy](load-balancers.md) also needs the API's Callsign.

For a runnable example using public images rather than your own API and model, follow the [three-Host lab](multi-host.md). For a database or persistent cache, add an [accessory](accessories.md), not a third Service that rolls on every unqualified Deploy.

## Enroll once and start the dependency first

Run from the project root. These first commands are local:

```sh
basedef manifest check
basedef callsign inference
basedef --host inference callsign inference
```

Expect `inference.wire:8000` for the nearest ready placement and `inference.inference.wire:8000` for Host `inference` only. In the exact name, the first `inference` is the Callsign and the second is the Host key. Skip the last command in the single-Host variant. These commands calculate addresses; they don't test reachability.

With Docker ready and SSH host keys verified, enroll both Hosts. For a fresh machine without Docker, use [Host setup](hosts.md) instead. If you're extending a running Base, bootstrap **only the new Host**, for example `basedef --host inference host bootstrap`.

```sh
basedef host bootstrap
```

Review the public control and Wire identities in `basedef/platform-prod.pins.yml`. Keep that file with the Manifest. Apply the complete configuration to both Hosts so the caller and receiver agree about the route. Configure [registry pulls](registry.md) if the images are private.

```sh
basedef manifest apply
basedef deploy inference -P --version model-v7 --skip-apply
basedef status inference
```

This assumes the inference repository already has tag `model-v7`. Wait for `inference healthy 1/1 Release model-v7` before deploying the API's `api-v42` image. `-P` skips building and pushing, not pulling.

```sh
basedef deploy api -P --version api-v42 --skip-apply
basedef status api
basedef --host api switchboard routes
```

Test the path **from the API container**, not the laptop. If the API image includes `wget`:

```sh
basedef --host api service exec api wget -T 10 -qO- http://inference.wire:8000/health
```

Expect the model's health response. If the image has no shell tools, exercise an API operation that calls inference and check `basedef logs inference -n 20` for the request. Test a real prediction too: a health response alone doesn't prove model compatibility.

## Release just one application

An operator `deploy api` applies the **entire** Manifest once across selected Hosts before releasing only `api`. Use `--skip-apply` when the other Hosts or shared configuration must not change. The staged examples above use it because Apply already ran.

For an API-only change, publish `api-v43` to the API repository, then run:

```sh
basedef deploy api -P --version api-v43 --skip-apply
basedef service releases api
basedef service releases inference
```

The API's current entry should now say `api-v43`. Inference should still show `model-v7` and the same container IDs. For the next model update, publish its image and run `basedef deploy inference -P --version model-v8 --skip-apply` instead. If you need to undo just the API update and `api-v42` is retained, use `basedef rollback api-v42 --service api`. Rollback uses current settings and secrets.

**Don't omit the Service name in a single-app job.** `basedef deploy` selects all matching Services in name order, not dependency order. Here `api` comes first. An explicit `--version` applies to every selected Service, and an error does not undo earlier successful Deploys. Use separate named commands when order or versions differ. `--host` narrows placement; it doesn't move a Service.

## One repository or two?

**One repository.** The example's `builder` entries point to `api/Dockerfile` and `inference/Dockerfile` under the project root. Run `basedef deploy api` or `basedef deploy inference` to build, push and deploy just that directory's image. Both use the checkout's Git revision by default. See [build contexts](builders.md) for shared source.

**Two repositories.** Keep one reviewed deployment checkout containing `basedef/basedef.yml`, its public pins and any trusted hooks. Each application's pipeline builds and pushes its own immutable tag. The Deploy job checks out the approved configuration, runs from that checkout's root, and calls only its own command:

```sh
# API pipeline, after pushing the API image
basedef deploy api -P --version "$API_TAG"
```

```sh
# Inference pipeline, after pushing the inference image
basedef deploy inference -P --version "$MODEL_TAG"
```

The Deploy jobs don't need the application source directories with `-P`. Set `API_TAG` or `MODEL_TAG` to the published tag, **not** the deployment checkout's Git revision. Give each pipeline a [Service-scoped iroh credential](ci-recipes.md), for example one GitHub OIDC grant with `service: api` and a separate grant with `service: inference`. A Deploy-only grant can't Apply a Manifest or read Status. Use an authorized operator or monitor for verification.

**One Base needs one agreed configuration.** `manifest apply` installs a complete Manifest on each selected Host. It does not merge independent app files on that Host. A partial file can be rejected for omitting an installed workload or leave different Hosts with inconsistent routes. The agent pulls from its **installed** repository on a Deploy. For changes to the repository, Callsigns, membership, settings or secrets, review and apply the full Manifest first. Recreate only containers that need new runtime settings. `--manifest` selects a file and `-d` merges a destination overlay locally; neither creates a new Base by itself.

## When to split Wires or Bases

| Requirement | Choose |
| --- | --- |
| Different images, versions, repositories or hardware | Separate Services on one Base and its default Wire. |
| Only some applications should discover inference | One Base with a [named Wire](networking.md#join-one-or-more-wires). Declare `wires: {compute: {}}`, give both Services `wires: [compute]` and use `http://inference.compute.wire:8000`. |
| Different environments or independent administrators | Separate Bases with distinct `base` names, configuration, pins, credentials and storage. |

An explicit membership list replaces `[default]`. Use `[default, compute]` on the API if it also needs a default-Wire dependency. Wire membership controls Switchboard routes, not direct access over a shared Docker bridge. Authenticate internal requests.

If you already have two Bases, identical Wire names **do not** connect them. For one-way access, declare `compute` on both, join the respective workloads and exchange verified public **Wire** pins. In the API Base, the peer for `inference` imports `{inference: 8000}`. In the model Base, the peer for `api` exports `[inference]`. Apply both Manifests. The API then calls `http://inference.compute.wire:8000`. Cross-Base links require a named Wire and iroh; they grant no deployment access. Follow the [two-Base configuration](networking.md#connect-two-bases) for the complete peer entries and revocation steps.
