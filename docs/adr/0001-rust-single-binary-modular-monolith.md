# ADR-0001: Rust, one binary, modular monolith as a Cargo workspace

## Status
Accepted

## Date
2026-12-06

## Context
OneBridge replaces six bridges (Go, Rust, TypeScript, JavaScript) with one process that sits in front of every request from omp and 9router. It runs on bbserver (2 vCPU, 4 GB RAM, swap already in use) and on the owner's Mac. Requirements: TTFT overhead under 5 ms p95, client token/s equal to upstream token/s, idle RAM under 30 MB, and module boundaries that agents cannot quietly break.

Benchmark on 2026-12-06 (Mac M4, fake upstream): for one user the TTFT overhead of Go and Rust was the same (~0.3 ms); at 100 users the gap stayed within noise (≤ 2 ms) and token/s was equal. Rust used 3–4× less RAM and 20–40% less CPU. Under heavy load with JSON parsing Rust gave about 2× the throughput and TTFT p50 ~23 ms vs ~111 ms.

## Decision
Write OneBridge in Rust (`tokio` + `axum`) as a single binary. Modules are crates in one Cargo workspace (`ob-core`, `ob-store`, `ob-router`, `ob-server`, `ob-agy`, `providers/*`, `onebridge`). Provider crates and `ob-router` depend only on `ob-core`; the binary wires concrete implementations into the traits in `ob-core`.

## Alternatives Considered

### Go, single binary
- Pros: two of the old bridges are Go; fast builds; same latency at low load.
- Cons: higher RAM and CPU on a box that already swaps; package boundaries are not enforced by the build.
- Rejected: RAM and heavy-load latency matter more here than build speed.

### Keep separate bridge processes behind 9router
- Pros: no rewrite.
- Cons: four processes on bbserver, three on the Mac, no shared dashboard, accounts and quotas spread over separate state.
- Rejected: the problem OneBridge exists to solve.

## Consequences
- Dependency direction is enforced by `Cargo.toml`: a provider importing the store fails to compile. A `cargo metadata` test guards it.
- Builds are slower and BoringSSL (`wreq`) needs `cmake` and a C/C++ compiler.
- All old bridges are rewritten from their behaviour (ADR-0005).
