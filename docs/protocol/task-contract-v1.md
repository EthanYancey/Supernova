# Supernova Task Contract v1

`supernova.task/v1` is a declarative handoff contract. It describes the intended outcome, target identity, scope, forbidden actions and completion criteria. It does not contain click, keyboard or vendor-specific automation steps.

## Canonical data and projections

- `task.json` is the single machine-readable source of truth.
- `task.md` is generated from the same contract object for model, skill and human readers.
- `manifest.json` records schema version, file sizes and SHA-256 hashes.
- `.supernova/tasks/index.json` lists only `approved` contracts.

## Contract states

1. `draft` — editable system draft.
2. `requires_clarification` — at least one required field, reference or question is unresolved.
3. `approved` — explicitly approved by a named user; only this state is published into the downstream index.

## Minimum approved fields

- goal and provenance;
- at least one target with stable target ID, frame ID and evidence hash;
- required crop and mask asset references for every target;
- declarative operation using the core vocabulary or a namespaced extension;
- scope;
- explicit forbidden list, including an explicit empty list;
- at least one structured completion criterion;
- evidence binding with dimensions and coordinate space;
- primary evidence asset reference and SHA-256;
- `field_provenance` entries for every required top-level field;
- no required unknowns and no unresolved clarification questions;
- approval metadata.

## Core operations

`inspect`, `locate`, `activate`, `toggle`, `set_value`, `select`, `scroll`, `drag`, `annotate`.

Unknown operations use:

```json
{
  "kind": {
    "type": "extension",
    "namespace": "vendor.example",
    "name": "refund"
  }
}
```

Consumers must reject or clarify unsupported extension operations.

## Evidence and target identity

Coordinates are normalized to `[0, 1]` with a top-left origin and are bound to a cited frame and evidence hash. Coordinates are hints. An executor must re-check the current screen before acting.

The portable package must contain `evidence.png` and `annotated.png`; its primary evidence bytes must match `evidence.primary_asset_sha256`. v1 Schema objects allow additive unknown fields so future minor versions can add data without breaking older readers.

Schema: `schemas/task-contract/v1/task-contract.schema.json`.
