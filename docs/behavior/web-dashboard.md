# Dashboard behaviour

Look: the dashboard follows the Pairdraw design page "v2 — Modern" in `design/onebridge-dashboard.fig` (desktop 1440 and phone 390 frames, the Add account / Add provider / Auto profile dialogs and the model System prompt panel). Settings has an API docs dialog with the loopback base URL and a curl quickstart.

Pages: Providers (`/ui/providers`), Accounts (`/ui/accounts`), Models (`/ui/models`). They read the admin API described in `.briefs/m1-admin-contract.md` through typed clients in `web/src/lib/api.ts` and TanStack Query hooks in `web/src/lib/queries.ts`; live SSE events invalidate the matching queries.

Admin contract behaviour the dashboard implements, each pinned by a test:
- Error envelope → readable `ApiError` with status/code/Retry-After (`web/src/lib/api.test.ts`).
- Accounts filter query encoding (empty values omitted) and login/test endpoints use DELETE/POST as contracted (`lib/api.test.ts`).
- SSE kinds map to the exact query keys the pages read: `account.status` → `["accounts"]`, `["providers"]`; `provider.health` → `["providers"]`; `catalog.changed` → `["models"]`; `login.state` → `["login"]` (`lib/stream.test.ts`).
- Add-provider validation: slug id, http(s) URL without credentials, header name for header auth, an optional API key (left empty, each account brings its own key; v0.1.25), static model list required, `Name: value` header parsing (`features/providers/form.test.ts`).
- Account search covers name/label/group/secret hint/public details; provider+status combine; sort priority/name/recent/status; 24-per-page clamp (`features/accounts/filter.test.ts`).
- Provider tabs are built from data; capabilities arrive as `yes`/`no`/`unknown` (`ob_core::Cap`) and only `yes` counts: `unknown` and `caps: null` never match a capability filter and show no chip, an all-unknown row shows a dash; sync summary wording (`features/models/catalog.test.ts`).

## Overview, Logs, Usage (M3)

Pages `/ui/` (Overview), `/ui/logs`, `/ui/usage` read the contract in `.briefs/m3-observe-contract.md`; the Logs table is virtualised (`@tanstack/react-virtual`) and the live tail keeps at most 500 prepended rows.

- Overview derives the last 60 minutes by zero-filling server buckets so gaps are visible (`features/overview/derive.test.ts`).
- The pulse card counts `request.logged` events on top of the latest overview minute and resets the counter when a new snapshot arrives; TTFT is the overview p50 (`features/shell/Sidebar.tsx`).
- Area chart geometry keeps points inside the box with a 6 px inset and never divides by a zero max (`lib/observe.test.ts`).
- Log filters trim search text, drop empty params, and apply to live rows as well as server results, so a feed row cannot bypass an active filter (`features/logs/filters.test.ts`).
- `request.logged` payloads that lack a string `id` are ignored; unsubscribed listeners stop receiving rows (`lib/stream.test.ts`).
- Request/usage/overview query strings: `requests.list` includes only set filters, cursor and limit; `usage` always sends `days` (`lib/api.test.ts`).
- Token totals exclude `cached` (already inside input) to avoid double counting (`lib/observe.test.ts`).
- The Logs status chip shows the row's `http_status` (the HTTP status the client got); a server that does not send it gets the plain `ok`/error-code label, never a guessed code (`features/logs/RequestTable.test.ts`).
- Beside a 4xx/5xx chip, the common error codes read as short words (round 8): `no_active_account` "no account", `account_cooling` "cooling", `account_busy` "busy", `upstream_error_reply` "upstr", `upstream_empty_stream` "empty", `upstream_first_byte_timeout` "timeout", `model_not_found` "no model"; other long codes are cut to 7 characters. The full code is in the tooltip and the detail panel.
- Without a recorded timeline the request lifecycle lists only what the row carries (received, routed without a time, first token at TTFT, done at the duration); it never invents a step time or an endpoint (`features/logs/RequestDetail.test.ts`).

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

