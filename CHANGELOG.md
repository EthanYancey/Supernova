# Changelog

All notable changes use semantic versions. This project is currently pre-1.0 and does not promise compatibility for development-era snapshots.

## Unreleased

### Added

- Typed PAI EAS `DescribeServiceRollout` observation for Pending, Running, Paused, Completed, and Failed phases, revision identifiers, and replica progress. Unknown or malformed states fail closed, and explicit reconciliation rolls Failed canary or active releases back to the previous state.
- Windows capture privacy inspection now checks the active input desktop, each observed window's display affinity, and UI Automation's focused-element `CurrentIsPassword` property. `Winlogon` secure desktops and focused password fields pause capture, non-zero display affinity marks a protected window, and missing or unknown inspection state fails closed before pixels are requested.
- Added a macOS Seatbelt audit for the capture test binaries. The script proves a writable path and loopback bind outside the sandbox, verifies both are denied inside it, then runs synthetic capture and boundary tests with OS-enforced `file-write*` and `network*` denial.
- Added the minimal `supernova-shell` Tauri 2 desktop window and system tray. The window binds live status and controls; closing it hides to the tray so capture status stays visible. The tray icon changes color with capture state and exposes Pause, Resume, Clear, Show, and Quit actions.
- Added an explicit opt-in Start Supernova at login setting. It is default-off and only changes the OS login registration after the user toggles it.
- Added a Freeze control to the minimal shell. It freezes the current capture, builds the deterministic accessibility-first observed structure and PNG assets, keeps the latest snapshot in memory until the next freeze, Clear Buffer, or exit, and displays evidence, frame, object, unknown-region, and asset counts. Pixels stay in memory unless the user explicitly saves the project.
- Added the `supernova-mask-refinement` core for derived grayscale mask/alpha cleanup. Edits preserve the base alpha, always carry `user_provided` provenance, validate bounds and PNG format, and reject tampered serialized masks.
- Windows shell cross-check now compiles and passes strict Clippy with the repaired MinGW `windres` toolchain; real Windows-device behavior remains a separate validation task.
- The shell now displays the latest frozen observed structure as a read-only object list with role, label, state, provenance, visibility, confidence, bbox, and unknown regions.
- The shell now exposes derived mask alpha refinement: list refinable masks, set one alpha pixel, and reset to the original. Edits remain in a separate in-memory map with `user_provided` provenance and never modify frozen assets.
- The shell now supports renaming observed nodes through the existing correction layer. Effective labels and `user_provided` provenance update in the view while frozen observed structure stays unchanged.
- The shell node editor now also sets role and state through the correction layer. Clearing state writes an explicit `null`; frozen role and state remain unchanged.
- The shell node editor now supports reparenting, Z-order correction, append-only user notes, and exclusion toggling through the same correction layer.
- Added LIFO undo for the latest structural correction. Undo removes one correction record and replays the remaining layer without touching frozen evidence.
- Added Merge and Split corrections in the shell. Derived groups/splits appear separately from frozen geometry nodes with `user_provided` provenance; invalid IDs, collisions and insufficient targets fail closed.
- Added Redo for undone structural corrections. Undo preserves a LIFO redo stack; a new correction discards redo history, and Freeze/Clear release both stacks.
- Added explicit local project saving in the shell. One click writes the frozen capture frames, observed structure, crop/mask assets, correction layer, and derived mask PNGs through `ProjectStore`, reloads the new revision for verification, and reports the revision, path, and counts. Empty directories, missing frozen state or assets, capture frame hash mismatches, and locked projects fail without replacing the latest revision.
- Added read-only offline project opening in the shell. `open_project` loads the latest local revision, replays its current version with the stored correction layer, and displays evidence, version generation metadata, asset/correction/refined-mask counts, and the effective observed tree without invoking screen capture. Empty, missing, or corrupted projects fail explicitly.
- Added offline version replay and comparison in the shell. Opened projects list stored versions, let the user switch the read-only view while keeping the stored current pointer visible, and compare any two versions for ancestry and added, removed, or changed targets and unknowns. Unknown version IDs fail explicitly and replay never mutates the saved project.
- Added a native task-contract form and portable export flow. Users can preview draft completeness before approval, approve and save a contract into a new project revision, then export a self-contained bundle with manifest, structure/version/correction JSON, task JSON/Markdown, annotated crop/mask, raw capture frames, observed assets, and refined masks. The exported task evidence keeps bare asset SHA-256 separate from capture frame hashes and returns Markdown for manual copy.
- Added an explicit Copy Task Markdown action after export. The command rejects empty payloads, writes the exported contract Markdown through the official Tauri clipboard manager, and reports the copied character count; it never writes the clipboard automatically.
- Save Project now appends a new frozen evidence snapshot into an existing project revision instead of replacing earlier evidence. New evidence uses `assets/evidence/<id>/...` namespacing for colliding crop/mask/refined assets, repeated saves append only new correction records as new layers, persisted correction removal/rewrite is rejected, and open/contract/export default to the most recently created evidence.
- Version replay now has an explicit Make Current action. Selecting an older version and clicking Make Current persists the same version-tree pointer in a new project revision, preserves all trees/corrections/assets, and returns the reloaded current view.
- Version replay now lets the user set an explicit `draft`, `accepted`, or `rejected` status. Status changes persist in a new project revision, keep the selected evidence/version visible, and are reported by comparisons without rewriting tree payloads or correction layers.
- Task-contract drafts can now be saved into a project revision and edited under the same task ID before approval. `ProjectDocument::replace_draft_contract` replaces only non-approved drafts, approval transitions the stored draft in place, and already approved contracts remain immutable.
- Opened project versions can now be loaded into the in-memory editor. The shell reconstructs raw capture frames from stored RGBA assets, seeds persisted corrections, supports namespaced masks, and saves new edits as appended layers on that exact evidence/version. Clear or a new Freeze discards the edit target without writing disk.
- Project revision history is now selectable and restorable. `ProjectStore::load_revision` reads a specific immutable revision, and restore writes that snapshot as a new revision while retaining all prior files. Restoring the current revision or an unknown revision is rejected.
- Feedback-driven child versions are now available from a loaded editor state. The child keeps the same trusted observed base payload and evidence, records required feedback summary/details, inherits current editor corrections as a separate correction layer, and becomes the current version in a new revision. The in-memory editor is released after success.
- Portable exports can now be verified in place. `verify_bundle` re-reads the manifest, validates every required file's size, SHA-256, and bundle asset type, and the shell exposes Verify Export with the checked task/evidence/file count.
- Project history can now be verified in full. `ProjectStore::verify_all_revisions` loads every revision and validates its document, assets, and hashes; Verify Project reports the checked revision sequence while the latest revision remains independently loadable if an old revision is damaged.
- Derived masks now have an in-shell canvas preview and brush painting. `get_mask_preview` exports only the derived grayscale PNG, while `paint_mask_alpha` applies point or bounded radius fills; the frozen base alpha and observed assets remain unchanged and UI keeps numeric coordinate edits available.
- Normalized geometry editing is now a separate correction operation. `TargetView` carries an optional fixed-precision bbox, `SetGeometry` is baseline-checked and marks `user_provided`, and the shell edits observed or derived node bounds without modifying the observed `ObservedStructure` payload.
- Portable export now lets the user choose the annotated PNG source explicitly; the default remains the first target crop, and observed crop/mask assets can be selected from the opened structure.
- Added a capture-disabled native startup smoke path. `SUPERNOVA_SHELL_DISABLE_CAPTURE=1` skips the polling thread, and `scripts/smoke_native_shell_no_capture.sh` launches the release app for two seconds without reading screen pixels, verifies Launch Services registration and process liveness, and checks for fatal startup errors.
- Candidate layers are now persisted in project revisions and reviewable in the shell. A local heuristic generator emits `inferred` candidates separately from the observed base; Pending candidates can be accepted or rejected once, review state survives save/reload, and accepted candidates never overwrite base nodes, unknowns, or user-derived IDs.
- External or local model proposals can now be imported from a bounded JSON file (1 MiB maximum) into a new independent candidate layer. Proposals accept only `generated` or `inferred` provenance, always enter as Pending, and reject duplicate target IDs, observed/unknown collisions, reserved user-derived IDs, invalid bounds/confidence, invalid parents, and `evidence_refs` unbound from the selected evidence frames, base targets, or unknown regions without writing a revision.
- The native observed tree is now expandable, collapsible, and directly selectable with keyboard-accessible controls. Rows render depth-first with indentation for observed and derived nodes, collapsing hides the whole descendant subtree without touching backend state or creating versions, and per-row merge checkboxes populate the existing multi-target Merge action in tree order.
- Native project, bundle, candidate JSON, and export path fields now provide Browse actions backed by the official Tauri dialog plugin. Directory pickers return folders, the candidate picker filters JSON, cancel preserves the existing input, errors are explicit, and selecting a path never opens, imports, exports, or persists anything by itself.
- The desktop shell now provides Offline Update Verification. It reads a local signed manifest, Ed25519 SPKI public key, and artifact; validates schema, platform, semantic version, streaming SHA-256/size, key ID, and signature in Rust; reports whether a verified release is newer; and rejects tampered fields/artifacts. It never downloads or installs and does not replace a production trust root or live updater.
- Tray menu event IDs now dispatch through a typed pure command mapper covered for Pause, Resume, Clear, Show, Quit, and unknown IDs, keeping native menu wiring auditable while real OS menu click automation remains pending.
- Added a real local Apple Vision OCR candidate model on macOS. `Generate Model Candidates` reads the selected frozen frame in memory through a signed adjacent `supernova-vision-ocr` helper, emits text/confidence/normalized bbox observations, and stores them only as a separate Pending `inferred` layer. The model runs locally without network access; output and candidate limits are enforced before any revision is written.
- Desktop UI now defaults to Simplified Chinese (`lang=zh-CN`) and offers a local Simplified Chinese / English selector in Settings. Static headings, main controls, panel copy, operation/status options, and major dynamic success/rejection status messages switch immediately and persist in local WebView storage; evidence content, paths, and raw backend diagnostics remain untranslated technical output.
- Portable exports now include `candidates.json` (`supernova.candidates/v1`) with accepted/pending/rejected candidate layers. `verify_bundle` validates candidate schema, evidence/base-version binding, base collisions, and reserved user-derived IDs.
- Portable bundles can now be imported into a new project revision. Import verifies the bundle first, reconstructs evidence archive/versions/corrections/conflicts, stores the approved task contract and candidate layers, copies all referenced bundle assets, and rejects existing destination directories.
- Added local packaging scripts for the Apple Silicon macOS ad-hoc app/DMG/ZIP and the Windows x86_64 GNU cross-target ZIP. The macOS script verifies the generated bundle with `codesign --strict`; artifacts and `SHA256SUMS.txt` stay under ignored `target/package/` and are explicitly non-notarized development packages.
- Added a GitHub Actions CI gate: macOS runs format, shell UI interaction tests, full workspace tests, strict Clippy, and a release shell build; Ubuntu cross-checks strict Clippy and release compilation for `x86_64-pc-windows-gnu`.
- Added `scripts/release_update.mjs`, an offline Ed25519 release manifest signer/verifier plus content-addressed staging and rollback drill. It binds product, channel, target, semantic version, timestamp, artifact size/SHA-256, and signing key ID; same-size artifact tampering, signed-field mutation, downgrade/replay, channel mismatch, corrupt previous release, and failed-state mutation are rejected. It is local release tooling, not a live updater.
- Packaging scripts now emit signed update manifests when `SUPERNOVA_RELEASE_PRIVATE_KEY` is set: macOS signs both ZIP and DMG as `macos-arm64`, Windows cross signs its ZIP as `windows-x86_64`, and `SUPERNOVA_RELEASE_CHANNEL` selects the signed channel (default `internal`). Without the key, existing unsigned packaging output is unchanged and no private key is printed or stored in the repository.

