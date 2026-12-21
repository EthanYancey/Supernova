# Supernova

Supernova is a visual structure and task-contract engine for human-agent collaboration. It turns frozen screen evidence into an inspectable hierarchy, keeps provenance and uncertainty explicit, and produces portable context that downstream agents and tools can consume.

> Status: **v0.1.0-alpha.1 engineering foundation**. This is not the v1.0.0 release. The native desktop shell, real cloud adapters, and release benchmark gates remain unfinished.

## What Works

- **Privacy-gated capture buffer**: 5-second in-memory screen buffer with adaptive sampling, pause/clear controls, and fail-closed sensitive-window handling.
- **Evidence and versions**: immutable frozen evidence, up to 8 base-tree versions and depth 4, explicit regeneration feedback, and independent user-correction layers.
- **Observed structure v2**: accessibility-first structure on macOS and Windows, deterministic pixel fallback, occlusion/Z evidence, explicit unknown regions, checksum-bound crops and masks, and strict provenance separation.
- **Headless workbench model**: view-only expand/collapse, regeneration state machine, calibration samples, version switch/compare/rollback, conflict confirmation, and auditable snapshots.
- **Task contracts and context bridge**: JSON as the machine source of truth, Markdown generated from JSON, approval state gates, evidence hashes, target assets, and portable context bundles.
- **Local project/replay/export**: revisioned local project store, offline evidence replay, integrity checks, and self-contained export bundles.
- **ModelOps control plane**: asynchronous candidate layer, consent epochs, 30-second routed inference grants, minimal opaque data packages, 24-hour/60-day retention rules, deletion and backup retry state, training gates, signing verification, canary promotion, compensation, and rollback.

All external storage, training, signing, and distribution currently use deterministic adapters. No real cloud upload, training job, KMS/HSM integration, or model deployment is included.

## Not Yet Complete

- Native desktop visual shell and OS clipboard wiring.
- 300-task independent benchmark and SPEC accuracy targets.
- Real macOS-authorized-window and Windows-device end-to-end validation.
- Cold-start and dual-platform P95 release measurements.
- Complex semantic/alpha/transparent shape masks.
- Real cloud data intake, KMS/HSM, training, signing, deployment, and backup deletion adapters.
- Canvas, game, video, voice, PSD/SVG export, and pixel-level editing are outside v1.0.0.

## Workspace

| Area | Crates |
| --- | --- |
| Capture, privacy, evidence | `crates/capture`, `crates/privacy`, `crates/evidence` |
| Structure and inference | `crates/structure`, `crates/inference`, `crates/observation` |
| Versions and corrections | `crates/versioning`, `crates/corrections`, `crates/feedback` |
| Workbench contract | `apps/desktop` |
| Task and project handoff | `crates/task-contract`, `crates/context-bridge`, `crates/project-store`, `crates/export-bundle` |
| Candidate and model control plane | `crates/candidate-engine`, `crates/model-router`, `services/model-ops` |

## Verify

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

Windows cross-target checks used during v0.1.0-alpha.1 development:

```bash
cargo check --workspace --all-targets --target x86_64-pc-windows-gnu
cargo clippy --workspace --all-targets --target x86_64-pc-windows-gnu -- -D warnings
```

The warm synthetic structure baseline is reproducible with:

```bash
cargo run -q -p supernova-inference --example structure_bench -- \
  --nodes 128 --iterations 30 --warmup 5
```

See [the lower-bound report](docs/bench/0004-structure-engine-lower-bound.md). Synthetic warm results are not a release performance claim.

## Privacy and Trust Boundaries

- `observed`, `user_provided`, `inferred`, `generated`, and `unknown` are distinct provenance classes.
- Generated candidates cannot overwrite observed/user objects or enter the trusted base tree.
- Cloud inference is off by default; training consent is separate.
- Authorized data packages contain opaque adapter references and hashes, not screenshots or pixel bytes.
- Revocation invalidates issued packages and routed inference grants.
- Deletion covers online storage, index, cache, and training queue immediately, with backup deletion due within 30 days.
- The core remains offline-first; unavailable cloud routing degrades explicitly.

See [SPEC.md](SPEC.md) for the v1.0.0 target and [docs/tickets](docs/tickets) for implemented scope and known gaps.

## Release

Read [v0.1.0-alpha.1 release notes](docs/releases/v0.1.0-alpha.1.md) and [CHANGELOG.md](CHANGELOG.md).

## License

No license has been selected yet. Treat the repository as source-available until a license file is added.
