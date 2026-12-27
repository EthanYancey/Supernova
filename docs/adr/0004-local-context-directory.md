# ADR-0004: Publish approved tasks as immutable local context bundles

- Status: Accepted
- Date: 2026-12-26

## Context

An approved task contract must be available to downstream tools without an SDK
or server. Drafts, rejected clauses, or mutable bundles would let consumers
read unapproved instructions or stale hashes.

## Decision

Use `supernova-context-bridge` to publish only `approved` contracts into
`<context>/.supernova/tasks/<task_id>/` with task JSON/Markdown, manifest,
evidence images, and referenced assets. Serialize index updates behind a lock
and atomic rename. Existing task bundles are immutable. Search validates the
index; Verify streams every manifest file and checks size/SHA-256 before use.

## Rejected alternatives

- Indexing drafts for convenience, because consumers could mistake them for
  approved handoff contracts.
- Overwriting a task directory on republish, because concurrent readers lose
  atomic consistency and auditability.
- Serving tasks from the desktop process, because local files must remain
  self-contained and readable offline.

## Consequences

Downstream tools can search and verify local task cards without Supernova
running. Updating an approved task requires a new task identity or explicit
future migration policy; this ADR does not grant deletion or execution rights.
