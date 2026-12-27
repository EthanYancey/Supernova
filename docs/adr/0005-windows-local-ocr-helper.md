# ADR-0005: Windows local OCR helper shares the candidate boundary

- Status: Accepted
- Date: 2026-12-27

## Context

ADR-0002 defines an offline macOS VisionKit worker, but Windows users need
the same local candidate capability without uploading frames. Windows exposes
local recognition through `Windows.Media.Ocr`.

## Decision

Provide a separate `supernova-vision-ocr.exe` helper using the Windows OCR
engine and the same one-shot/persistent worker protocols as the macOS helper.
The shell locates it beside `supernova-shell.exe`; it emits bounded transcript
lines, normalized word-union bboxes, and neutral `0.5` confidence. Rust still
validates and stores only Pending `inferred` candidate layers.

## Rejected alternatives

- Cloud OCR for Windows, because it violates the local evidence boundary.
- A second incompatible protocol, because it would duplicate validation and
  make cross-platform behavior diverge.
- Treating Windows OCR results as `observed`, because model output cannot
  redefine captured evidence.

## Consequences

Both desktop targets have local OCR source boundaries. Windows recognition
depends on installed OCR language packs and real Windows desktop validation;
CI compilation alone does not establish OCR quality or language coverage.
