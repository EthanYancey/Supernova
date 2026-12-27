# ADR-0002: Adjacent local Vision worker for inferred candidates

- Status: Accepted
- Date: 2026-12-26

## Context

Candidate generation needs a local model without moving frozen screen pixels
to an unapproved cloud service. Per-process `VNRecognizeTextRequest` calls
became unreliable after repeated invocations, while same-process VisionKit
analysis remained stable. Helper output must never enter the trusted base tree.

## Decision

Package `supernova-vision-ocr` beside the macOS shell. It receives RGBA over
stdin/pipe only, uses VisionKit `ImageAnalyzer` with a CVPixelBuffer inside one
persistent worker process, and returns bounded JSON transcript lines. Rust
keeps the worker in `ShellState`, retries only worker IO failure once, enforces
a 60 second timeout and 1 MiB/128-item limits, and stores results only as
Pending `inferred` candidates.

## Rejected alternatives

- Cloud OCR, because it expands screen-pixel movement beyond explicit consent.
- Temporary frame files for the helper, because it adds disk residue.
- One helper process per request, because resource teardown caused repeated
  Vision failures in validation.
- Treating OCR output as `observed`, because model inference cannot redefine
  captured evidence.

## Consequences

The model is local and offline, but macOS-only. Current VisionKit output has
full-frame geometry and a neutral `0.5` confidence; it is a conservative
candidate source rather than calibrated detection evidence. Host pixel-buffer
exhaustion remains an explicit failure with no candidate write.
