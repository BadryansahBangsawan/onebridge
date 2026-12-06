# ADR-0003: OpenAI Chat Completions as the one internal format

## Status
Accepted

## Date
2026-12-06

## Context
Clients speak OpenAI Chat Completions (omp, 9router) and sometimes the Responses API. Upstreams speak OpenAI, Anthropic Messages (freecode), NDJSON (Command Code), Gemini Web JSPB, and Cloud Code (Antigravity). Every pairwise translation would multiply code.

## Decision
Every request becomes a `ChatRequest` (OpenAI Chat Completions shape) and every answer is a stream of `ChatEvent`. Providers translate at their edge; the Responses API is adapted to `ChatRequest` in `ob-server`, except where a provider implements `Responder` natively, which still goes through the router.

## Alternatives Considered

### Responses API as the internal format
- Pros: richer item model.
- Cons: most clients and upstreams speak Chat Completions; more translation for the common path.
- Rejected: optimises for the rare case.

### Pass-through per provider with no internal format
- Pros: zero translation for OpenAI-shaped upstreams.
- Cons: router, failover, logging and system prompts would need per-provider code.
- Rejected; streams that need no rewrite are still forwarded without re-serialising (PRD §5.9.1).

## Consequences
- One SSE writer, one aggregator for non-stream requests, one failover rule.
- Fields OneBridge does not model ride in `ChatRequest::extra`.