- Custom provider instances show neutral tiles on Overview (the contract has no provider `kind`).
- Auto profiles cannot require a `json` capability (shown in the design; `ob_core::ModelCaps` has tools/vision/reasoning only, as in PRD §5.6.2).

## M4 screens (account logins, forecasts, auto profiles, bench)

- Quota forecast: card shows the soonest `eta_exhausted_ms`; <1 min or past → "any minute", <1 h → minutes, <1 d → hours, <7 d → days, else weeks; cards without an ETA show nothing (`web/src/features/accounts/forecast.test.ts`).
- Paste fallback rejects before the round trip: Gemini requires the same core groups as `ob-gemini` (`SID`, `SAPISID`, `__Secure-1PSID` or `__Secure-3PSID`, `OSID` or `__Secure-OSID`) from a Cookie header, F12 table, gsb JSON or a cookie-exporter JSON array (sent to the server as a Cookie header); Command Code requires a `user_…` key or an `auth.json` object; Antigravity requires JSON containing `refresh_token`/`refreshToken`, including nested `tokens` (`paste.test.ts`).
- Popup login: `flow: "popup"` shows the server `message`, a "Waiting for the Chrome window…" status and the deadline; `capabilities.browser_login=false` disables Isolated browser (badge "Host only") and selects Paste cookies; if the server still answers `409 browser_login_unavailable` (capabilities went stale), the dialog shows its message in the error alert and keeps the form (browser pass).
- Auto profiles: PUT body has no `candidates`/`seed`; name is immutable when editing; names allow lowercase/digits/`-_/`; min context is a whole number; at least one weight must be > 0; seed profiles render without Delete (`auto.test.ts`).
- Bench budget: every registry provider gets an input (default 20); stored providers outside the registry stay; budgets are whole numbers ≥ 0; start time is 24-hour `HH:MM`; score tone is ok ≥ 80, warn ≥ 60, else bad (`bench.test.ts`).
- Endpoints: `/api/admin/auto-profiles/{name}` encodes `/` as `%2F`; `/api/admin/bench?model=` omits the empty filter; `/api/admin/bench/run` accepts `{}`; the budget lives under settings key `bench` (`web/src/lib/api.test.ts`).
- Stream kinds `auto.*` invalidate `["auto-profiles"]`, `bench.*` invalidate `["bench"]` (`web/src/lib/stream.test.ts`).

Verified against the contract mock at 1440×900 and 390×844, and on 2026-12-07 against a live `ob-server` with a fake upstream (every page, both sizes).

## Sign-in audit fixes (2026-12-07, v0.1.4)

- FreePi (`flow: "connect_url"`) shows the confirmation code and the sign-in link, each with its own Copy button (`AddAccountDialog.test.tsx`). FreeCode's device-code dialog went with the provider in v0.1.23; the dialog still renders a `device_code` flow if a provider starts one.
- A `done` login closes the dialog and refreshes accounts, providers, models and overview. Cancel, ×, Escape and the backdrop all send `DELETE /api/admin/login/{id}` while a login is pending; Cancel shows "Sign-in was cancelled" and keeps Name and Group (`AddAccountDialog.test.tsx`).
- Provider tiles come from `GET /api/admin/providers`: `agy` (Antigravity) appears only where the server built it (the Mac, or a host with `ONEBRIDGE_EGRESS_ANTIGRAVITY`), and custom `openai-compat` providers are always listed.
- Login polling keeps going after a transient network error, clamps the interval to at least 500 ms and stops on 404 (`queries.test.ts`).
- Account actions, the confirm dialog and bulk selection reset between accounts and after a delete (`AccountManagement.test.tsx`).

Browser pass: FreePi start → waiting → cancel against the live FreePi API, fake Command Code key → inline rejection, at 1440×900 and 390×844.

## Live-test fixes (2026-12-07)

- The request timeline counts offsets from the first event (`timelineOffset` in `web/src/features/logs/filters.ts`): the request row's `ts_ms` is the end time.

## PRD completion (2026-12-07, v0.1.5)