### Verified

- Native AX/UI automation on the rebuilt capture-disabled ad-hoc app opened a generated project fixture (revision 1), loaded its corrected evidence/version into the editor, clicked Save Project to create revision 2, reopened revision 2, verified 2 revisions, generated 9 inferred candidates in revision 3, accepted one candidate in revision 4, verified all 4 revisions, and quit. Buffered capture stayed at `0 frame(s), 0 byte(s)` throughout.
- Rebuilt ad-hoc `Supernova.app` with `SUPERNOVA_SHELL_DISABLE_CAPTURE=1` and bound it through native AX/UI automation. AX reported `WATCHING`, `0 frame(s), 0 byte(s)`; real clicks changed Pause to `PAUSED`, Resume back to `WATCHING`, Clear stayed empty, Freeze showed `capture buffer is empty`, invalid Open showed `project has no revisions`, and Save without freeze showed `no frozen evidence`. The app was quit after the test.
- The capture-disabled release shell registered with macOS Launch Services (`ASN:0x0-0x1c71c7-"supernova-shell"`) and stayed alive for 2 seconds. `System Events` UI scripting was blocked by missing Automation permission, so real button/tray clicks remain unverified rather than silently skipped.
- `scripts/package_macos_adhoc.sh` produced a valid ad-hoc signed `Supernova.app`, ZIP, and DMG with SHA-256 inventory; `scripts/package_windows_cross_zip.sh` produced a PE32+ executable ZIP with SHA-256. No Developer ID, notarization, Windows Authenticode, or updater signing existed in this environment.
- `scripts/test_shell_ui.mjs` runs the shell HTML script against a mock DOM/Tauri IPC and verifies 190 assertions: default Simplified Chinese and English switching/persistence/native-title invocation, dynamic status/placeholder/aria/option localization, capture status/controls, persisted autostart status/error rollback, native directory/JSON/public-key/artifact path browsing/cancel/error behavior, offline release verify/update/no-update/rejection, Freeze, derived-mask canvas preview/brush painting, geometry bound editing, hierarchy expand/collapse/selection/multi-select merge, heuristic/local-model candidate generation and review/model-proposal import, save/open/bundle import/revision restore/project-history verification/evidence selection/version replay/compare/make-current/status update/load-into-editor/feedback child version, contract preview/draft persistence/approval, portable export with annotated source selection/verification, clipboard copy, and failed-open cleanup.
- `scripts/test_release_update.mjs` passes 36 assertions for semantic-version ordering, Ed25519 manifest signing and verification, artifact integrity, atomic staging, rollback success/failure recovery, and all CLI commands using ephemeral test keys.
- An offline release drill used an ephemeral Ed25519 key in `/private/tmp` to sign the actual ad-hoc macOS ZIP as `0.1.0-alpha.2` and the actual DMG as a synthetic next version, verified both checksums, staged both, rolled back to `0.1.0-alpha.2`, and re-verified the active stored artifact. The temporary key, manifests, and content-addressed state were deleted after the drill.
- Packaging integration was exercised with a fresh ephemeral key: `package_macos_adhoc.sh` emitted and verified manifests for the actual ZIP and DMG, and `package_windows_cross_zip.sh` emitted and verified a `beta` manifest for the actual Windows cross ZIP. The temporary private key and generated manifests were deleted; `target/package` remains ignored.
- The ad-hoc macOS app with dialog support was exercised with capture disabled: clicking project Browse opened the native `Open` sheet with the expected title, Cancel returned to the app with the input unchanged and explicit canceled status, and buffered capture stayed at `0 frame(s), 0 byte(s)`.
- Native cross-language offline update verification passed with a Node-generated Ed25519 manifest: the Rust client verified the newer `0.1.0-alpha.3` beta artifact, displayed digest/key/version status, then rejected a same-size one-byte artifact mutation with explicit SHA-256 mismatch while capture remained empty. All temporary signing material and the temporary app bundle were deleted.
- The compiled Apple Vision helper recognized synthetic `Save Project` text from a 640×240 RGBA frame and emitted JSON with confidence `1` and a valid top-left normalized bounding box; Rust integration maps helper JSON only to Pending inferred candidates and rejects missing/empty/malformed/over-limit helpers without adding revisions.
- Native packaging verification of the default Simplified Chinese UI found and fixed missing long-copy/autostart/language labels plus section aria-labels; the rebuilt capture-disabled app exposed Chinese title, controls, placeholders, long descriptions, language selector, and `0 帧，内存 0 字节` through CUA.
- A controlled `cn-shanghai` PAI retry created the official `AliyunServiceRoleForPAIWorkspace` service-linked role, updated a synthetic model version in a new `supernova_dev_1716` workspace, read back `Approved`, and deleted the version, model, and workspace. The synthetic gate values exercise API metadata only and are not model-quality evidence.
- No KMS plan was purchased and no DLC/EAS paid compute or job was created. The account's single legacy KMS key remains `PendingDeletion`; Shanghai dedicated KMS pricing and the prerequisites for a useful DLC/EAS run are recorded in the 0008B ticket.

