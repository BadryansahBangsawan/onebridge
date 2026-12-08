# Dashboard v3 — "Clear UX"

Source design: Pairdraw `main:tab-5`, page "v3 — Clear UX" (`1558472420:17216`). Owner approved the change list on 2026-12-08.

## Goal
Bring the web dashboard to the v3 layout without losing any existing function, and back every new control with real server data. Motion (motion.dev) adds stronger animation; all of it respects `prefers-reduced-motion`.

## Decisions (owner, 2026-12-08)
- All server logic the design needs is built now: combo step-over conditions, global failover policy, per-attempt request timeline, custom-provider "Test connection" and unknown-model mode, combo stats, usage by key/provider with tok/s and period deltas, Antigravity card stats.
- Animation library: `motion` (motion.dev), wrapped in `web/src/ui/motion.tsx`.
- Logs keeps the old date-range, status and error-code filters behind a "More filters" control.

## Navigation
Monitor (Overview, Logs, Usage) · Configure (Providers, Accounts, **Routing**, Models) · System (Settings). Host switch becomes a `Mac | bbserver` segmented control.

## Moves
- Combos, Auto profiles and Aliases leave Models for the new Routing page (tabs: Combos & Auto / Aliases & Prefixes / Global Failover Policy).
- Bench and System prompt move into the Models inspector (Test / Prompt / Override / Bench) plus a "Run bench" header button.
- Request detail in Logs becomes a side panel with routing-path chips and a per-attempt timeline.
- Settings splits into tabs: Access & Keys / Peers & Egress / Alerts & R2 Backup / Retention & Bench / System & Import.

## New UI
Connect client dialog, Overview KPI strip and attention actions, combo editor side panel, auto-profile dialog with live top-3, Providers card actions and stats, Accounts bulk bar with Priority, Usage stacked-by-provider chart and performance table, Settings doctor card.

## Done when
- Every v3 frame (desktop, dialogs, mobile 390 px) is matched; every control does something real.
- `make check` passes; each new server rule has a test that fails without it.
- Browser pass at 1440×900 and 390×844 on every page, including empty, error and reduced-motion.
- An older peer that lacks a new field still renders (the UI hides what the server does not send).
