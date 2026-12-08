# Server behaviour (`ob-server` surface and `onebridge serve` assembly)

`ob-server` serves `/v1`, `/p/<provider>/v1` and the admin API through `ob_router::Router`; `onebridge serve` builds the provider crates, the store-backed sinks and the sync jobs (`Assembly` → `Surface::assemble`). `ob-server` never imports a provider crate (PRD §5.4).

| Behaviour | Origin | Test |
|---|---|---|
| Headers/200 only after `Router::chat` returns; pre-commit errors are JSON with `ChatError::http_status()`; `model_not_found` maps to 404; `Retry-After` carried through | brief, `docs/behavior/router.md` | `strict_unknown_model_is_404_and_scope_denial_is_400`, `failover_before_commit_then_post_commit_error` |
| SSE chunks: role chunk first; reasoning as `reasoning_content`; tool-call deltas by index; finish chunk; usage chunk with `choices: []` **after** finish only when `stream_options.include_usage`; `data: [DONE]` | PRD §6 | `stream_and_non_stream_answers` |
| Post-commit upstream error → SSE `{"error":…}` then `[DONE]`, no account switch; non-stream answers the same failure as an envelope | PRD §5.8 step 8 | `failover_before_commit_then_post_commit_error` |
| Non-stream uses the same provider stream and aggregates message content/reasoning/tool_calls; `model` in the answer is always the client's id, `Start.served_model` is only logged | brief | `stream_and_non_stream_answers` |
| Client disconnect drops `Routed.stream` (permit released) and writes status 499 `client_disconnected` | PRD §5.5 | covered structurally in `ChatSse::drop`; not separately asserted |
| `/v1`, `/p/*`, `/mcp` answer 404 when any Cloudflare tunnel header is present; API key only in `Authorization`; `?key=` rejected | PRD §5.8/§8 | `strict_unknown_model_is_404_and_scope_denial_is_400`, M0 tests |
| Scopes: `pool` → Any, one `group:` → Group, one `account:` → Account; several non-pool scopes are denied fail-closed with `scope_denied` (router filter is single) | PRD §8, router API | `strict_unknown_model_is_404_and_scope_denial_is_400` |
| `conversation_key` = a SHA-256 digest of the API key id, the system prompt and the `user` field (without it, the first user message), all whitespace-normalised; only the digest is kept, then the router's provider-scoped affinity applies (`docs/behavior/router.md`, round 5) | router contract; FreePi refuses a conversation that moves between accounts | `selection.rs` affinity tests |
| Aliases, combos and gone models are pushed into the router (`set_aliases` with model aliases expanded to `provider/model`, `set_combos`, `set_gone_models`); `/v1` and admin `test_model` call `Router::resolve` only (the old server-side alias pass is removed) | PRD §6.1, router API | `combos_and_aliases_round_trip_through_the_admin_api`, `provider_route_keeps_bare_ids_and_models_are_canonical` |
| Every request writes one `requests` row through the non-blocking writer: requested model, served model, provider, account, status, TTFT, duration, four token counts, failovers = attempts − 1 | PRD §5.8 step 10 | `stream_and_non_stream_answers`, `failover_before_commit_then_post_commit_error` |
| Router `account.status` events are persisted to `accounts` (`status`/`status_reason`) and republished as both the M0 `event` envelope and the contract-named `account.status`; a derived `provider.health` is emitted too | admin contract | `auth_failure_persists_the_account_status`, unit `account_status_events_publish_the_contract_payload` |
| Admin provider object: `accounts_ready` counts accounts the router can pick now (enabled, live status Active, no account-wide block: FreePi account-wide cooldown except the paid-only daily cap, provider pause, egress pause, agy lease); per-model cooldowns never lower it. `accounts_blocked` and `accounts_disabled` complete `accounts_total`. health = down (disabled, or accounts but none ready), idle (no accounts), limited (fewer ready than managed, Expired/Paused/Quarantined included), else healthy; endpoint `/p/<id>/v1`; removable only for instances | admin contract; owner report 2026-12-08 | `admin_provider_crud_serves_an_instance_without_restart`, `provider_health_is_limited_when_some_accounts_cannot_serve`, `account_wide_scopes_make_the_account_unready`, `a_paid_only_daily_cap_leaves_the_account_ready`, `a_shared_account_blocked_by_the_router_makes_the_provider_unready` |
| Enabled/gates/strategy/mode are read from `settings` (`provider.<id>.enabled|strategy|gates|mode|settings|display`) and rebuild the router; openai-compat rows carry `disabled`, `rpm`, `concurrency`, `mode` | PRD §5.6.2/§5.9, admin contract | provider PATCH test |
| Catalog sync: first sighting `new`, next sync `active`, two missing syncs `gone` (kept); a provider whose accounts all fail is skipped so a transient outage cannot mark the catalog gone; sync emits `catalog.changed`; static instances sync their list immediately on add | PRD §5.6.2 | `admin_provider_crud…`, `account_probe…`, `stream…` |
| Quota sync every 60 s and at start (per-account, 15 s cap); probe refreshes quota + catalog on demand | PRD §5.10 | probe test |
| Login: provider `Loginer` owns the secrets; the server polls every 2 s in a task, verifies the credential once, upserts deduped by identity, rebuilds the router, then publishes `login.state`; Popup flows are rejected until M2 | PRD §5.6.3 | `admin_login_flow_happy_path_and_failure` |
| Account creation for `commandcode`/instances verifies `models()` once before saving; failure → 400 `credential_rejected` | admin contract | secret test + instance test |
| Admin responses carry only public `meta` keys (`handle`, `email`, `tier`, `credits`, `in_flight`, `token_expires_ms`, `auto_ad`, `plan`) and `secret_hint` (last 4) | PRD §8 | `admin_never_returns_secrets` |
| FreePi `/session/reset` from the dashboard uses the account `proxy_url`, else `ONEBRIDGE_EGRESS_FREEPI`; non-FreePi → 400 `unsupported` | PRD §5.6.1 | `freepi_session_reset_is_accepted` (fake hook) |