### Fixed

- Persisted autostart state now updates both the checkbox and explanatory note after launch. A native capture-disabled relaunch reproduced the old stale “Off by default” note with checkbox value 1; the rebuilt package now reads `Value: 1` with `Enabled for this login account.` and returns to the explicit Off state after disabling. UI regression covers persisted true, successful disable, failed change rollback, and re-enable.
- Project save and export fixtures now distinguish capture frame hashes (width + height + RGBA bytes) from contract primary-asset SHA-256 (raw bytes), so real captured frames pass project-store validation instead of failing `FrameHashMismatch`.
- Portable export now accepts non-empty RGBA byte payloads for `frames/*.rgba` assets instead of rejecting real capture frames as unsupported images; annotated images and observed crop/mask assets still require valid image signatures.
- macOS capture privacy now treats `kCGWindowSharingNone` (`0`) as protected, `ReadOnly` (`1`) and `ReadWrite` (`2`) as readable, and missing or undocumented values as unknown/fail-closed. `ReadOnly` is normal for capturable application windows and previously caused a real TextEdit window to be incorrectly blocked.

## v0.1.0-alpha.2 - 2026-12-22

### Added

- Alibaba Cloud `cn-shanghai` adapter crate for signed ACS3/OSS V4 requests, OSS KMS-encrypted partitioned package storage and lifecycle retention, KMS asymmetric verification, PAI AIWorkspace model registration, PAI DLC training polling/cancellation with signed structured gate reports, typed PAI EAS rollout control, and ActionTrail lookup.
- ModelOps asynchronous training polling with `poll` as the single training-backend entry point, including a retryable state so transient cloud errors do not permanently fail running jobs.

