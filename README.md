# Supernova

[![CI](https://github.com/EthanYancey/Supernova/actions/workflows/ci.yml/badge.svg)](https://github.com/EthanYancey/Supernova/actions/workflows/ci.yml)

Supernova is a visual structure and task-contract engine for human-agent collaboration. It turns frozen screen evidence into an inspectable hierarchy, keeps provenance and uncertainty explicit, and produces portable context that downstream agents and tools can consume.

> Status: **v0.1.0-alpha.2 engineering foundation**. This is not the v1.0.0 release. The native desktop shell, full live cloud validation, and release benchmark gates remain unfinished.

## What Works

- **Privacy-gated capture buffer**: 5-second in-memory screen buffer with adaptive sampling, pause/clear controls, and fail-closed sensitive-window handling. macOS checks secure input, session lock, and window sharing; Windows checks the active input desktop, UI Automation focused password fields, and capture-excluding window affinity.
- **Evidence and versions**: immutable frozen evidence, up to 8 base-tree versions and depth 4, explicit regeneration feedback, and independent user-correction layers.
- **Observed structure v2**: accessibility-first structure on macOS and Windows, deterministic pixel fallback, occlusion/Z evidence, explicit unknown regions, checksum-bound crops and masks, and strict provenance separation.
- **Derived mask/alpha refinement core**: pixel and rectangle alpha cleanup on an independent derived mask, with immutable base alpha, `user_provided` provenance, validated grayscale PNG round trips, and fail-closed deserialization. Native shell canvas binding remains unfinished.
- **Headless workbench model**: view-only expand/collapse, regeneration state machine, calibration samples, version switch/compare/rollback, conflict confirmation, and auditable snapshots.
- **Minimal native capture shell**: Tauri 2 window (`supernova-shell`) binds live capture state and Pause, Resume, Clear, and Freeze controls to the Rust core. Freeze runs the deterministic accessibility-first structure engine, keeps the latest snapshot and assets in memory, and displays evidence, frame, object, unknown-region, and asset counts plus a hierarchical observed-and-derived tree that can expand, collapse, select rows, and collect multi-target merge checkboxes without writing versions. Observed nodes can be renamed, merged, split, geometrically corrected, or have role, state, parent, Z order, notes, and exclusion corrected through the separate correction layer while the frozen structure remains unchanged; Undo/Redo walks the correction history and new edits discard the redo branch. The derived-mask editor previews the grayscale mask on a canvas and supports point/radius alpha brushing plus numeric edits without modifying frozen assets. An explicit Save Project action writes the frozen frames, structure, corrections, and derived masks as a verified local revision; Open Project reloads a revision read-only with its metadata and effective corrected tree without triggering capture, can list/restore revisions, verify every revision, switch among stored evidence and versions, make an older version current, set draft/accepted/rejected status in a new revision, and compare version payloads and ancestry. Project, bundle, candidate JSON, export, release manifest/public key/artifact fields provide native Browse dialogs while preserving manual path entry. Import Bundle verifies a portable package and reconstructs a new project revision with evidence, corrections, contract, candidates, and assets. Load Into Editor reconstructs stored frames/structure/corrections in memory so corrections can be appended to that exact evidence/version and saved as a new revision. Feedback-driven child versions keep the same observed base and evidence, record feedback, and copy editor corrections into a separate child correction layer. Inferred candidate layers are generated locally or imported from bounded external/local model JSON, persisted, reviewed accept/reject, and never overwrite the observed base; imported proposals always enter as Pending with generated or inferred provenance and references bound to the selected evidence or base targets/unknowns. The task-contract form previews completeness, saves editable drafts into revisions, approves the same task ID once complete, and exports a portable bundle with raw frames, refined masks, structure/history, task JSON/Markdown, and an annotated PNG whose crop/mask source is selectable. Verify Export re-checks the manifest, hashes, sizes, and asset formats in place; Copy Task Markdown writes the verified Markdown to the system clipboard. Offline Update Verification checks a local Ed25519-signed manifest and artifact in Rust without downloading or installing. Closing the window hides it to the tray. A system tray icon changes color by state and offers Pause, Resume, Clear, Show, and Quit. Start at login is an explicit default-off setting. Real model integration and release signing remain unfinished.
- **Task contracts and context bridge**: JSON as the machine source of truth, Markdown generated from JSON, approval state gates, evidence hashes, target assets, and portable context bundles.
- **Local project/replay/export**: revisioned local project store, offline evidence replay, integrity checks, and self-contained export bundles.
- **ModelOps control plane**: asynchronous candidate layer, consent epochs, 30-second routed inference grants, minimal opaque data packages, 24-hour/60-day retention rules, deletion and backup retry state, training gates, signing verification, canary promotion, compensation, and rollback.
- **Alibaba Cloud adapter crate**: signed ACS3/OSS V4 HTTP adapters for OSS data partitions and lifecycle retention, KMS verification, PAI AIWorkspace model registry, PAI DLC training with signed structured gate reports, PAI EAS typed rollout control with `DescribeServiceRollout` observation and Failed reconciliation, and ActionTrail audit lookup. No production resources or credentials are configured in this repository.

Offline operation still uses deterministic adapters by default. Runtime environment credentials require `SUPERNOVA_ALIYUN_PRINCIPAL_KIND=ram_user` or `sts` plus the standard `ALIBABA_CLOUD_*` variables, then verify the live caller with STS `GetCallerIdentity`; root or unknown principals are rejected. OSS adapters only accept dedicated `supernova-*` buckets with `supernova/` object prefixes. PAI artifacts, models, EAS services, DLC gate reports, and ActionTrail queries are project-scoped. The adapters compile and pass loopback contract tests. A controlled `cn-shanghai` smoke run verified dedicated OSS SSE-KMS write/read/delete, four lifecycle rules, PAI model/version creation, and resource-scoped ActionTrail lookup, then removed its test resources. A follow-up controlled run created the official `AliyunServiceRoleForPAIWorkspace` service-linked role, verified PAI `UpdateModelVersion` against synthetic metadata with a new workspace, read back `Approved`, and removed the test version, model, and workspace. KMS asymmetric verification and live DLC/EAS training or rollout validation remain pending. The account has only one legacy shared-edition CMK, which is in its deletion window, and no dedicated KMS instance or paid DLC/EAS compute was created.

## Not Yet Complete

- Real external model service/weights; current candidate boundary accepts audited local JSON only.
- Native tray-menu click automation and actual logout/login auto-launch recovery; packaged autostart enable, relaunch persistence, and removal are verified.
- Developer ID/Authenticode signatures, notarization, production trust root/key custody, and live download/install updates; offline Ed25519 manifests, packaging hooks, and client-side local verification are implemented.
- 300-task independent benchmark and SPEC accuracy targets.
- Real macOS-authorized-window tray validation and Windows-device end-to-end validation.
- Cold-start and dual-platform P95 release measurements.
- Complex semantic/alpha/transparent shape masks.
- Full live Aliyun integration: a sign-capable KMS key and second CMK or an approved paid KMS plan, DLC template/image and compute, EAS service/image and compute, asymmetric verification, and live rollout promote/rollback validation.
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
| Alibaba Cloud adapters | `services/model-ops-aliyun` |

## Verify

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
node scripts/test_shell_ui.mjs
node scripts/test_release_update.mjs
```

On macOS, audit the capture core with OS-enforced file-write and network denial:

```bash
scripts/audit_capture_memory_only_macos.sh
```

With a non-sensitive synthetic window kept in the foreground, add `--with-real-xcap` and set `SUPERNOVA_XCAP_AUDIT_FOREGROUND_IS_SYNTHETIC=1`. The script refuses the real-capture mode without that assertion.

Windows cross-target checks used during v0.1.0-alpha.2 development:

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

Local development packages can be produced without claiming release readiness:

```bash
scripts/package_macos_adhoc.sh
scripts/package_windows_cross_zip.sh
scripts/smoke_native_shell_no_capture.sh
```

Artifacts and `SHA256SUMS.txt` are written under `target/package/`. The macOS bundle uses an ad-hoc signature and is not notarized; the Windows executable is cross-built under `x86_64-pc-windows-gnu` and has no Authenticode signature. Developer ID/Authenticode signing, notarization, installer metadata, and updater key/rollback validation remain required for release.

Offline release integrity tooling is available without an external service:

```bash
node scripts/release_update.mjs keygen --private-key /secure/release-private.pem --public-key /secure/release-public.pem
node scripts/release_update.mjs sign --artifact target/package/Supernova-0.1.0-alpha.2-macos-arm64-adhoc.zip --private-key /secure/release-private.pem --version 0.1.0-alpha.2 --channel internal --target macos-arm64 --out target/package/release.json
node scripts/release_update.mjs verify --manifest target/package/release.json --public-key /secure/release-public.pem --artifact target/package/Supernova-0.1.0-alpha.2-macos-arm64-adhoc.zip
node scripts/release_update.mjs stage --state-dir target/release-drill --manifest target/package/release.json --public-key /secure/release-public.pem --artifact target/package/Supernova-0.1.0-alpha.2-macos-arm64-adhoc.zip
node scripts/release_update.mjs rollback --state-dir target/release-drill
node scripts/release_update.mjs status --state-dir target/release-drill
```

The tool verifies Ed25519 signatures, semantic versions, channel/target binding, artifact size/SHA-256, content-addressed staging, and rollback integrity with ephemeral keys in tests. It is an offline release drill; the packaged app still has no live updater, production key custody, Developer ID/Authenticode signature, or notarization. Never commit real release private keys.

Set `SUPERNOVA_RELEASE_PRIVATE_KEY` when running either packaging script to emit matching `.manifest.json` files next to the artifacts. `SUPERNOVA_RELEASE_CHANNEL` defaults to `internal`; macOS signs ZIP and DMG for `macos-arm64`, and Windows cross packaging signs the ZIP for `windows-x86_64`. Without the variable, packaging keeps the unsigned SHA-256 output and prints that signing was skipped.

`scripts/smoke_native_shell_no_capture.sh` verifies the release binary registers as a native macOS application without polling screen capture. The rebuilt ad-hoc `.app` was also exercised through native AX/UI automation with capture disabled: Pause, Resume, Clear, empty Freeze, invalid Open, and Save-without-freeze clicks produced expected states. A valid fixture project was then opened, loaded into the editor, saved as revision 2, reopened, verified, generated 9 inferred candidates in revision 3, accepted one in revision 4, and verified all four revisions while buffered frames stayed at zero. Tray-menu automation remains pending.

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

Read [v0.1.0-alpha.2 release notes](docs/releases/v0.1.0-alpha.2.md) and [CHANGELOG.md](CHANGELOG.md).

## License

No license has been selected yet. Treat the repository as source-available until a license file is added.
