# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Stack

Astro, built statically from this repository’s Markdown for Cloudflare Pages at basedef.sh. The product is a single Rust binary for Linux.

## Users

Developers and operators who deploy containers from a laptop or CI to their own Linux Hosts. They need a first working Deploy, then a reference they can use while changing a live Base.

## Product Purpose

Ship a Service to plain Docker, give it a stable name across Hosts, and choose what to expose publicly. One command can build and push the Artifact or use a prebuilt one.

## Operating Context

The Manifest, secrets exclusions, hooks, identity pins and CLI belong to the project workflow. SSH is available for provisioning; later CI Deploys need not carry SSH keys. Operators can use a private Wire independently of the public ingress.

## Capabilities and Constraints

Docker Engine runs on the Host. The agent, proxies and helpers run in containers, not as basedef system services. Do not imply Compose, Swarm, a managed control plane or a mandatory secrets provider. Privilege grants, public ports and secrets must be explicit. Use Base, Site, Host, Wire, Service, Deploy, Manifest, Callsign, Switchboard, Artifact, Release and Status consistently.

## Evidence on Hand

The CLI in `src/cli.rs`, the guides in `docs/`, example Manifests in `docs/examples/` and the public MIT repository are the source of factual examples. The historical design is not a list of implemented features.

## Product Principles

- Show copyable commands and real, validated examples.
- Distinguish installation, enrollment, applying configuration and shipping a Release.
- Explain security consequences before commands that grant access or expose a port.
