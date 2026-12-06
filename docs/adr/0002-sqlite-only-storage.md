# ADR-0002: SQLite as the only storage

## Status
Accepted

## Date
2026-12-06

## Context
OneBridge has one owner, a few dozen accounts, and request logs measured in thousands per day. It runs on bbserver next to MariaDB, Postgres and Redis, but must also run alone on the Mac. Requests must never wait for disk.

## Decision
One SQLite file (`onebridge.db`, `rusqlite` with bundled SQLite) in WAL mode. One writer thread owns all writes; request logs and events reach it through a bounded channel and are dropped (and counted) when it is full. Readers use a small pool. Migrations are embedded SQL files applied in order, add-only. Backups use `VACUUM INTO` plus `PRAGMA quick_check`.

## Alternatives Considered

### Postgres on bbserver
- Pros: already installed there; concurrent writers.
- Cons: a second process to run on the Mac; network hop; more to back up and restore.
- Rejected: volume is tiny and there is one writer.

### Flat JSON files per account (as the old bridges do)
- Pros: simple, easy to inspect.
- Cons: no atomic multi-row changes, no queries for logs and usage, file locking across tasks.
- Rejected: logs, usage heatmaps and dedupe need queries.

## Consequences
- The hot path reads only from in-memory snapshots; SQLite is written behind.
- Under extreme load some log rows can be dropped; the dashboard shows the drop counter.
- A single file makes backup and restore one copy.