- **Host switch** (PRD §7): the sidebar lists This host (`host_name`) and every peer. Choosing a peer routes every `/api/admin/*` call through `/api/admin/peers/{id}/*` (`adminPath` in `web/src/lib/api.ts`) and the live stream through `/api/admin/peers/{id}/stream`; the choice is kept in localStorage, the page title and header show the host, and a down peer shows its last healthy time, Retry and a way back to the local host (`PeerDownBanner`).
- **Add account**: "Add to" selector (This host + peers, hidden without peers). Sign-in flows send `target_peer`; paste and API key go through `POST /api/admin/peers/{id}/accounts`. `peer_unreachable`, `peer_rejected` (opens Proxy and egress) and `identity_mismatch` have their own messages; done names the host that got the account.
- **Account actions**: Choose models (Command Code, checklist from the catalog, `PATCH models`), Rotate cookies now (Gemini), Log in again (`account_id`), per-account Report ads (FreePi `auto_ad`), Unlock for `quarantined` accounts (PRD §5.9: only opened manually). Cards show the cooldown countdown and reason, FreePi token expiry.
- **Providers**: stat boxes from `stats_24h` (requests 24 h, TTFT p50, success rate) and Test all (`POST /api/admin/test-all`) with per-provider results; inline FreePi Report ads.
- **Logs**: filters for time range (15m/1h/24h/7d/All/custom), account, API key and error code (options from `GET /api/admin/requests/facets`), kept in the URL.
- **Models**: Override tab in the model panel (display, context, tools/vision/reasoning yes/no/unknown), an Overridden badge, Reset to synced values; auto-profile candidate scores are shown on 0–100 (`candidatePercent`; the router scores on 0..sum of weights).
- **Settings**: read-only Server card (bind, port, admin key set and its origin, master key source and file), API key Rotate (new token shown once), Import from old bridges (sources found on this host with account counts, Import, results), Telegram quota-low threshold (1–50), R2 form on the full default shape (`normalizeR2`).
- Browser pass 2026-12-07 on a live build: every page at 1440×900 and 390×844 without horizontal overflow or console errors; host switch between two instances; key rotation; a model override that survives a catalog sync.

## Provider readiness from the server (2026-12-08, v0.1.9)

- Provider cards, Overview and the sidebar show the server's `health`, `accounts_ready`, `accounts_total`, `accounts_blocked` and `accounts_disabled` as they are; the browser does not re-derive readiness (owner report: FreeCode showed Healthy while its only account was expired).
- Cards add per-account callouts with actions: expired → Re-login (login providers) or Update key (API-key providers); paused → Resume; quarantined → Unlock. Expired and paused on one card show both actions. A per-model cooldown is an informational note that never lowers readiness; the account pill stays Active. Since 2026-12-09 it names the model ("glm-5.4 cooling 23 h 14 m · needs credits", or "One model cooling …" from a server without `cooldown_model`).
- Login versus API-key UI is chosen by provider kind (mapped from the providers list), so a custom openai-compat instance never gets a login button. Command Code takes an API key (`user_…`, the error shows on blur and the input is kept) and, where a browser can open on the host, a sign-in.
- Tests `lib/providerHealth.test.ts`, `features/providers/ProvidersPage.test.tsx`, `features/accounts/AccountManagement.test.tsx`, `features/accounts/AddAccountDialog.test.tsx`, `features/shell/Shell.test.tsx`; browser pass at 1440 and 390 px on a throwaway instance.

## Dashboard v3 (2026-12-08)

Built from the Pairdraw v3 frames (`docs/specs/dashboard-v3.md`). Motion uses `motion` (`web/src/ui/motion.tsx`: springs, stagger, reveal, count-up) under `MotionConfig reducedMotion="user"`; with reduced motion, and in tests, numbers show their final value at once.

