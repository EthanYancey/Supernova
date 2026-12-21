# Global Coding Workflow

Applies to every task that creates, changes, or reviews code in this repository.

Use the installed `mattpocock-skills` where applicable, especially:

- `mattpocock-skills:grilling` for Step 1.
- `mattpocock-skills:code-review` for Step 4.

## 1. Grill

Before implementation:

1. Read the repository code, docs, tests, and prior decisions.
2. Find decisions that materially affect scope, architecture, safety, or acceptance.
3. Ask the user one question at a time.
4. Give a small set of options and state the cost, risk, and reversibility of each.
5. After the answers, write three explicit lists: changes, preserved behavior, and acceptance criteria.

Completion criterion: every decision that could change the plan is resolved or explicitly accepted as an assumption, and acceptance criteria are testable.

Do not write implementation code before this gate completes.

## 2. Spec and Tickets

For complex features, write `SPEC.md` after Grill. The spec must include:

- Problem and non-goals.
- User-visible behavior.
- Architecture and data flow.
- Interfaces, states, failure modes, and security boundaries.
- Acceptance criteria.
- Rollout, rollback, and migration plan when relevant.

Split the spec into independently executable tickets under `docs/tickets/`.
Each ticket must include scope, dependencies, affected modules, acceptance tests, and risk level.

Completion criterion: a fresh agent can complete any one ticket using only `AGENTS.md`, `SPEC.md`, that ticket, and the referenced code, without relying on earlier chat context.

## 3. Worktrees

Create one Git worktree per ticket:

```text
~/.codex/worktrees/<project>/<ticket-slug>
```

Use branch prefix `codex/`.
Keep each ticket’s edits and tests isolated.
Parallel subagents work only in their assigned worktree and ticket.
They report changed files, tests run, residual risk, and integration notes.

Completion criterion: every parallel task has an isolated worktree, no ticket edits files owned by another ticket, and its focused tests pass.

## 4. Two-Axis Review

Review every completed ticket on both axes:

- Standards review: follows repository conventions, architecture, safety rules, and maintainability standards.
- Spec review: implements the ticket correctly, stays in scope, and satisfies acceptance criteria.

Classify the change before merge:

- **Two-way door:** reversible, low blast radius, easy rollback. Examples: copy, isolated styling, internal UI detail.
- **One-way door:** difficult or impossible to reverse, or affects security, permissions, payment, authentication, encryption, migrations, destructive data changes, public contracts, or user trust.

Two-way-door changes may merge after one complete review pass.
One-way-door changes require explicit human approval and multiple review rounds.

When creating or updating a PR, add a `Risk` section containing:

```text
Door: two-way | one-way
Blast radius:
Rollback:
Required approver:
Verification evidence:
```

Completion criterion: both review axes pass, the risk class is recorded, and required approval and verification evidence exist.

## 5. Production Test Confirmation Gate

For any project with a production environment, after implementation and all non-production tests pass, stop before any production write, publish, upload, migration, or other state-changing test.

Ask the user explicitly and get approval for all three points:

1. Whether to run a production-chain test.
2. What exact input, payload, file, action, or test object to use.
3. How every production test artifact will be deleted without leaving visible or authoritative residue.

Do not treat approval for implementation or deployment as approval for a production-chain write test.

Production test requirements:

- Use a unique, traceable test identifier and the smallest possible blast radius.
- Record the exact target and verification path before writing.
- Treat cleanup as part of acceptance, not follow-up work.
- After cleanup, verify deletion from the authoritative store and user-visible surfaces, including relevant caches, indexes, queues, or derived records.
- Do not declare completion while production test residue remains. Report any backup, replica, or cache that cannot be removed immediately.
- Report what was created, where it was written, how the production path was verified, and evidence that cleanup left no residue.

Completion criterion: explicit user approval covers all three questions, the production test runs on the real production path, and cleanup is verified end-to-end.

## 6. Retro

Before declaring work complete, review the conversation, review findings, test failures, and workarounds.
Extract durable lessons into the narrowest correct place:

- Repository-specific rule: project `AGENTS.md`.
- Product or architecture decision: `SPEC.md` or `docs/`.
- Behavioral guardrail: tests.
- Reusable workflow: the relevant skill.

Keep one source of truth. Remove stale or duplicate guidance while adding new guidance.

Completion criterion: durable lessons are written back, or the retro explicitly records that none were found.

## 7. Non-Negotiable Reporting

At the end of each ticket, report:

- Changes made.
- Preserved behavior.
- Acceptance evidence.
- Review verdicts and risk door.
- Tests and commands run.
- Remaining risks or unknowns.
- Retro write-back location.

## Supernova project rules

- Read `SPEC.md` and the assigned ticket before changing code.
- Do not begin implementation until the ticket has no unresolved product decision.
- `5 秒` in SPEC means wall-clock seconds.
- The complete trusted base tree must exclude C-generated layers.
- `observed`, `user_provided`, `inferred`, `generated`, and `unknown` provenance must never be conflated.
- Privacy, cloud data movement, contract compatibility, and execution handoff are one-way-door areas.
