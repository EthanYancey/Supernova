# ADR-0001: Local-first evidence and isolated cloud adapters

- Status: Accepted
- Date: 2026-12-26

## Context

Supernova captures sensitive screen evidence and may send minimal authorized
packages to Aliyun services. The same cloud account already hosts unrelated
blog and Gantt Dashboard resources.

## Decision

Keep capture, provenance, privacy, project storage, and model routing local
unless the user explicitly authorizes a package. Cloud operations use separate
Supernova-prefixed buckets, prefixes, keys, identities, and audit queries.

## Rejected alternatives

- Calling cloud services directly from capture or privacy crates, because that
  would erase the consent and privacy boundary.
- Reusing existing project buckets, RAM users, KMS keys, or database resources,
  because cross-project coupling defeats rollback and least privilege.
- Treating environment presence as authorization, because credentials alone
  do not prove project ownership or user consent.

## Consequences

Cloud integration lives in `services/model-ops` and
`services/model-ops-aliyun`. Credential checks occur at
`AliyunCredentials::from_env`, and cloud access must preserve the boundaries
defined in `docs/cloud-isolation.md`.