## M3 additions

| Behaviour | Origin | Test |
|---|---|---|
| `onebridge serve` builds Gemini (credential sink + events; `gemini_cookie_rotate` runs in the provider-job loop), the free lane (`ONEBRIDGE_EGRESS_FREE`) and Antigravity (`AntigravityConfig::from_env`, config egress wins, direct egress only on macOS, `AgyLease` attached) | PRD §5.6 | `linked_antigravity_accounts_are_leased`, `pasted_credentials_are_inspected_without_a_network` |
| `freelane_probe` runs hourly, rereads `provider.free.settings.probe_enabled` each run and replaces `probe_reports` for `free` | PRD §5.6.1 | none (needs a fake upstream inside the job) |
| Pasted credentials go through an `AccountImporter` per provider: Gemini takes a cookie header or gsb JSON, Antigravity a refresh-token JSON; unusable input is `400 credential_rejected` before saving; one verification call (`models`) with a 60 s window; an empty name falls back to the credential identity | PRD §5.4 | `pasted_credentials_create_an_account_and_are_verified_once` |
| `GET /api/admin/requests`: filters (time, provider, model, account, key, `ok`/`error`/`<code>`, text), keyset cursor `"<ts>:<id>"`, 100 default / 500 max, newest first; each row has `status` (`ok`/`error`) and `http_status` (the stored HTTP status the client got); detail adds a `timeline` from the request's events | admin observe contract | `requests_detail_and_usage_serve_the_observe_contract`, `request_rows_carry_the_http_status_the_client_got` |
| Request timeline events: `request.attempt` per account call and `request.failover` on a pre-commit error (from `TrackingProvider`), `request.commit`, `request.error`, `request.done` from the handler; `request.logged` is broadcast on SSE without a second `events` row | admin observe contract | same |
| `usage` aggregates retained `requests` (lower-median TTFT, success rate, tokens/s) and fills every UTC day; `overview` gives today, the last 60 minutes in minute buckets, provider health, attention items and the last 20 events | admin observe contract | same |
| Combos: name `[a-z0-9][a-z0-9._-]{0,47}`, unknown steps refused unless `force`, each step reports `gone`. Aliases: rowid id, `source` `seed`/`user`, duplicate `from` → 409 `alias_exists`, deleting a seed → 400 `seed_alias` | admin manage contract | `combos_and_aliases_round_trip_through_the_admin_api` |
| System prompts (PRD §5.16): precedence model (`provider/model`, then bare) → combo/auto → provider; `prepend`/`append`/`replace`; `{{date}}` (UTC), `{{model}}`, `{{provider}}`; PUT bumps `version`; `requests.prompt_id/prompt_version` recorded | PRD §5.16 | `a_system_prompt_is_applied_and_recorded` |
| Settings sections mask secrets (`bot_token_hint`, `secret_set`), seal Telegram/R2 secrets, validate retention ranges, egress URLs and the agy reserve (0–50). `GET /api/admin/system` reports version, uptime, DB path and size, backup freshness and doctor checks | admin manage contract | `settings_sections_system_and_peers_serve_the_manage_contract` |
| Peers: secrets sealed, plain `http` only for loopback; the test endpoint calls `<url>/health` with the admin bearer and stores `status`/`last_seen_at` | PRD §7 | same |
| `onebridge agy <args>` runs the agy profile manager (`ob_agy::run_cli`) on macOS | PRD §5.6.4 | `agy_takes_its_arguments_verbatim` (parsing only) |

