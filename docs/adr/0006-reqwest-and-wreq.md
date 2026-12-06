# ADR-0006: `reqwest` for upstreams, `wreq` only where a browser TLS fingerprint is needed

## Status
Accepted

## Date
2026-12-06

## Context
Gemini Web checks the TLS and HTTP/2 fingerprint of the client; gsb used `bogdanfinn/tls-client` to look like Chrome. Every other upstream is a normal HTTPS API.

## Decision
Use `reqwest` with rustls for freecode, FreePi, the free lane, Command Code, Antigravity and `openai-compat`. Use `wreq` (BoringSSL, browser emulation) only in the `gemini` provider.

## Alternatives Considered

### `wreq` everywhere
- Pros: one client.
- Cons: BoringSSL in every build path, larger binary, fingerprints that other upstreams do not need and that could look odd to them.
- Rejected.

### `reqwest` everywhere
- Rejected: Gemini Web needs the Chrome fingerprint.

## Consequences
- `ob-core::http` builds the `reqwest` client; the `gemini` crate owns its `wreq` client.
- The build needs `cmake` and a C/C++ compiler for BoringSSL.
