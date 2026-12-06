# ADR-0005: Rebuild every bridge from its behaviour, not its code

## Status
Accepted

## Date
2026-12-06

## Context
The old bridges come from several authors and licences (MIT, GPL-3.0 for freepi-bridge), languages, and quality levels. A code scan on 2026-12-07 found locks held across awaits, fail-open config flags, and missing timeouts.

## Decision
Each provider starts from a behaviour note (`docs/behavior/<provider>.md`): endpoints, headers, auth flow, stream shape, error codes, limits, quirks, built from the old source and redacted traffic recordings. Code is written new for OneBridge. Exception: `agyp`, which the owner wrote, is ported directly.

## Alternatives Considered

### Port each bridge's code to Rust line by line
- Pros: faster start, fewer behaviour gaps.
- Cons: carries over known bugs and the structure of six different designs; GPL code would bind OneBridge.
- Rejected.

## Consequences
- Parity tests compare old bridge and OneBridge against the same fake upstream before an old bridge is shut down.
- Behaviour notes become the place to record upstream changes.