## Known limits

- Model `status` is `ok`/`down` only.
- Client disconnect (499 `client_disconnected`) is covered by the stream's drop path, not by its own test.
- The dashboard FreePi session reset goes through a server-side hook in `onebridge` and does not share the provider's 5 s reset coalescing.

## M4 additions (media, Responses, popup login, forecasts, MCP hooks)

- **Reserved instance ids** (`surface::add_provider`): the built-in provider ids this build ships (`gemini`, `freecode`, `freepi`, `free`, `commandcode`, `antigravity`), every `RouterConfig.prefixes` key (`gsb`, `fpi`, `fp`, `ofm`, `cmc`, `ag`, `agcpy`) and every stored `prefix` alias are refused with `400 id_reserved`, message naming the clash. Test above.
- **Shared account**: a provider with `shared_account()` counts as 1 total / 1 ready; `provider.health` is `healthy`, never `idle`. A shared account the router expired or quarantined counts unready. `provider.health` events (SSE, Telegram) use the same readiness rule as the admin provider object (`ProviderTally` in `surface.rs`, installed into `EventBus`); test `an_expired_account_reports_the_provider_as_limited`.
- **Media store** (`crates/ob-server/src/media.rs`): content-addressed by `sha256(bytes)[..16]`, bytes + `<id>.json` sidecar (mime/kind/created_ms), 512 MiB cap and 24 h TTL (from gsb `internal/server/media.go` cache constants), TTL checked on read and swept on save. `save` is idempotent because Gemini's `MediaStore` hook and the HTTP response name the same bytes.
- **Media routes**: `POST /v1/images/generations` and `/v1/videos/generations` take the OpenAI body (`model`, `prompt`, `n` must be 1, `size`/`aspect_ratio`/`format`/`duration`, `response_format` url|b64_json), resolve through `Router::resolve`, accept only a resolved `gemini` target, and answer `{created, data:[{url|b64_json, revised_prompt, mime_type}]}` (shape from gsb `server/media.go:965-991`). Media generation does not pass `Router::chat`, so it picks the first active, non-leased account for the provider (`Surface::ready_account`).
- **`GET /v1/media/<id>`**: tunnel headers → 404; `?key=` → 401 `api_key_in_query`; accepted auth is an API key, an admin session cookie, or `?exp=&sig=` where `sig = HMAC-SHA256(key, "<id>.<exp>")` hex and `0 ≤ exp-now ≤ 1 h`. The key is `Store::derive_key(b"onebridge:media-url")` (sha256 of the master key + context), so no new secret is stored. No `Access-Control-Allow-Origin` header is ever set (PRD §6).
- **Responses**: `POST /v1/responses` adapts `input` (string or items: message, `function_call`, `function_call_output`, reasoning skipped), `instructions`, flat function `tools`, `tool_choice`, `max_output_tokens`, temperature/top_p and `user`, then runs the same `Router::chat`, prompt application and `LogMeta` row as `/v1/chat/completions`. `previous_response_id` is refused with `400 unsupported_input` rather than ignored. Non-stream returns `{id:"resp_…", object:"response", status:"completed", output:[message/function_call], usage:{input_tokens,output_tokens,total_tokens,details}}`; stream emits `response.created`, `response.output_text.delta`, `response.function_call_arguments.delta`, `response.output_item.added`, then `response.completed` (or `response.failed`). No provider exposes `Responder` today (Gemini's crate leaves it `None`), so the adapter is the live path.
- **Popup login**: a provider `LoginFlow::Popup` is now returned as `{id, provider, flow:"popup", message, expires_at_ms, interval_ms}`; polling/cancel are unchanged. `GET /api/admin/capabilities` reports `browser_login = config.browser_login && no tunnel header on the request`, so a remote dashboard gets `false`. `POST /api/admin/login/start` applies the same rule: a provider whose `Loginer::opens_browser()` is true (Gemini, Antigravity) answers `409 browser_login_unavailable` when the request came through the tunnel or the host has browser login off. `ONEBRIDGE_BROWSER_LOGIN` defaults to `true` on macOS and `false` elsewhere; an explicit value wins. Tests `a_popup_login_is_refused_when_remote_or_without_a_browser`, `config::tests::browser_login_defaults_to_the_host_display`.
- **Account JSON**: `quota[]` items gain `eta_exhausted_ms` from `ob_router::eta_exhausted` over in-memory samples recorded on every quota sync and probe (synthetic buckets excluded, one-hour window, 120-reading cap); accounts gain `linked_to_agy: true` when `meta.linked_to_agy` is set or the `AccountLease` says the id is leased. Tests above.
- **MCP hooks** (`crates/onebridge/src/mcp_hooks.rs`): installed once in `serve_with` before the app. `web_search`/`generate_image`/`generate_video` call the concrete Gemini provider and return `/v1/media/<id>`; `agy_status`/`agy_use` exist only on macOS and shell out to `onebridge agy …` (status/list JSON, `use [best] [--force]`, 90 s timeout); `peers` comes from the `peers` table via the admin JSON; `combo_upsert` uses the server's own `combos` table (`ob_server::mcp::TableComboStore`, the default when no hook overrides it), so the dashboard and MCP share rows.
- **Telegram**: the worker and `POST /api/admin/settings/telegram/test` (old `/api/admin/telegram/test` kept) share one `Notifier`; a test message proves the sealed `telegram.bot_token`, `chat_id`, 5 s timeout, HTML mode and one 429 retry. Dedupe is `Store::notification_claim` on `notification_state` (one hour per key, single UPSERT so two workers cannot both send). The worker used to read `telegram_bot_token`, which the dashboard never wrote; it now reads `telegram.bot_token`.

**Sign-in audit fixes (2026-12-07, v0.1.4)**:
- `Provider::check_credential` proves a pasted key without a completion (default: no extra call); `Provider::catalog` is the full upstream list (default: `models()`). `add_account` for `commandcode` runs `check_credential` and then seeds `meta.models` from `catalog`, so a dashboard-added key is checked and usable at once; other providers still verify with `models()`. Tests `a_command_code_key_is_checked_before_it_is_saved` and the Command Code crate tests.
- `probe_account` (Test account / Refresh quota) checks the credential for Command Code and now returns the error when the model catalog fails (`502 invalid_credentials`, `504 upstream_timeout`) instead of reporting the account fine. Test `probing_an_account_fails_when_its_credential_is_rejected`.
- A finished login (`done`, `failed`, `expired`, `cancelled`) is final: a late provider poll or a second `DELETE` does not rewrite it. When an attempt expires, the server also calls `Loginer::cancel`, so Gemini's Chrome window and temp profile are removed. Test `cancelling_a_pending_login_keeps_the_cancelled_state`.
- An `openai-compat` instance with `auth: "none"` accepts an account with an empty `secret`; built-in providers still require one. Test `a_no_auth_instance_can_add_an_account_without_a_secret`.

Known limits from this slice:
- No provider exposes a native `Responder`; `/v1/responses` always runs through the adapter.
- Media generation picks the first active, non-leased account and does not go through `Router::chat` failover.
- The Chrome popup login and the macOS `agy` subprocess tools were not run end to end in tests.

## M6 additions (auto profiles, bench, peer proxy)

Migration `0006_auto_bench` adds `auto_profiles.seed`, seeds `auto/fast`, `auto/coding`, `auto/vision`, `auto/reasoning`, and indexes `bench_runs(provider, model, ts DESC)`.

| Behaviour | Origin | Test |
|---|---|---|
| `auto_profiles` rows hold caps/weights/provider scope as JSON; names are canonical `auto/<short>` (path accepted with `%2F` or bare); seeds ship from `0006` and DELETE answers `400 seed_profile` | PRD §5.16 | `auto_profiles_round_trip_and_label_the_served_model` |
| Profiles + `ModelStats` are pushed into the router on every rebuild and after every profile edit; a 60 s job recomputes success rate (24 h `requests`), TTFT p50/p95 (nearest-rank) and the latest `bench_runs` score, then `refresh_auto_candidates` | PRD §5.16, lead note (`ttft_p95_ms`) | no direct job test; `auto_profiles_round_trip…` proves the push on edit and at assemble |
| `GET /auto-profiles` returns current candidates from store data (catalog + active accounts + stats); router-only state (cooldown, live quota) is not visible, so the router stays the routing authority | PRD §5.16 | same |
| Answers to `auto/<name>` carry `x-onebridge-model: <provider>/<model>` on stream and non-stream; other models carry no such header | PRD §5.16, m4-web contract | same |
| Edits publish SSE `auto.updated`; a finished run publishes `bench.finished` (`{id, model, provider, score_total}`) and persists an events row | PRD §5.16 | event path implemented; not asserted end-to-end |
| Bench sends five fixed prompts (tools, json, code, math, format) through `Router::chat`, scores each 0/100 with deterministic string/JSON checks, never an LLM judge; records total, TTFT, tok/s and tokens | PRD §5.16 | `a_bench_run_is_queued_and_its_result_is_listed` |
| The nightly job wakes every 15 min, starts once per UTC day at or after `bench.hour` (after marking the day), tests `new` models or models older than 7 days, and spends at most `bench.nightly_budget[provider]` requests (default 20, antigravity 0), five per model | PRD §5.16 | selection/budget are unit-level (`default_budget`); not asserted end-to-end |
| One bench run per provider at a time, shared by nightly and manual runs | PRD §5.16 | not separately asserted |
| Peer admin routes forward to `<url>/api/admin/<rest>` with the sealed admin key as `Bearer` and `CF-Access-Client-Id/Secret` when set; 2 s connect / 5 s request limit; 30 s breaker after 3 consecutive failures; no retries; failures mark the peer `down`, answers mark it `healthy` + `last_seen_at` | PRD §7 | `the_peer_proxy_forwards_with_the_sealed_key_and_guards_ssrf` |
| Peer URLs: link-local (`169.254.0.0/16`, `fe80::/10`) always refused; plain http only for loopback; every other peer needs https (a private-network peer too) | PRD §7 | `surface::peer_url_tests`, `the_peer_proxy_forwards_with_the_sealed_key_and_guards_ssrf` |
| Keys never appear in logs or responses; the proxy whitelists request headers and replaces `Authorization` | PRD §8 | same (the fake peer sees only the sealed key) |

Known limits from this slice:
- Candidates shown by `GET /api/admin/auto-profiles` approximate the router ranking: cooldowns, live quota and leases live in router memory.
- A manual `POST /api/admin/bench/run` is not capped by the nightly budget.
- Bench traffic writes no `requests` rows, so it does not move the 24 h success/TTFT stats.
- The peer SSE proxy has the 2 s connect limit but no total limit; peer SSE forwarding has no test.

## Live-test fixes (2026-12-07)

- `requests.routed_model` (migration `0007_routed_model`) stores the catalog id the router chose. Per-model stats key on it; rows written before it fall back to the client id without its `<provider>/` prefix. Failed requests that never routed keep the client id. Test: `ob-store tests/store.rs::request_stats_use_the_routed_catalog_id`.
- The auto-profile candidate list uses `ob_router::auto_score`, so the dashboard shows the order the router routes by.
- MCP `status` lists every configured provider, including one whose only account is a shared account.

## PRD completion (2026-12-07, v0.1.5)

Every item below has a test that fails without it (`crates/ob-server/tests/http.rs`, `crates/ob-store/tests/store.rs`, the provider crates and `crates/onebridge`).

**Login on one host, account on a peer (PRD §5.6.3)**
- `GET /api/admin/capabilities` adds `host_name` (`ONEBRIDGE_HOST_NAME`, else the OS hostname).
- `POST /api/admin/login/start` accepts `target_peer` (a peer id; unknown → `404 peer_not_found`) or `account_id` (log in again; not both, `400 invalid_request`). Start and poll echo both. The flow always runs on the instance that received the request; browser rules are unchanged.
- With `target_peer`, the finished credential is sent from memory to the peer's `POST /api/admin/accounts/import` with the sealed peer admin key; it is never written on the sending host. Peer accepts → `done` with the peer's `account_id`; peer refuses → `failed/peer_rejected` (the peer's message); peer down → `failed/peer_unreachable`.
- With `account_id`, the credential replaces that account's credential. Another provider → `400` at start; a different upstream identity → `failed/identity_mismatch`; the account gone or changed → `failed/not_found` / `account_mismatch`. Nothing changes on failure.
- `POST /api/admin/accounts/import` `{provider, secret, name?, label?, group?, proxy_url?, meta?}`: verified from this host's egress (or `proxy_url`) with one retry after 1.2 s, deduped by upstream identity (Google email, FreePi `user_id`/`sub`, else provider + name; a name already used by another identity → `400 invalid_request`), → `201 {account, updated}`; rejected → `400 credential_rejected`, nothing saved. The secret is never logged or echoed. Every known provider is accepted.
- Credential proof before saving (`add_account` and import): `Provider::check_credential` runs for every provider (default: no extra call). FreePi calls `GET /me` (401/403 or `{"ok":false}` = rejected); freecode calls `GET /api/workspace/funded-models` (401 rejected, no refresh); Command Code calls the empty `POST /provider/v1/chat/completions` (above).
- CLI: `onebridge login <provider> [--peer <id|name>] [--label L] [--group G] [--proxy-url U]` drives the local instance over loopback, prints the code / link / "Chrome window opened", waits, and cancels on Ctrl-C. Exit 0 on done, 1 otherwise.

**Dashboard-facing additions**
- Providers carry `stats_24h {requests, errors, success_rate (0..1, null with 0 requests), ttft_p50_ms (nearest rank)}` from `requests` (bench writes no rows).
- `POST /api/admin/test-all` (`{}` or `{providers}`) runs the provider test for every enabled provider with an active account, 4 at a time, 30 s each; others are listed `ok:false` with `disabled`, `no_active_account` or `not_found`. Results come in completion order.
- Account JSON: `cooldown_until_ms` + `cooldown_reason` (the latest active per-model cooldown and its upstream code, from router memory); Command Code accounts expose `details.models`.
- `GET /api/admin/requests?error_code=` (exact match) and `GET /api/admin/requests/facets` (30-day accounts, keys, error codes; an account appears once it has served a row).
- `PATCH /api/admin/models/{provider}/{model_id}` stores `display`, `context` and per-key `caps` in `model_overrides`; they win over every catalog sync and feed routing; `null` clears that field; `DELETE …/override` restores the synced values; models carry `overridden`.
- `GET /api/admin/system` adds `server {bind, port, admin_key_set, admin_key_origin (env|cli|config|unset), master_key_source (keychain|file), master_key_file}`; never a key value.
- `POST /api/admin/keys/{id}/rotate` → `{key, token}`: same id, name and scopes, new token shown once, the old token stops at once; a revoked or unknown key is 404.
- `GET /api/admin/import/sources` and `POST /api/admin/import {sources?, activate?}` run the same planners as `onebridge import` on this host's files (read only); see `import.md`.
- `PATCH /api/admin/accounts/{id}` accepts `models` (Command Code selected set; each must be in the catalog, else `400 unknown_model`) and `auto_ad` (FreePi, per account). `POST /api/admin/accounts/{id}/rotate` rotates a Gemini jar now (other providers `400 unsupported`; upstream 401/403 → 502 `upstream_auth_error`, 429 → 429 with `Retry-After`).
- Telegram settings hold `quota_low_percent` (1–50, default 10). `GET /api/admin/settings/r2` always returns the full shape with the backup job's defaults (`prefix: "onebridge/"`, `keep_days: 30`).

**Runtime**
- System prompts are chosen per attempt after model resolution (`ob_router::PromptHook`): the target model's prompt, then the requested combo/auto, then the step's provider. A failover to another model in a combo gets that model's prompt; `Routed.prompt` records the id and version used.
- `Provider::apply_settings` applies provider settings without a restart (FreePi `auto_ad`, free-lane `probe_enabled`).
- A key with several group/account scopes routes to any of them (`AccountFilter::Scopes`).
- Usage days, the rollup and the nightly bench use the `ONEBRIDGE_TZ` offset.
- The rollup job prunes `events` older than `retention.events_days` (legacy `retention_days` still read).
- Egress proxy URLs are sealed as `egress.<provider>` and shown masked; plain rows from older builds are sealed when the store opens.
- Free-lane `probe_reports` are loaded back into the hidden set at start, before the first catalog sync.
- Off-site backup: `crates/onebridge/src/r2.rs` uploads the snapshot with a SigV4 `PUT` (`UNSIGNED-PAYLOAD`) using the sealed R2 settings; a refused upload fails the backup job and raises `backup:failed`. Proven against a fake S3 endpoint only.
- FreePi scheduled ad job (`Provider::scheduled_account_task`): every 10 min with jitter, for accounts with `auto_ad` used in the last 30 min, through the same throttled `report_ad`.
- Command Code keeps the upstream refusal text (capped at 500 characters, the key redacted) in the error, so a request row says why (for example "insufficient credits").


## Paused accounts leave the provider (2026-12-07, v0.1.7)

- Every router rebuild calls `Provider::retain_accounts(live)` on each provider with its enabled accounts (`Store::load_accounts`, which leaves out `disabled`). A provider that keeps per-account state in its own jobs drops the accounts that are not in the list. The default does nothing; Gemini uses it so its rotate job stops touching a paused or deleted jar. Test `pausing_or_deleting_an_account_drops_it_from_the_providers_live_set`.

## Dashboard v3 API (2026-12-08)

- `GET /api/admin/overview` adds `kpis {requests_today, requests_delta_pct, tokens_today, success_rate, errors_today, ttft_p50_ms, failovers_today}`. The delta compares today's elapsed part with the same part of yesterday and is `null` when yesterday has no rows; `success_rate` and `ttft_p50_ms` are `null` with no requests. Existing fields are unchanged.
- `GET /api/admin/usage` accepts `days=90` and `key=<key_id>` (every aggregate honours the key) and adds `previous {requests, tokens, success_rate, ttft_p50_ms}` for the period before, `daily_by_provider`, `performance.by_model/by_key` (`tok_s = Σ tokens_out / Σ max(duration − ttft, 0)`, `null` when that sum is zero) and `detail_days = min(days, retention.request_days)`, the part of the window the per-request figures cover.
- Provider items: `stats_24h.uptime_pct` is the share of the last 24 h the provider was not `down`, from recorded `provider.health` transitions, `null` when the first known transition is inside the window. Only the Antigravity item adds `antigravity {switches_24h, weekly_left_pct, reserve}`.
- `POST /api/admin/providers/test-connection` takes the add-provider body, lists the upstream's models with a throwaway account and answers `{ok, latency_ms, models_found, sample_models (≤ 10), error}`; it stores nothing and masks the submitted secret in errors. openai-compat instances take `unknown_models: "passthrough" | "strict"` on add and PATCH (other values 400).
- `GET /api/admin/requests` accepts `failovers_only=true`. `GET /api/admin/requests/{id}`: every timeline entry has `offset_ms` from the request start (`ts_ms − duration_ms`) and `model` where known; `received` is always first, the rest sort by time and then by recorded order; new entries `received`, `routed`, `first_token`; new `path` lists the attempts in order (`failed` with its class, `served`, `skipped` for chain steps) with provider, account, model and `duration_ms`. Tests `http.rs::request_detail_has_a_per_attempt_path_and_offsets`, `surface::timeline_order_tests::*`.
- Combo items add `stats {requests_24h, success_rate, clients, last_step_over}` (24 h, `success_rate` `null` without rows) and `used_by` (key names that called the combo). Test `http.rs::combo_stats_and_used_by_come_from_the_request_log`.
- `POST /api/admin/models/test` accepts `account_id` (must belong to the model's provider; pins that account, no failover) and `prompt` (≤ 2000 characters), and answers `account_name` and `tokens_per_s`.
- `POST /api/admin/doctor` runs the CLI doctor's config, store, master-key and backup checks against the live server and answers `{checks: [{name, ok, detail}]}`, read-only and without secret values; a warning is `ok: false` with its detail.
- `PATCH /api/admin/accounts/{id}` with `priority` is covered by `patching_account_priority_is_accepted_and_stored` (no code change).

## Latency and stability pass (round 5, 2026-12-08, v0.1.10)

- The `request.commit` event data, shown as `data` on each timeline entry of `GET /api/admin/requests/{id}`, carries the stage timings `parse_ms` (JSON body), `resolve_ms` (model to target), `select_ms` (account selection and permit wait of the serving attempt only), `upstream_ms` (provider call to the first committed event) and `route_ms`, plus `attempts`. Measured overhead before the provider call is 0–1 ms and after the commit 1–4 ms.
- `scripts/latency.py` measures TTFT per provider directly, through OneBridge and through 9router, and splits OneBridge's time into before and inside the provider call from that timeline (see the README benchmark section).

## Provider health counts failing accounts (2026-12-08, v0.1.13)

- A ready account counts as failing when its last 3 counted attempts failed, the newest less than 15 minutes ago, with no success since (`Router::account_failing`; in memory, not kept across restarts). `BadRequest`, `Unsupported` and `Conversation` errors neither count nor reset the streak. Every ready account failing gives `down`, some give `limited`. `accounts_ready`, `accounts_blocked` and routing do not change. Before this, health came from account status alone, so FreeCode on bbserver read `healthy` while every request failed with `api_error`.
- The router emits `account.failing` (`data {failing, reason}`) when an account starts or stops failing, and the event bus answers it with `provider.health` (no status is written). When the 15 minutes pass with no traffic, the admin JSON shows the new health but no event fires until the next change.
- Tests: `http.rs::an_account_whose_attempts_all_fail_makes_the_provider_down`, `::a_failing_shared_account_makes_the_provider_down`, `::an_account_starting_and_stopping_to_fail_publishes_provider_health`, `tests.rs::failing_ready_accounts_lower_provider_health`.

## Model health sweep (round 6, 2026-12-08, v0.1.14)

- `CATALOG_SYNC_EVERY` is 2 h (was 6 h). The catalog job runs the sync and then the health sweep (`crates/ob-server/src/health.rs`, job timeout 40 min). The sweep also runs 60 s after start, and `POST /api/admin/models/sync` sweeps that provider in the background.
- Client lists show only listed models: `/v1/models` and `/p/<id>/v1/models` use `Router::listed_catalog()`, the MCP `models` tool skips rows with `listed != true` (a peer row only when it says `listed: false`), and server-side `auto/*` candidates need `listed`. The dashboard Models page lists every model; admin model JSON carries `health` (`unknown`/`healthy`/`unhealthy`), `health_reason`, `health_checked_ms` and `listed`, and the page shows a HIDDEN badge with the reason.
- Rules (migration `0009_model_health`, `Store::record_model_health`): a new model starts `unknown` and hidden; one pass lists it; 2 failed sweeps in a row (`HIDE_AFTER_FAILS`) hide it; `model_not_found`/404 hides it at once; a model the catalog marks `gone` is hidden with reason `gone` and needs a pass to come back. RateLimit or Quota answers give no verdict and stop that provider's probes for the sweep; Capacity, Auth, Banned and Conversation give no verdict (they describe the account). On upgrade, existing non-gone rows stay listed (`unknown`) so `/v1/models` does not go empty before the first sweep.
- Usable account: enabled, status Active, not leased to agy, and not blocked in the router (live status, account-wide cooldown, provider or egress pause). Proof by traffic: a status-200 request in the last 2 h on a usable account is a pass and skips the probe. Otherwise one probe ("Reply with OK.", `max_tokens 8`, streamed, 30 s) goes through `bench::route_once`, scoped to the usable accounts and tagged `PROBE_EXTRA`, under the bench's per-provider lock. Probes never reach the request log, usage or auto stats, and do not move provider health.
- Antigravity is traffic-only: no probe is ever sent on that lane (ban risk, `docs/behavior/antigravity.md`); its models pass on real traffic, and the catalog still hides `gone` ones. A model with no traffic keeps its state.
- Cost: at most one tiny request per listed or unknown model without real traffic in the last 2 h, per sweep (about 12 sweeps a day), through every gate of the provider.
- Tests (`ob-server/tests/http.rs`): `a_new_model_is_hidden_until_its_first_pass`, `two_failed_sweeps_in_a_row_hide_a_listed_model`, `a_model_not_found_answer_hides_a_model_at_once_and_one_pass_shows_it_again`, `a_rate_limit_changes_nothing_and_stops_the_provider_for_the_sweep`, `real_traffic_counts_as_a_pass_and_skips_the_probe`, `probes_skip_banned_paused_and_leased_accounts`, `probes_go_through_the_provider_gates`, `probe_calls_stay_out_of_usage_auto_stats_and_provider_health`, `the_dashboard_still_lists_hidden_models_with_their_health`, `a_model_the_catalog_dropped_stays_hidden_until_it_passes_again`; `tests.rs::the_catalog_sync_and_health_sweep_run_every_two_hours`; web `catalog.test.ts`, `ModelsPage.test.tsx`.
- Not covered: models of a newly added account or provider wait for the next sweep (up to 2 h) unless the owner presses Sync catalog. The `model_not_found` verdict comes from the router's final error; since the round 6 router fix a catalog miss while siblings cool ends as a 429 (no verdict), so only a miss on every usable account hides the model.

## Antigravity polling (round 6, 2026-12-08, v0.1.14)

- The quota sync polls an Antigravity account only if the router used it in the last 30 min (`ANTIGRAVITY_QUOTA_WINDOW`), and the catalog sync stops after the first Antigravity account that answers. Probe traffic does not count as use. Test `http.rs::antigravity_polls_only_recently_used_accounts_and_one_catalog_account`.

## Provider stage timings (round 6, 2026-12-08, v0.1.14)

- `request.commit` data also carries the serving attempt's provider stage marks, in ms from the start of the provider call (the same origin as `upstream_ms`): `call_ms` (provider call returned), and for Gemini `prepared_ms` (token, catalog, uploads), `headers_ms` (StreamGenerate headers), `first_frame_ms`, `first_text_ms` and `released_ms` (first event past OneBridge's gates). A router `request.failover` carries the failed attempt's marks. Tests `http.rs::request_detail_has_a_per_attempt_path_and_offsets`, `ob-gemini gemini.rs::a_served_turn_marks_every_latency_stage`.