### Security

- Aliyun credentials are loaded from standard environment variables, redacted from Debug output, and verified with STS `GetCallerIdentity`; root and unknown principals are rejected.
- Inference and training OSS partitions reject shared KMS keys; OSS writes require SSE-KMS and forbid overwrite; deletion is verified by a follow-up HEAD request, and cleanup failures are surfaced.
- OSS adapters require dedicated `supernova-*` buckets and `supernova/` object prefixes; PAI artifact/model, DLC gate report, EAS service, and ActionTrail resource scopes reject other-project values.
- Lifecycle policies enforce 1-day inference, 60-day training, and 30-day backup retention.
- EAS promotion requires a newer version, rollback requires a smaller version, and failed promotion compensation removes the rollout and restores the previous version.

### Known Limits

- A controlled `cn-shanghai` smoke run verified dedicated OSS SSE-KMS write/read/delete, four lifecycle rules, PAI model/version creation, resource-scoped ActionTrail lookup, and cleanup. It used only synthetic payloads and a dedicated temporary RAM identity.
- Full live validation is still incomplete. The account allowed one KMS CMK, so training-key separation and KMS asymmetric verification were not exercised live. PAI model-version update was blocked by the account's missing `AliyunServiceRoleForPAIWorkspace`. No EAS service/compute or DLC compute resource existed, so real training execution and EAS rollout promote/rollback remain unverified.
- The test KMS key is in the mandatory deletion window; the run did not claim immediate physical deletion for KMS.

## v0.1.0-alpha.1 - 2026-12-22

### Added

- Privacy-gated 5-second capture ring buffer.
- Immutable evidence and bounded version/correction model.
- Observed structure v2 with accessibility adapters, deterministic pixel fallback, explicit unknowns, provenance, occlusion, crops, and masks.
- Headless workbench controller, regeneration feedback, calibration samples, version history, rollback, conflict confirmation, and audited snapshots.
- Versioned task contract, Markdown bridge, local revision store, replay, and portable export.
- Provider-neutral candidate, routing, consent, retention, deletion, training-gate, signing, canary, rollback, and audit control plane.

### Security

- Fail-closed privacy policy and memory-only capture boundary.
- Strict observed/unknown/user/generated namespace separation.
- Non-serializable authorization capabilities, consent epochs, trusted clock, and single-use routed grants.
- Explicit deletion, backup, training cancellation, adapter compensation, and failure audit states.

### Known Limits

- No native desktop shell, real cloud adapters, real training/KMS/signing/deployment, 300-task benchmark, or v1.0.0 release approval.
