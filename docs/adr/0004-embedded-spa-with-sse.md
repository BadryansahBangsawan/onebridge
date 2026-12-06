# ADR-0004: Dashboard as an embedded SPA, live updates over SSE

## Status
Accepted

## Date
2026-12-06

## Context
The dashboard must ship inside the binary (one file to deploy), work behind Cloudflare Access, and show live events, account status and log tail.

## Decision
A Vite + React + TanStack Router/Query SPA, built into `crates/ob-server/webui/dist` and embedded with `rust-embed` behind the `webui` feature. Live updates come from one SSE endpoint (`/api/admin/stream`) that invalidates TanStack Query caches.

## Alternatives Considered

### WebSocket
- Pros: two-way.
- Cons: the dashboard only receives live data; WebSocket needs its own auth and reconnect handling and is harder to proxy through the tunnel.
- Rejected: SSE is enough and reconnects on its own.

### Server-rendered pages
- Pros: no JS build.
- Cons: the design is an interactive app (drawers, dialogs, charts, live tail).
- Rejected.

## Consequences
- `make check` builds the web app before Cargo checks.
- Types shared with the dashboard are generated from Rust with `ts-rs`.