- Shell: sidebar sections Monitor / Configure / System with a Routing entry (badge = combos), a `host | Peer` switch, the mobile menu as a drawer. `Ctrl/Cmd+B` collapses the sidebar.
- Overview: Connect client dialog (base URL, key, snippets for 9Router, omp, Claude/Cursor, curl and MCP; never a full key), hero requests with its delta, KPI strip from `overview.kpis` (Success shows "—" before the first request), area chart, Needs attention with inline actions, provider rows, live activity.
- Providers: Failover & combos, Test all, Add provider (custom openai-compat with Test connection and Passthrough/Strict 404); card actions Test / Accounts / Configure (free lane: Models); uptime from `stats_24h`; the Antigravity stats block.
- Accounts: header counts, bulk bar (Probe, Pause, Priority, Remove), reset info, inline Re-login / Unlock. Add account shows the target host and keeps the existing login flows and `target_peer`.
- Routing (new page): Combos & Auto, Aliases & Prefixes, Global Failover Policy. Combo chains show GONE steps and 24 h stats; the combo editor (Fallback/Round-robin, step-over chips, drag to reorder, add step, used by, last step-over, Test, Save) sits in a right-hand column at 1280 px and wider and in a modal below that. The modal opens only on narrow screens, because a modal `<dialog>` makes the rest of the page inert even when CSS hides it (test `RoutingPage.test.tsx` "opens the combo editor without a modal on wide screens"). Deleting a combo asks first.
- Models: inspector tabs Test / Prompt / Override / Bench, test on a chosen account with an editable prompt (TTFT, speed, served by), Run bench, Sync catalog. Logs: range control, pause tail, filters with Failovers and Errors only, the older filters behind More filters, a trace side panel with the routing path and per-attempt offsets. Usage: 7d/30d/90d, provider and key filters, previous-period deltas, daily tokens per provider, performance per model or key. Settings: five tabs and Run doctor.
- Every v3 field degrades on an older peer: the UI hides what the server does not send instead of inventing it.
- Browser passes on throwaway instances at 1440×900 and 390×844: Models, Logs, Usage and Settings by their author; Overview, Providers, Accounts, Routing and the four dialogs by the lead (empty and 500 states, Escape, combo create where a double click sends one PUT, combo delete, 404 page, reduced motion, console clean). Pages with live accounts and traffic were checked through the component tests, not in the browser.

## Phone layout with live data (2026-12-08, v0.1.12)

