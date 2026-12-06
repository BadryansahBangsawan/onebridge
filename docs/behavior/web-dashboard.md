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

## Not built yet

- Logs has controls for search, provider and ok/error only; date range, account, key and exact error-code filters exist in the client without controls.
- Custom provider instances show neutral tiles on Overview (the contract has no provider `kind`).

- Provider stat boxes (requests, TTFT p50, success rate) and "Test all": the M1 admin API has no request stats or bulk test endpoint.
- Per-account `auto_ad` toggle: the API exposes `details.auto_ad` read-only; FreePi's provider-level toggle writes `settings.auto_ad`.
- Auto profiles, combos and system prompt editors (M3+).
