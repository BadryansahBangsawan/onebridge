# Dashboard behaviour

Pages: Providers (`/ui/providers`), Accounts (`/ui/accounts`), Models (`/ui/models`). They read the admin API described in `.briefs/m1-admin-contract.md` through typed clients in `web/src/lib/api.ts` and TanStack Query hooks in `web/src/lib/queries.ts`; live SSE events invalidate the matching queries.

Admin contract behaviour the dashboard implements, each pinned by a test:
- Error envelope → readable `ApiError` with status/code/Retry-After (`web/src/lib/api.test.ts`).
- Accounts filter query encoding (empty values omitted) and login/test endpoints use DELETE/POST as contracted (`lib/api.test.ts`).
- SSE kinds map to the exact query keys the pages read: `account.status` → `["accounts"]`, `["providers"]`; `provider.health` → `["providers"]`; `catalog.changed` → `["models"]`; `login.state` → `["login"]` (`lib/stream.test.ts`).
- Add-provider validation: slug id, http(s) URL without credentials, header name for header auth, secret unless auth none, static model list required, `Name: value` header parsing (`features/providers/form.test.ts`).
- Account search covers name/label/group/secret hint/public details; provider+status combine; sort priority/name/recent/status; 24-per-page clamp (`features/accounts/filter.test.ts`).
- Provider tabs are built from data; capability filter treats `caps: null` as unknown and never matches; sync summary wording (`features/models/catalog.test.ts`).

## Overview, Logs, Usage (M3)

Pages `/ui/` (Overview), `/ui/logs`, `/ui/usage` read the contract in `.briefs/m3-observe-contract.md`; the Logs table is virtualised (`@tanstack/react-virtual`) and the live tail keeps at most 500 prepended rows.

- Overview derives the last 60 minutes by zero-filling server buckets so gaps are visible (`features/overview/derive.test.ts`).
- The pulse card counts `request.logged` events on top of the latest overview minute and resets the counter when a new snapshot arrives; TTFT is the overview p50 (`features/shell/Sidebar.tsx`).
- Area chart geometry keeps points inside the box with a 6 px inset and never divides by a zero max (`lib/observe.test.ts`).
- Log filters trim search text, drop empty params, and apply to live rows as well as server results, so a feed row cannot bypass an active filter (`features/logs/filters.test.ts`).
- `request.logged` payloads that lack a string `id` are ignored; unsubscribed listeners stop receiving rows (`lib/stream.test.ts`).
- Request/usage/overview query strings: `requests.list` includes only set filters, cursor and limit; `usage` always sends `days` (`lib/api.test.ts`).
- Token totals exclude `cached` (already inside input) to avoid double counting (`lib/observe.test.ts`).

## Combos, aliases, system prompts, Settings, peers (M3)

Models has Combos, Aliases and System prompts tabs (plus the System prompt tab on the model panel); Settings has Retention, Egress, Telegram, R2, agy reserve, System (version, uptime, data folder, database size, last backup, doctor checks) and Peers. Contract: `.briefs/m3-manage-contract.md`.

- Combo steps missing from the local catalog are flagged before saving and saving needs the "Save anyway" checkbox (`force`); a server `unknown_model` 400 points at the same checkbox. Steps the server marked `gone` render red and struck through. (`features/models/combo.ts`, `combo.test.ts`, `CombosPanel.tsx`.)
- A combo's name is fixed after creation (rename = delete + recreate); new names must match `[a-z0-9][a-z0-9._-]{0,47}` (`comboNameError`).
- Seed aliases cannot be deleted; only user aliases get a delete action, and a duplicate `from` shows the server's `alias_exists` message (`features/models/alias.ts`, `AliasesPanel.tsx`).
- System prompt text is capped at 32 KiB, target traversal is per kind (catalog models/combos/provider kinds, seeded `auto/*`), and the server's version is displayed and bumped by PUT. The model panel edits the prompt for exactly that model (`features/models/prompt.ts`, `PromptForm.tsx`, `PromptTests`).
- Settings secrets are write-only: a blank secret field is omitted from the PUT so the stored value survives; only the hint is rendered (`secretWrite`, `SecretField`).
- Egress writes only providers the user touched; "Remove" sends `proxy_url: null`. Accepted proxy schemes: http, https, socks5, socks5h (`egressWrite`, `proxyUrlError`).
- Peer URLs must be https, or http only for loopback; link-local `169.254.*` and `fe80:*` are refused client-side too (`peerUrlError`). Peers poll every 30 s; Test reports latency or the server's timeout text.
- Retention (1–365 days, 1–60 backups) and agy reserve (0–50) are range-validated before the PUT (`retentionErrors`, `agyErrors`).
- The System card absorbed the old Server rows and adds uptime, data folder, database size, last backup and the doctor check list.

## Not built yet

- Logs has controls for search, provider and ok/error only; date range, account, key and exact error-code filters exist in the client without controls.
- Custom provider instances show neutral tiles on Overview (the contract has no provider `kind`).

- Provider stat boxes (requests, TTFT p50, success rate) and "Test all": the M1 admin API has no request stats or bulk test endpoint.
- Per-account `auto_ad` toggle: the API exposes `details.auto_ad` read-only; FreePi's provider-level toggle writes `settings.auto_ad`.
- Auto profiles, combos and system prompt editors (M3+).