- A grid that sets its columns only at a breakpoint (`sm:grid-cols-2`, `xl:grid-cols-[…]`) also sets `grid-cols-1` at the base. Without it the phone layout uses an implicit `auto` track that grows to the longest `nowrap` text inside (a UUID account name, an email, a long model id), so `truncate` never applies and the page scrolls sideways. On the live v0.1.11 dashboard at 390 px, Overview was 628 px wide, Routing 497 px and Accounts 473 px; with the fix every page is 390 px and the desktop columns are unchanged (Overview and Usage 2, Accounts 4, Providers 3). Grids that are `flex` on phones (`md:grid`) are not affected.
- jsdom has no layout, so no component test can catch this. It was found and checked in the browser at 390×844 against live bbserver data (local Vite with `ONEBRIDGE_URL` pointing at an SSH tunnel to bbserver's loopback, read-only).

## Dashboard defect pass (round 7, 2026-12-09)

Every page was scanned on bbserver and Mac data at 1440×900 and 390×844 (local Vite with `ONEBRIDGE_URL` pointing at each host). Each fix has a component test that fails without it; layout fixes were checked in the browser.
- **Add account, Antigravity on a host without a display** (`flow: "redirect"`): the dialog shows the Google link (open and copy), a field for the address the browser lands on, and Finish sign-in, which posts it to `/api/admin/login/{id}/complete`; the usual poll then shows done or the error (`AddAccountDialog.test.tsx`).
- **Usage**: the provider share bar draws only providers with a share above 0, largest first, at least 6 px wide; a share under 1 % reads "<1%". The daily chart fills its panel (`UsagePage.test.tsx`). The dates come from the server's day buckets (`server.md`, round 7).
- **Keys**: revoked keys fold away behind "Show N revoked" / "Hide revoked". With no active key, the panel shows "No active API keys" with a Create button, and the header Create button is hidden (`KeysPanel.test.tsx`).
- **Settings, Egress**: a provider whose egress comes from the environment reads "Set by ONEBRIDGE_EGRESS_<ID>", with its input disabled and no Clear button. The section says saved changes apply after a restart (`SettingsSections.test.tsx`). (Since v0.1.21 this form is replaced by Settings → Network, where changes apply at once; see the v0.1.21 section.)
- **Accounts**: an account whose name is a UUID (an OAuth `sub` without an email) reads as its kind label and the first 8 characters, for example "FreePi 483d79f4" (`entities.test.ts`). The card footer names the cooling model and says the reason in words (`cooldownReasonText`: `model_requires_credits` → "needs credits", `rate_limited` → "rate limited", `api_error` → "upstream error", …; the raw code stays in the tooltip). The footer wraps to two lines instead of cutting the reason off (`AccountManagement.test.tsx`, `providerHealth.test.ts`).
- **Providers**: a provider without accounts reads "No accounts yet · N models". Test all ends with "X of Y passed · K skipped", where skipped results (`disabled`, `no_active_account`, `not_found`) are left out of Y (`ProviderCard`, `ProvidersPage.test.tsx`).
- **Models**: `modelState` gives one label per row: Gone first; then a non-ok router status or a listed model shows Ready / Rate-limited / Not answering / Unknown; a hidden ok model shows "Failed check" when unhealthy, else "Not checked". A hidden model no longer reads Ready (`catalog.test.ts`).
- **Overview**: the Antigravity row shows no quota without accounts, the switch count without a doubled "sw", and "week left" (`OverviewPage.test.tsx`). `/ui/overview` redirects to `/ui/` (`routes.test.ts`).
- Checked with forced 500s: Accounts, Providers, Models and Keys show "Couldn't load this" with Retry once the query's two retries are spent (about 3 s).

## Remove model (2026-12-09, v0.1.19)

Spec: `docs/specs/remove-model.md`.

- The model inspector ends with **Remove model**. It opens the shared `ConfirmDialog` ("Remove model?") naming the full model id and saying that a sync will not bring it back; Cancel and Escape close it, the confirm button is disabled while the request runs, and a failure stays in the dialog. On a phone the inspector sheet closes first, so only one modal is open.
- When the current provider has `gone` models, a bar above the table says how many and offers **Remove all gone (n)** with its own confirmation; it removes the gone models of the selected provider (or of every provider on All), not only the ones a search shows.
- A **Model state** select next to Capability: All models (everything not removed), Gone (n), Removed (n). Removed models are left out of every other view, the provider tab counts and the header's synced count (the header adds "n removed"). A removed row reads Removed with no HIDDEN badge. In Removed, each row's action is **Restore** instead of Test, and the inspector shows "Removed. Not listed and not routed." with Restore. An empty Removed list reads "Nothing removed" with Show all models.
- Tests: `ModelsPage.test.tsx` ("ModelsPage remove"), `adminExtras.test.ts`. Browser pass on a throwaway instance with the Command Code snapshot at 1440×900 and 390×844: remove with a slash in the id (`%2F`), Escape and Cancel, a double click sends one DELETE, bulk remove of 13 gone models, Removed filter, restore from the row and from the phone sheet (back as `new` or `gone`), forced 500s on remove (message stays in the dialog) and restore, the empty Removed state; console clean.

## Stable listing and bulk select (2026-12-10, v0.1.20)

Spec: `docs/specs/stable-models.md`.

- **Clients see.** Under the filters, `Clients see` switches between `Stable only` and `All working` (`PUT /api/admin/settings/model-listing`). That is what `/v1/models` lists on this host, and so what clients that discover models see (omp's `onebridge` provider). A failed save shows its error next to the switch.
- **Stable badge and filter.** Rows of stable models carry a `STABLE` badge. The state filter has `Stable (n)`.
- **Selecting rows.** Every row has a checkbox. The bar at the top of the catalog shows the count of models in the view, or `N selected`; its checkbox selects every model in the current filter, across pages, and turns indeterminate on a partial selection.
  - `Remove selected` opens a confirmation that names the count, then sends `POST /api/admin/models/remove` in batches of at most 500.
  - In the Removed filter the button is `Restore selected` (no confirmation; nothing is lost).
  - `Clear selection` empties the selection.
  - The selection survives a filter change, but every action uses only the selected models the view shows.
- Tests: `ModelsPage.test.tsx` ("ModelsPage stable listing and bulk select", 4 tests).

## v0.1.21: API keys page, Settings tabs, provider avatars, Command Code login

- **API keys page** (`/ui/keys`, sidebar under Configure after Models; `web/src/features/keys/`). It holds what clients need to call OneBridge: an Endpoint card (the API base with Copy, a note that `127.0.0.1` means "this computer", and the `/v1`, `/p/<provider>/v1` and `/mcp` paths), a Quick test card with a copyable `curl`, the `API docs & curl` dialog (moved here from Settings), "Where the time goes" (the median latency split from `GET /api/admin/stats/latency`: OneBridge before the provider, the provider, OneBridge after its first token), and the key list with Create, Rotate and Revoke. Settings no longer has an Access & Keys section.
- **Settings in five tabs**: Network (egress routes, which route each provider uses, peers, device tunnel), Backups & data (history retention and local backups save as soon as they are picked; Cloudflare R2 shows "Not set up · Set up" until configured), Notifications (Telegram set-up dialog, then one switch per alert type, see `telegram.md`), Benchmark (nightly on/off, start time, requests per provider), System (doctor issues, this host, import from old bridges). Each section appears once; the overview cards and the duplicate Server section are gone, and the Antigravity reserve moved into that provider's Configure dialog.
- **Provider avatars.** Clicking a provider card's avatar opens Configure. Configure has a profile block next to Display name: 12 templates, the letter, or an uploaded PNG, JPG or WebP up to 256 KB (the server checks the bytes too), plus a colour. The chosen avatar shows everywhere the provider appears: provider and account cards, the sidebar Upstreams strip, Overview, Logs, Usage, Models, Routing and Settings (read from the cached providers list through `useProviderProfiles`); a provider without a chosen avatar keeps its stock logo. Leaving Configure with unsaved changes asks "Discard changes?"; on a phone the dialog is a bottom sheet. An empty Requests / minute field means no limit (placeholder "No limit"); before v0.1.21 a provider without an RPM limit could not save Configure at all.
- **Command Code login.** Add account → Command Code offers "Login with Command Code" (shown when `capabilities.login_providers` lists `commandcode`) next to API key. On the machine running OneBridge a browser window opens and the dialog waits with a countdown and Cancel sign-in; on a host that cannot open a browser (bbserver, the public dashboard) only API key is offered, with a note about the Go plan and a link to create a key (v0.1.28, `commandcode.md`). Errors are shown in plain words (wrong or expired attempt, denied, key rejected, the user already has another account, the account belongs to another user, the name is taken). After "Sign in again" on an account saved from a pasted key, the card says "Now signed in as <user>".
- **Settings → Network** (`EgressRoutesSection.tsx`): Routes lists each exit with a status dot, masked exit IP, check time, Test, and a menu to edit or delete (with a confirmation); Add route creates a proxy route. "Which route each provider uses" sets the assignment with a select that applies to the next request; a provider set by the environment shows "Set by ONEBRIDGE_EGRESS_<ID>" and cannot be changed there. Device tunnel shares this host's IP over SSH or uses a peer's IP as a route. Add tunnel asks for the mode, the SSH host alias, the port (remote port for share, local SOCKS port for use) and "Start now" (off by default), and saves it as `share-<port>` or `use-<port>`; Manage turns a tunnel on or off and edits it. Enabling a share tunnel takes over its remote port on the SSH host, which the dialog says (see `server.md`). On phones the route rows put the status line under the name. Each list has loading, error with Retry, and empty states.
- **Per-account route.** The account dialog on the Accounts page (`AccountActionsDialog`) has a route select: Provider default (stored as `null`), Direct, or a named route; it saves at once.
- **No decorative header pills.** The count and status pills next to page titles are gone (Providers, Overview including the phone Live badge, Models, Accounts, Routing, Logs), and so is the "N built-in · N custom" pill on the Overview Providers card; the sidebar carries those numbers. Pills that carry live state (per-row health) stay.

## v0.1.24: model access per key, Gemini default effort

- **Model access** (`docs/specs/key-model-access.md`; `web/src/features/keys/ModelAccessField.tsx`, `EditKeyAccessDialog.tsx`). The New API key dialog has a Model access section, and each key row has an Edit model access button (filter icon) that opens the same editor in its own dialog. The editor shows one line on what the list means ("Every model is allowed.", "Only the models below are allowed.", "Every model is allowed except the ones below."), a chip per entry with a remove button (blocked entries in red with a ban icon), and one box that suggests published models, combos and auto profiles (removed models are left out) and also takes a pattern (`gemini/*`, `!model`). Enter or Add adds the entry; a duplicate shows "Already in the list." and keeps what was typed; a pattern still in the box when the form is sent is added, not dropped. Save stays disabled until the list changes; a failed save keeps the dialog open with the server's message. The catalog is fetched only while a dialog is open.
- **Key rows** show `ob_••••xxxx · All models` or `· N models`. On phones each row takes two lines (name and label, then last use and the three actions) so the label is not cut off.
- **Gemini default effort.** Gemini's Configure dialog has a Default effort select (Low, Medium, High) under Routing; it saves `settings.default_effort` and keeps the provider's other settings.
- Tests: `ModelAccess.test.tsx` (5 tests), `ProviderSettingsDialog.test.tsx` (Gemini default effort, 2 tests). Checked in a browser at 1440×900 and 390×844 against a local instance: create with a typed pattern, edit and save (one PATCH on a double click), duplicate refusal, a forced 500 on save, Escape, and the Gemini select.


## Self-update (v0.1.26)

Spec `docs/specs/self-update.md`.

- **Query.** `updateQuery` reads `GET /api/admin/update`. "Check now" sends `?refresh=1`. The SSE kinds `update.*` invalidate `["update"]` and `["system"]`.
- **Sidebar.** The Settings item shows a dot labelled "Update available" when `has_update` is true, in the expanded and the collapsed sidebar.
- **Updates card** in Settings → System. Its states:

  | State | What it shows |
  |---|---|
  | Up to date | "You're on the latest version (vX)" and the last check time |
  | Available | "OneBridge vX available", Release notes (new tab) and **Update now** |
  | `failed` | `state_error` and Retry |
  | Install unsupported | The reason and the `deploy.sh` command, which wraps on a phone, with Copy |
  | `check_error` | "Last check failed: …" under a cached result, which stays visible |

  **Update now** first opens a confirm dialog that says the restart cuts off requests in progress. Then:
  - one POST is sent, and the button is disabled while it runs;
  - Downloading… then Restarting…;
  - a poll every 2 s that ignores network errors while the server restarts;
  - "Updated to vX" when `current` matches;
  - a clear error with Retry after 3 minutes.
- **Tests.** `web/src/features/settings/SystemUpdate.test.tsx` and `web/src/features/shell/Shell.test.tsx`.
- **"This host" rows.** Since this release, long values such as the data folder path wrap under their label instead of overlapping it. On a phone the label stacks above the value.

## Group and merge custom providers (v0.1.26)

Spec `docs/specs/provider-merge.md`.

- **Grouping.** `openai-compat` providers that share a `base_url` (2 or more; a trailing `/` is ignored) sit in one bordered group. The group shows the host, the count and a **Merge** button. A provider alone at its URL renders as before.
- **Merge dialog** (`MergeProvidersDialog.tsx`, logic in `merge.ts`). The defaults:
  - **target id:** the sources' common prefix without trailing digits (`fp1`…`fp4` → `fp`). If one source already has accounts, which means an earlier merge target such as `fpall`, the dialog defaults to that source's id and display name instead.
  - **display name:** the host label before the public suffix (`inference.freepi.ai` → `freepi`, `100milionseek.top` → `100milionseek`). For an IP or `localhost` it is the target id.
  - **sources:** all ticked; at least 2 are needed.

  The hint under the id reads "Used as the model prefix: <id>/*".
- **Preview.** A debounced dry run lists the accounts to create, the aliases that keep old names working, the rewritten counts (keys, combos, auto profiles, aliases) and any `warnings` in an amber list (a deny rule that now covers every merged key).
  - A 400 or 409 shows inline under its field. `fp` answers 409 because it is the built-in alias for `freepi`, and the id is never changed automatically.
  - The confirm button "Merge N providers" stays disabled until the preview succeeds.
- **Confirm.** One POST. It then invalidates the providers, accounts, models, aliases, combos, keys and auto-profile queries, and shows a notice.
- **Tests.** `web/src/features/providers/ProvidersPage.test.tsx` and `merge.test.ts`.

## Completeness pass (v0.1.28)

A check of every page at 1440×900 and 390×844 against what users expect of a finished dashboard. Each rule below has a test in the named file.

**Nothing gets lost**

- **Unsaved changes.** `ui/useDiscardGuard.tsx` gives every form the same "Discard changes?" question: the dialogs for providers, accounts, routes, tunnels, peers, Telegram, R2, aliases and auto profiles, the combo editor and the model prompt. It covers Cancel, the close button, Escape and the backdrop, and for the combo editor and the prompt also switching to another item or tab, New combo, leaving the page, Back and reload. A clean form closes at once.
- **New never overwrites.** New combo and New auto profile refuse a name that exists (an auto profile with or without `auto/`), and read the list again just before saving, because the API saves by name (`ComboEditor.test.tsx`, `AutoProfileDialog.test.tsx`).
- **Bulk actions on Accounts use what the filter shows.** The count, the Delete label, Pause, Probe and Priority all take the selected accounts in the current filter, across its pages; a selection the filter hides is kept but not touched. "Select all" covers the filter, not the page. Models works the same way (`AccountManagement.test.tsx`).

**Session and connection**

- **Can't reach OneBridge.** Retry loads the page that was asked for once the server answers; no browser reload (`routes/-_app.test.tsx`). The OneBridge mark shows while the first request runs.
- **Live stream.** After an HTTP error the stream opens again after 1 s, then 2 s, 4 s … up to 30 s, and checks the session first, so a 401 leads to sign-in instead of a loop (`lib/stream.test.ts`). The sidebar says Reconnecting or Offline in words.
- **Expired session.** When a signed-in tab loses its session, sign-in says "Your session expired. Sign in again." and returns to the page afterwards. A first visit gets no such note (`lib/redirect.test.ts`).

**Pages**

- **URL state.** Accounts keeps search, status and sort in the address (`?q=&status=&sort=`), Settings keeps the open tab (`#system`); reload and Back restore them.
- **Overview.** Needs attention shows four items and "Show all N". Links for a first key go to API keys.
- **Success rates** are green from 95 %, amber from 80 % and red below, on every page (`successTone` in `lib/observe.ts`).
- **Sidebar.** The Upstreams strip shows up to five tiles; with more providers the fifth is "+N".
- **Usage.** The daily chart and the heatmap take one Tab stop each; the arrow keys, Home and End move between days, a tap selects one, and its text shows below. Requests refused before a provider was chosen are the "No provider" row with their count.
- **Logs.** Only Load older requests pages the list; newer ones arrive live.
- **Models.** Sort by name, bench score, TTFT or status, over the whole filtered list; unmeasured models come last.
- **Routing.** A combo can be deleted and an auto profile created on a phone. An alias to itself or in a circle is refused in the form and by the server; an alias whose target left the catalog is struck through and marked GONE.
- **Settings.** Telegram needs a chat id, and a bot token until one is stored; its alert switches read off until it is set up. A failed route or peer test is one plain sentence with the raw text in the tooltip, and names a cause only when the text gives one. Doctor checks have readable names.
- **Accounts.** A Command Code account on an unsupported plan says so on its card.

**Phone and keyboard**

- Menu, header, drawer and tab controls are 44 px high below the desktop width. Tabs (`ui/Segmented.tsx`) follow the arrow keys, Home and End with one Tab stop, and fade at the edge that has more.
- `ui/Dialog.tsx` never grows past the screen: the title and the buttons stay, the body scrolls.
- Small text (`fg-3`) is `#8F8F99`, at least 4.5:1 on every surface it is used on (`ui/contrast.test.ts`).
