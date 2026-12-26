# Supernova engineering rules

- Read `SPEC.md` and the assigned ticket before changing code.
- Do not begin implementation until the ticket has no unresolved product decision.
- `5 秒` in SPEC means wall-clock seconds.
- The complete trusted base tree must exclude C-generated layers.
- `observed`, `user_provided`, `inferred`, `generated`, and `unknown` provenance must never be conflated.
- Privacy, cloud data movement, contract compatibility, and execution handoff are one-way-door areas.
