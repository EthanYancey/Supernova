# ADR-0003: Offline signed release verification and local staging

- Status: Accepted
- Date: 2026-12-26

## Context

Development builds have no production Developer ID/Authenticode identity or
live update endpoint. The project still needs reproducible artifact integrity,
rollback drills, and a client verification path before release credentials
exist.

## Decision

Define `supernova.release-manifest/v1` signed with Ed25519 over a fixed payload,
bind product/channel/target/version/timestamp/artifact size/SHA-256/key ID, and
verify it both in Node tooling and in the Rust client. Staging copies only
verified bytes into content-addressed `releases/<sha256>/<fileName>` and writes
`supernova.release-state/v1`; rollback revalidates previous before swapping.

## Rejected alternatives

- Plain SHA-256 manifests, because digests do not authenticate the publisher.
- Shipping a private key or generating one automatically, because production
  key custody is unresolved and secrets must not enter the repository.
- Treating a user-supplied public key as a production trust root, because it
  only proves integrity relative to that input.
- Auto-download or auto-install during development, because it creates an
  unapproved execution/update surface.

## Consequences

Tools and client can stage and roll back local verified artifacts without Node
at runtime. Production identity, trusted public-key pinning/rotation, notarizer
credentials, HTTPS feed, and install/rollback still require release approval.
