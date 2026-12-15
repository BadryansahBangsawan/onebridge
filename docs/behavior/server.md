# Server behaviour (`ob-server` surface and `onebridge serve` assembly)

`ob-server` serves `/v1`, `/p/<provider>/v1` and the admin API through `ob_router::Router`; `onebridge serve` builds the provider crates, the store-backed sinks and the sync jobs (`Assembly` → `Surface::assemble`). `ob-server` never imports a provider crate (PRD §5.4).

| Behaviour | Origin | Test |
|---|---|---|
| Headers/200 only after `Router::chat` returns; pre-commit errors are JSON with `ChatError::http_status()`; `model_not_found` maps to 404; `Retry-After` carried through | brief, `docs/behavior/router.md` | `strict_unknown_model_is_404_and_scope_denial_is_400`, `failover_before_commit_then_post_commit_error` |
| SSE chunks: role chunk first; reasoning as `reasoning_content`; tool-call deltas by index; finish chunk; usage chunk with `choices: []` **after** finish only when `stream_options.include_usage`; `data: [DONE]` | PRD §6 | `stream_and_non_stream_answers` |
| Post-commit upstream error → SSE `{"error":…}` then `[DONE]`, no account switch; non-stream answers the same failure as an envelope | PRD §5.8 step 8 | `failover_before_commit_then_post_commit_error` |
| Non-stream uses the same provider stream and aggregates message content/reasoning/tool_calls; `model` in the answer is always the client's id, `Start.served_model` is only logged | brief | `stream_and_non_stream_answers` |
| Client disconnect drops `Routed.stream` (permit released) and writes status 499 `client_disconnected` | PRD §5.5 | covered structurally in `ChatSse::drop`; not separately asserted |
| `/mcp` always, and `/v1`, `/p/*` unless `ONEBRIDGE_PUBLIC_API` is on, answer 404 when any Cloudflare tunnel header is present (v0.1.22, ADR 0008); API key only in `Authorization`; `?key=` rejected | PRD §5.8/§8 | `strict_unknown_model_is_404_and_scope_denial_is_400`, M0 tests |
| Scopes: `pool` → Any, one `group:` → Group, one `account:` → Account; several non-pool scopes are denied fail-closed with `scope_denied` (router filter is single) | PRD §8, router API | `strict_unknown_model_is_404_and_scope_denial_is_400` |
| `conversation_key` = a SHA-256 digest of the API key id, the system prompt and the `user` field (without it, the first user message), all whitespace-normalised; only the digest is kept, then the router's provider-scoped affinity applies (`docs/behavior/router.md`, round 5) | router contract; FreePi refuses a conversation that moves between accounts | `selection.rs` affinity tests |
| Aliases, combos and gone models are pushed into the router (`set_aliases` with model aliases expanded to `provider/model`, `set_combos`, `set_gone_models`); `/v1` and admin `test_model` call `Router::resolve` only (the old server-side alias pass is removed) | PRD §6.1, router API | `combos_and_aliases_round_trip_through_the_admin_api`, `provider_route_keeps_bare_ids_and_models_are_canonical` |
| Every request writes one `requests` row through the non-blocking writer: requested model, served model, provider, account, status, TTFT, duration, four token counts, failovers = attempts − 1 (also for a request that fails before the commit point, since v0.1.28) | PRD §5.8 step 10 | `stream_and_non_stream_answers`, `failover_before_commit_then_post_commit_error` |
| Router `account.status` events are persisted to `accounts` (`status`/`status_reason`) and republished as both the M0 `event` envelope and the contract-named `account.status`; a derived `provider.health` is emitted too | admin contract | `auth_failure_persists_the_account_status`, unit `account_status_events_publish_the_contract_payload` |
| Admin provider object: `accounts_ready` counts accounts the router can pick now (enabled, live status Active, no account-wide block: FreePi account-wide cooldown except the paid-only daily cap, provider pause, egress pause, agy lease); per-model cooldowns never lower it. `accounts_blocked` and `accounts_disabled` complete `accounts_total`. health = down (disabled, or accounts but none ready), idle (no accounts), limited (fewer ready than managed, Expired/Paused/Quarantined included), else healthy; endpoint `/p/<id>/v1`; removable only for instances | admin contract; owner report 2026-12-08 | `admin_provider_crud_serves_an_instance_without_restart`, `provider_health_is_limited_when_some_accounts_cannot_serve`, `account_wide_scopes_make_the_account_unready`, `a_paid_only_daily_cap_leaves_the_account_ready`, `a_shared_account_blocked_by_the_router_makes_the_provider_unready` |
| Enabled/gates/strategy/mode are read from `settings` (`provider.<id>.enabled|strategy|gates|mode|settings|display`) and rebuild the router; openai-compat rows carry `disabled`, `rpm`, `concurrency`, `mode` | PRD §5.6.2/§5.9, admin contract | provider PATCH test |
| Catalog sync: first sighting `new`, next sync `active`, two missing syncs `gone` (kept); a `removed` model keeps that state through every sync, offered or not; a provider whose accounts all fail is skipped so a transient outage cannot mark the catalog gone; sync emits `catalog.changed`; static instances sync their list immediately on add | PRD §5.6.2 | `admin_provider_crud…`, `account_probe…`, `stream…` |
| Quota sync every 60 s and at start (per-account, 15 s cap); probe refreshes quota + catalog on demand | PRD §5.10 | probe test |
| Login: provider `Loginer` owns the secrets; the server polls every 2 s in a task, verifies the credential once, upserts deduped by identity, rebuilds the router, then publishes `login.state`; Popup flows are rejected until M2 | PRD §5.6.3 | `admin_login_flow_happy_path_and_failure` |
| Account creation for `commandcode`/instances verifies `models()` once before saving; failure → 400 `credential_rejected` | admin contract | secret test + instance test |
| Admin responses carry only public `meta` keys (`handle`, `email`, `tier`, `credits`, `in_flight`, `token_expires_ms`, `auto_ad`, `plan`) and `secret_hint` (last 4 of a plain secret; of the token field for a JSON credential, since 2026-12-09) | PRD §8 | `admin_never_returns_secrets` |
| FreePi `/session/reset` from the dashboard uses the account `proxy_url`, else `ONEBRIDGE_EGRESS_FREEPI`; non-FreePi → 400 `unsupported` | PRD §5.6.1 | `freepi_session_reset_is_accepted` (fake hook) |

## M3 additions

| Behaviour | Origin | Test |
|---|---|---|
| `onebridge serve` builds Gemini (credential sink + events; `gemini_cookie_rotate` runs in the provider-job loop), the free lane (`ONEBRIDGE_EGRESS_FREE`) and Antigravity (`AntigravityConfig::from_env`, config egress wins, direct egress only on macOS, `AgyLease` attached) | PRD §5.6 | `linked_antigravity_accounts_are_leased`, `pasted_credentials_are_inspected_without_a_network` |
| `freelane_probe` runs hourly, rereads `provider.free.settings.probe_enabled` each run and replaces `probe_reports` for `free` | PRD §5.6.1 | none (needs a fake upstream inside the job) |
| Pasted credentials go through an `AccountImporter` per provider: Gemini takes a cookie header or gsb JSON, Antigravity a refresh-token JSON; unusable input is `400 credential_rejected` before saving; one verification call (`models`) with a 60 s window; an empty name falls back to the credential identity | PRD §5.4 | `pasted_credentials_create_an_account_and_are_verified_once` |
| `GET /api/admin/requests`: filters (time, provider, model, account, key, `ok`/`error`/`<code>`, text), keyset cursor `"<ts>:<id>"`, 100 default / 500 max, newest first; each row has `status` (`ok`/`error`) and `http_status` (the stored HTTP status the client got); detail adds a `timeline` from the request's events | admin observe contract | `requests_detail_and_usage_serve_the_observe_contract`, `request_rows_carry_the_http_status_the_client_got` |
| Request timeline events: `request.attempt` per account call and `request.failover` on a pre-commit error (from `TrackingProvider`), `request.commit`, `request.error`, `request.done` from the handler; `request.logged` is broadcast on SSE without a second `events` row | admin observe contract | same |
| `usage` aggregates retained `requests` (lower-median TTFT, success rate, tokens/s) and fills every day in `ONEBRIDGE_TZ`; `overview` gives today, the last 60 minutes in minute buckets, provider health, attention items and the last 20 events | admin observe contract | same |
| Combos: name `[a-z0-9][a-z0-9._-]{0,47}`, unknown steps refused unless `force`, each step reports `gone`. Aliases: rowid id, `source` `seed`/`user`, duplicate `from` → 409 `alias_exists`, an alias to itself or one that closes a circle of the same kind → 400 `alias_loop` (v0.1.28), deleting a seed → 400 `seed_alias` | admin manage contract | `combos_and_aliases_round_trip_through_the_admin_api` |
| System prompts (PRD §5.16): precedence model (`provider/model`, then bare) → combo/auto → provider; `prepend`/`append`/`replace`; `{{date}}` (UTC), `{{model}}`, `{{provider}}`; PUT bumps `version`; `requests.prompt_id/prompt_version` recorded | PRD §5.16 | `a_system_prompt_is_applied_and_recorded` |
| Settings sections mask secrets (`bot_token_hint`, `secret_set`), seal Telegram/R2 secrets, validate retention ranges, egress URLs and the agy reserve (0–50). `GET /api/admin/system` reports version, uptime, DB path and size, backup freshness and doctor checks | admin manage contract | `settings_sections_system_and_peers_serve_the_manage_contract` |
| Peers: secrets sealed, plain `http` only for loopback; the test endpoint calls `<url>/health` with the admin bearer and stores `status`; only a successful answer moves `last_seen_at` (a failed test kept overwriting it until v0.1.28) | PRD §7 | same; `peer_test_keeps_the_last_successful_contact_time_when_it_fails` |
| `onebridge agy <args>` runs the agy profile manager (`ob_agy::run_cli`) on macOS | PRD §5.6.4 | `agy_takes_its_arguments_verbatim` (parsing only) |

## Known limits

- Model `status` is `ok`/`down` only.
- Client disconnect (499 `client_disconnected`) is covered by the stream's drop path, not by its own test.
- The dashboard FreePi session reset goes through a server-side hook in `onebridge` and does not share the provider's 5 s reset coalescing.

## M4 additions (media, Responses, popup login, forecasts, MCP hooks)

- **Reserved instance ids** (`surface::add_provider`): the built-in provider ids this build ships (`gemini`, `freepi`, `free`, `commandcode`, `antigravity`; `freecode` was removed in v0.1.23), every `RouterConfig.prefixes` key (`gsb`, `fpi`, `fp`, `ofm`, `cmc`, `ag`, `agcpy`) and every stored `prefix` alias are refused with `400 id_reserved`, message naming the clash. Test above.
- **Shared account**: a provider with `shared_account()` counts as 1 total / 1 ready; `provider.health` is `healthy`, never `idle`. A shared account the router expired or quarantined counts unready. `provider.health` events (SSE, Telegram) use the same readiness rule as the admin provider object (`ProviderTally` in `surface.rs`, installed into `EventBus`); test `an_expired_account_reports_the_provider_as_limited`.
- **Media store** (`crates/ob-server/src/media.rs`): content-addressed by `sha256(bytes)[..16]`, bytes + `<id>.json` sidecar (mime/kind/created_ms), 512 MiB cap and 24 h TTL (from gsb `internal/server/media.go` cache constants), TTL checked on read and swept on save. `save` is idempotent because Gemini's `MediaStore` hook and the HTTP response name the same bytes.
- **Media routes**: `POST /v1/images/generations` and `/v1/videos/generations` take the OpenAI body (`model`, `prompt`, `n` must be 1, `size`/`aspect_ratio`/`format`/`duration`, `response_format` url|b64_json), resolve through `Router::resolve`, accept only a resolved `gemini` target, and answer `{created, data:[{url|b64_json, revised_prompt, mime_type}]}` (shape from gsb `server/media.go:965-991`). Media generation does not pass `Router::chat`, so it picks the first active, non-leased account for the provider (`Surface::ready_account`).
- **`GET /v1/media/<id>`**: tunnel headers → 404 unless `ONEBRIDGE_PUBLIC_API` is on; `?key=` → 401 `api_key_in_query`; accepted auth is an API key, an admin session cookie, or `?exp=&sig=` where `sig = HMAC-SHA256(key, "<id>.<exp>")` hex and `0 ≤ exp-now ≤ 1 h`. The key is `Store::derive_key(b"onebridge:media-url")` (sha256 of the master key + context), so no new secret is stored. No `Access-Control-Allow-Origin` header is ever set (PRD §6).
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
| A case answered by the lane rather than the model (RateLimit, Quota, Capacity, Auth, Banned, or `no_active_account`/`account_cooling`/`account_busy`/`rpm_limit`) ends that model's run at once: nothing is stored, `bench.skipped` is published. Round 8: bbserver logged 45 such failures a night and stored score-0 runs | live bbserver 2026-12-09 | `a_bench_run_stops_without_a_score_when_the_lane_cannot_answer` |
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
- Credential proof before saving (`add_account` and import): `Provider::check_credential` runs for every provider (default: no extra call). FreePi calls `GET /me` (401/403 or `{"ok":false}` = rejected); Command Code calls the empty `POST /provider/v1/chat/completions` (above). Since v0.1.23 each verification runs under its own temporary account id `pending-<uuid>` (it was the shared `pending`), so concurrent verifies never share a provider's per-account state, and the server stores `Provider::verified_secret` when the provider returns one (Gemini returns its jar after `/app` may have rotated the pasted cookies) instead of the pasted secret. Test `ob-server/tests/verify_secret.rs`.
- CLI: `onebridge login <provider> [--peer <id|name>] [--label L] [--group G] [--proxy-url U]` drives the local instance over loopback, prints the code / link / "Chrome window opened", waits, and cancels on Ctrl-C. Exit 0 on done, 1 otherwise.

**Dashboard-facing additions**
- Providers carry `stats_24h {requests, errors, success_rate (0..1, null with 0 requests), ttft_p50_ms (nearest rank)}` from `requests` (bench writes no rows).
- `POST /api/admin/test-all` (`{}` or `{providers}`) runs the provider test for every enabled provider with an active account, 4 at a time, 30 s each; others are listed `ok:false` with `disabled`, `no_active_account` or `not_found` and `skipped: true` (tested ones carry `skipped: false`). Without a `model` it tests a listed healthy model first (then listed not unhealthy, then any not unhealthy, then any; never a `gone` one). Results come in completion order.
- Account JSON: `cooldown_until_ms` + `cooldown_reason` + `cooldown_model` (the active cooldown that clears last, per-model or account-wide, its upstream code and, for a per-model one, the model; from router memory); Command Code accounts expose `details.models`.
- `GET /api/admin/requests?error_code=` (exact match) and `GET /api/admin/requests/facets` (30-day accounts, keys, error codes; an account appears once it has served a row).
- Remove a model (`docs/specs/remove-model.md`, v0.1.19): `DELETE /api/admin/models/{provider}/{model_id}` → 204 sets state `removed` (a tombstone), unlists it, and drops its override and every account's selection of it; `POST /api/admin/models/remove-gone` (`{}` or `{provider}`) → `{removed: n}` does the same for every `gone` model; `POST …/{model_id}/restore` → 204 brings it back as `new` (unchecked, hidden until a sweep passes it; the restore starts that provider's sweep) when the last sync still offered it, else as `gone`. Unknown model or provider → 404. A removed model leaves the router catalog at once, is never health-checked, and is pushed to the router as removed (refused even with passthrough, `docs/behavior/router.md`). Model JSON carries `removed`; events `model.removed` and `model.restored`. Tests: `a_removed_model_stays_removed_through_syncs_until_restored`, `remove_gone_models_tombstones_only_gone_rows` (store), `a_removed_model_leaves_lists_and_routing_until_restored`, `remove_gone_clears_the_models_the_upstream_dropped` (server).
- Stable listing and bulk models (`docs/specs/stable-models.md`, v0.1.20):
  - `GET`/`PUT /api/admin/settings/model-listing` reads or sets `{"mode": "stable" | "all"}`, stored per host; the default is `stable`. Any other mode → 400. A PUT takes effect at once.
  - In `stable` mode `/v1/models` and `/p/<provider>/v1/models` leave out every listed model that fails the stable rule (`crates/ob-server/src/stable.rs`):
    - its last health check must have passed (`healthy`), or it is `unknown` on a lane without checks;
    - with at least 5 requests in the last 24 h, it also needs a success rate of at least 90% and a TTFT p50 of at most 10 s.
  - The unstable set is pushed after every sweep, sync, remove or restore, and every minute by the auto stats job. Routing is unchanged: a client that names an unstable model is still served.
  - Model JSON carries `stable`.
  - `POST /api/admin/models/remove` and `POST /api/admin/models/restore` (`{"models": [{"provider", "model_id"}]}`, 1–500 entries, else 400) remove or restore in one transaction and answer `{removed: n}` / `{restored: n}`. Unknown models, unknown providers and entries already in the target state are skipped. A bulk restore starts a sweep of each provider it touched.
  - Tests: `stable_only_listing_hides_models_that_fail_health_or_real_traffic`, `bulk_remove_and_restore_count_only_the_models_they_change`.
- `PATCH /api/admin/models/{provider}/{model_id}` stores `display`, `context` and per-key `caps` in `model_overrides`; they win over every catalog sync and feed routing; `null` clears that field; `DELETE …/override` restores the synced values; models carry `overridden`.
- `GET /api/admin/system` adds `server {bind, port, admin_key_set, admin_key_origin (env|cli|config|unset), master_key_source (keychain|file), master_key_file}`; never a key value.
- `POST /api/admin/keys/{id}/rotate` → `{key, token}`: same id, name and scopes, new token shown once, the old token stops at once; a revoked or unknown key is 404.
- `GET /api/admin/import/sources` and `POST /api/admin/import {sources?, activate?}` run the same planners as `onebridge import` on this host's files (read only); see `import.md`.
- `PATCH /api/admin/accounts/{id}` accepts `models` (Command Code selected set; each must be in the catalog, else `400 unknown_model`) and `auto_ad` (FreePi, per account). `POST /api/admin/accounts/{id}/rotate` rotates a Gemini jar now (other providers `400 unsupported`; upstream 401/403 → 502 `upstream_auth_error`, 429 → 429 with `Retry-After`).
- Telegram settings hold `quota_low_percent` (1–50, default 10). `GET /api/admin/settings/r2` always returns the full shape with the backup job's defaults (`prefix: "onebridge/"`, `keep_days: 30`).

**Runtime**
- System prompts are chosen per attempt after model resolution (`ob_router::PromptHook`): the target model's prompt, then the requested combo/auto, then the step's provider. A failover to another model in a combo gets that model's prompt; `Routed.prompt` records the id and version used.
- `Provider::apply_settings` applies provider settings without a restart (FreePi `auto_ad`, free-lane `probe_enabled`, Gemini `default_effort`). Gemini's stored settings are also applied at startup.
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

- `GET /api/admin/overview` adds `kpis {requests_today, requests_delta_pct, tokens_today, success_rate, errors_today, ttft_p50_ms, failovers_today}`. Since round 8 (2026-12-09) the `*_today` values cover the last 24 hours (rolling, as the dashboard labels them) and the delta compares them with the 24 hours before; it is `null` when that window has no rows. Before, they counted from UTC midnight (09:00 WIT), so the morning's requests were missing (test `overview_kpis_cover_the_last_24h_and_the_24h_before`); `success_rate` and `ttft_p50_ms` are `null` with no requests. Existing fields are unchanged.
- `GET /api/admin/usage` accepts `days=90` and `key=<key_id>` (every aggregate honours the key) and adds `previous {requests, tokens, success_rate, ttft_p50_ms}` for the period before, `daily_by_provider`, `performance.by_model/by_key` (`tok_s = Σ tokens_out / Σ max(duration − ttft, 0)`, `null` when that sum is zero) and `detail_days = min(days, retention.request_days)`, the part of the window the per-request figures cover.
- Provider items: `stats_24h.uptime_pct` is the share of the last 24 h the provider was not `down`, from recorded `provider.health` transitions, `null` when the first known transition is inside the window. Only the Antigravity item adds `antigravity {switches_24h, weekly_left_pct, reserve}`.
- `POST /api/admin/providers/test-connection` takes the add-provider body, lists the upstream's models with a throwaway account and answers `{ok, latency_ms, models_found, sample_models (≤ 10), error}`; it stores nothing and masks the submitted secret in errors. openai-compat instances take `unknown_models: "passthrough" | "strict"` on add and PATCH (other values 400).
- `GET /api/admin/requests` accepts `failovers_only=true`. `GET /api/admin/requests/{id}`: every timeline entry has `offset_ms` from the request start (`ts_ms − duration_ms`) and `model` where known; `received` is always first, the rest sort by time and then by recorded order; new entries `received`, `routed`, `first_token`; new `path` lists the attempts in order (`failed` with its class, `served`, `skipped` for chain steps) with provider, account, model and `duration_ms`. Tests `http.rs::request_detail_has_a_per_attempt_path_and_offsets`, `surface::timeline_order_tests::*`.
- Combo items add `stats {requests_24h, success_rate, clients, last_step_over}` (24 h, `success_rate` `null` without rows) and `used_by` (key names that called the combo). Test `http.rs::combo_stats_and_used_by_come_from_the_request_log`.
- `POST /api/admin/models/test` accepts `account_id` (must belong to the model's provider; pins that account, no failover) and `prompt` (≤ 2000 characters), and answers `account_name` and `tokens_per_s`.
- `POST /api/admin/doctor` runs the CLI doctor's config, store, master-key and backup checks against the live server and answers `{checks: [{name, ok, detail}]}`, read-only and without secret values; a warning is `ok: false` with its detail.
- `PATCH /api/admin/accounts/{id}` with `priority` is covered by `patching_account_priority_is_accepted_and_stored` (no code change).

## Latency and stability pass (round 5, 2026-12-08, v0.1.10)

- The `request.commit` event data, shown as `data` on each timeline entry of `GET /api/admin/requests/{id}`, carries the stage timings `parse_ms` (JSON body), `resolve_ms` (model to target), `select_ms` (account selection and permit waits, summed over every attempt since v0.1.23), `queued_ms` (the queue-wait part of `select_ms`, v0.1.23), `failed_attempts_ms` (time in attempts that failed over, v0.1.23), `upstream_ms` (provider call to the first committed event) and `route_ms`, plus `attempts`. `route_ms` minus `upstream_ms` minus `select_ms` is no longer an unexplained gap: it is mostly `failed_attempts_ms`. Measured overhead before the provider call is 0–1 ms and after the commit 1–4 ms.
- `scripts/latency.py` measures TTFT per provider directly, through OneBridge and through 9router, and splits OneBridge's time into before and inside the provider call from that timeline (see the README benchmark section).

## Provider health counts failing accounts (2026-12-08, v0.1.13)

- A ready account counts as failing when its last 3 counted attempts failed, the newest less than 15 minutes ago, with no success since (`Router::account_failing`; in memory, not kept across restarts). `BadRequest`, `Unsupported` and `Conversation` errors neither count nor reset the streak. Every ready account failing gives `down`, some give `limited`. `accounts_ready`, `accounts_blocked` and routing do not change. Before this, health came from account status alone, so FreeCode on bbserver read `healthy` while every request failed with `api_error`.
- The router emits `account.failing` (`data {failing, reason}`) when an account starts or stops failing, and the event bus answers it with `provider.health` (no status is written). When the 15 minutes pass with no traffic, the admin JSON shows the new health but no event fires until the next change.
- Tests: `http.rs::an_account_whose_attempts_all_fail_makes_the_provider_down`, `::a_failing_shared_account_makes_the_provider_down`, `::an_account_starting_and_stopping_to_fail_publishes_provider_health`, `tests.rs::failing_ready_accounts_lower_provider_health`.

## Model health sweep (round 6, 2026-12-08, v0.1.14)

- `CATALOG_SYNC_EVERY` is 2 h (was 6 h). The catalog job runs the sync and then the health sweep (`crates/ob-server/src/health.rs`, job timeout 40 min). The sweep also runs 60 s after start, and `POST /api/admin/models/sync` sweeps that provider in the background.
- Client lists show only listed models: `/v1/models` and `/p/<id>/v1/models` use `Router::listed_catalog()`, the MCP `models` tool skips rows with `listed != true` (a peer row only when it says `listed: false`), and server-side `auto/*` candidates need `listed`. The dashboard Models page lists every model except removed ones, which sit behind its Removed filter; admin model JSON carries `health` (`unknown`/`healthy`/`unhealthy`), `health_reason`, `health_checked_ms` and `listed`, and the page shows a HIDDEN badge with the reason.
- Rules (migration `0009_model_health`, `Store::record_model_health`): a new model starts `unknown` and hidden; one pass lists it; 2 failed sweeps in a row (`HIDE_AFTER_FAILS`) hide it; `model_not_found`/404 hides it at once; a model the catalog marks `gone` is hidden with reason `gone` and needs a pass to come back. A RateLimit or Quota answer gives no verdict for that model and the sweep moves on; the provider's probes stop only on a local gate refusal (`rpm_limit`, `account_busy`) or once no usable account is left (an account-wide cooldown such as FreePi `hourly_ceiling`). Capacity, Auth, Banned and Conversation give no verdict (they describe the account). Migration `0010_hide_unchecked_models` (v0.1.15) hides every model still `unknown`: v0.1.14's 0009 had kept existing rows listed, which on bbserver left 55 Command Code models listed with no account, and its sweep stopped a whole provider at the first model-scoped 429 (FreePi `model_requires_credits`, Gemini `model_substitution`) and checked almost nothing. For about 60 s after an upgrade, plus probe time, the lists hold only models with real traffic in the last 2 h.
- Usable account: enabled, status Active, not leased to agy, and not blocked in the router (live status, account-wide cooldown, provider or egress pause). Proof by traffic: a status-200 request in the last 2 h on a usable account is a pass and skips the probe. Otherwise one probe ("Reply with OK.", `max_tokens 8`, streamed, 30 s) goes through `bench::route_once`, scoped to the usable accounts and tagged `PROBE_EXTRA`, under the bench's per-provider lock. Probes never reach the request log, usage or auto stats, and do not move provider health.
- Antigravity is traffic-only: no probe is ever sent on that lane (ban risk, `docs/behavior/antigravity.md`); its models pass on real traffic, and the catalog still hides `gone` ones. A model with no traffic keeps its state.
- Cost: at most one tiny request per listed or unknown model without real traffic in the last 2 h, per sweep (about 12 sweeps a day), through every gate of the provider.
- Antigravity (round 8, 2026-12-09): the lane is still never probed, but its never-checked (`unknown`) models are listed while at least one account can serve the provider and hidden again when none can (`Store::set_unchecked_model_listed`); a model with a real verdict keeps it. Before, every Antigravity model stayed hidden from `/v1/models` until it had traffic, and clients could not pick one. Tests `antigravity_models_are_never_probed_and_listed_from_the_catalog`, `unchecked_antigravity_models_hide_when_no_account_is_usable`.
- Tests (`ob-server/tests/http.rs`): `a_new_model_is_hidden_until_its_first_pass`, `two_failed_sweeps_in_a_row_hide_a_listed_model`, `a_model_not_found_answer_hides_a_model_at_once_and_one_pass_shows_it_again`, `a_model_scoped_limit_skips_only_that_model`, `an_account_wide_limit_changes_nothing_and_stops_the_provider_for_the_sweep`, `antigravity_models_are_never_probed_and_pass_on_real_traffic`, `real_traffic_counts_as_a_pass_and_skips_the_probe`, `probes_skip_banned_paused_and_leased_accounts`, `probes_go_through_the_provider_gates`, `probe_calls_stay_out_of_usage_auto_stats_and_provider_health`, `the_dashboard_still_lists_hidden_models_with_their_health`, `a_model_the_catalog_dropped_stays_hidden_until_it_passes_again`; `tests.rs::the_catalog_sync_and_health_sweep_run_every_two_hours`; `ob-store tests/store.rs::models_never_checked_are_hidden_by_migration_0010_until_they_pass`; web `catalog.test.ts`, `ModelsPage.test.tsx`.
- Not covered: models of a newly added account or provider wait for the next sweep (up to 2 h) unless the owner presses Sync catalog. Since v0.1.25 a model list sweeps a provider whose live refresh found new models (see Live catalog refresh); Gemini and Antigravity still wait. The `model_not_found` verdict comes from the router's final error; since the round 6 router fix a catalog miss while siblings cool ends as a 429 (no verdict), so only a miss on every usable account hides the model.

## Antigravity polling (round 6, 2026-12-08, v0.1.14)

- The quota sync polls an Antigravity account only if the router used it in the last 30 min (`ANTIGRAVITY_QUOTA_WINDOW`), and the catalog sync stops after the first Antigravity account that answers. Probe traffic does not count as use. Test `http.rs::antigravity_polls_only_recently_used_accounts_and_one_catalog_account`.

## Provider stage timings (round 6, 2026-12-08, v0.1.14)

- `request.commit` data also carries the serving attempt's provider stage marks, in ms from the start of the provider call (the same origin as `upstream_ms`): `call_ms` (provider call returned), and for Gemini `prepared_ms` (token, catalog, uploads), `headers_ms` (StreamGenerate headers), `first_frame_ms`, `first_text_ms` and `released_ms` (first event past OneBridge's gates). A router `request.failover` carries the failed attempt's marks. Tests `http.rs::request_detail_has_a_per_attempt_path_and_offsets`, `ob-gemini gemini.rs::a_served_turn_marks_every_latency_stage`.

## Dashboard defect pass (round 7, 2026-12-09)

A scan of every dashboard page on bbserver and the Mac found data shown wrong. These are the server-side fixes; each test fails without its fix.
- `POST /api/admin/login/{id}/complete` `{redirect_url}` finishes a `flow: "redirect"` login (Antigravity on a host without a display; see `antigravity.md`). → 204; empty paste `400 invalid_request`; unknown attempt `404 not_found`; ended attempt `409 login_finished`.
- Overview `attention` lists only what still holds. It skips items for deleted accounts, keeps `account_expired` only while the account is still Expired or Quarantined, keeps `provider_down` only while the provider is down, and keeps the newest item per kind, provider and account. Test `overview_attention_lists_only_what_still_needs_the_owner`.
- Usage: a day the rollup copied to `usage_daily` while its rows are still in `requests` was counted twice. Only sealed `usage_daily` rows (days whose rows were pruned) are read now (`ob-store` `usage_days_at`, test `store.rs::daily_usage_counts_each_request_once_after_a_rollup`). `serve.rs` passed the `ONEBRIDGE_TZ` offset in seconds where minutes were expected, so at UTC+9 the day buckets ran 22 days into the future; test `serve::tests::the_zone_offset_is_in_minutes`.
- Egress: an egress URL saved in Settings is applied at start for every provider whose `ONEBRIDGE_EGRESS_<ID>` is unset; the environment wins, and a saved change needs a restart (`serve::apply_stored_egress`, test `serve::tests::dashboard_egress_applies_where_the_environment_sets_none`). `GET /api/admin/settings/egress` entries carry `source: "settings" | "env"`; an env entry is `{proxy_url_set: true, proxy_url_hint: null, source: "env"}` and never shows the URL (test `egress_settings_say_which_providers_the_environment_sets`).
- Every router rebuild (account added, changed, paused or deleted) records a `provider.health` event when a provider's health changed (Warn when down), so uptime and the dashboard follow changes outside the router (test `an_account_change_records_the_provider_health_it_brings`).
- `GET /api/admin/system` and the doctor read as sizes and ages: the database "1.3 MB at <path>", backup freshness "last backup 2 h 5 min ago", the doctor "last snapshot …" (decimal units; "N min ago", "N h M min ago", "D d H h ago" from 48 h). Test `system_doctor_details_read_as_sizes_and_ages`, `doctor` unit tests.
- `secret_hint` of a JSON credential is the tail of its first token field (`refresh_token`, `access_token`, `api_key`, `token`, `key`, camelCase too), else of its longest string value, never JSON punctuation (`ob-core` `secret.rs` tests).
- Test all picks a listed healthy model and marks skipped providers (above); test `test_all_tries_a_listed_healthy_model_and_marks_what_it_skipped`. Account JSON names the cooling model (`cooldown_model`, above); test `account_json_exposes_the_router_cooldown`.

## Provider profile, latency split, settings (v0.1.21)

- **Provider profile.** Each provider's JSON has `profile: {avatar, color, image_url}`. `avatar` is `letter`, `upload` or one of 12 templates (`neko`, `kitsune`, `usagi`, `kuma`, `kero`, `robo`, `hantu`, `slime`, `tako`, `fukuro`, `kumo`, `saboten`); `color` is `#RRGGBB` or null. `PATCH /api/admin/providers/{id}` takes `profile` (a field left out keeps its value; `color: null` clears it; `upload` needs an uploaded image first). The PATCH and `PUT /api/admin/settings/telegram` check every field before writing anything, so a 400 saves nothing. `GET /api/admin/providers/{id}` returns one provider as the list shows it.
- **Avatar image.** `PUT /api/admin/providers/{id}/avatar` takes the raw bytes: at most 256 KB (else 413 `avatar_too_large`), and the type comes from the magic bytes only, PNG, JPEG or WebP (else 415 `unsupported_image`; SVG, HTML and GIF are refused). `GET` serves it with the sniffed type, `X-Content-Type-Options: nosniff`, `Content-Security-Policy: default-src 'none'; sandbox` and `Cache-Control: private, max-age=86400`; `image_url` carries a `?v=<hash>` cache buster. `DELETE` drops it and the provider shows its letter again.
- **Storage.** Only new settings keys, so an older binary runs on the same database: `provider.<id>.profile` (`{avatar, color, image: {mime, hash}}`) and `provider.<id>.avatar_image` (`{mime, data}` base64, read only when the image is served).
- **Latency split.** `GET /api/admin/stats/latency?last=50&provider=<id>` (`last` 1..1000, default 50) returns medians over the newest timed `request.commit` events: `ttft_ms` (`route_ms`), `provider_ms` (`upstream_ms`, provider call to its first committed event), `before_provider_ms` (`parse_ms + resolve_ms + select_ms`, permit wait included) and `after_commit_ms` (`route_ms` minus the other two), plus `n` and `per_provider`. A failover commit (`attempts > 1`) counts toward `ttft_ms` and `provider_ms` only, so failover time is never reported as OneBridge time; the two OneBridge parts are null when every sample failed over. The query reads at most the newest 20000 events (`TIMED_COMMIT_SCAN`, `events_ts` index), so it stays fast on a large table. The client-to-OneBridge hop is not measurable here. The `provider` filter is the provider id. Code `crates/ob-server/src/latency.rs`.
- **RPM gate.** `gates.rpm` is a number or null; null and 0 both mean no limit (`gate_rpm`), on PATCH and when stored gates or instance rows load. Before v0.1.21 an RPM of 0 made the router panic (a zero-capacity bucket gave an infinite wait), and `rpm: null` on an instance provider could not clear its limit. Tests `ob-router/tests/gates.rs::rpm_zero_means_no_limit`, `ob-server/tests/http.rs::provider_rpm_zero_means_no_limit`, `::an_instance_rpm_limit_clears_with_null_or_zero`.
- **Settings.** `telegram.events` holds the per-event alert switches (see `telegram.md`). `bench` has `enabled` (missing means on); `PUT /api/admin/settings/bench` merges, so a field left out keeps its stored value. A night with the benchmark off publishes `bench.skipped` with `{reason: "disabled"}`.

## Egress routes, assignments and tunnels (v0.1.21)

Code: store `crates/ob-store/src/egress.rs` (migration `0011_egress`, additive only), server `crates/ob-server/src/egress.rs`, supervisor `crates/onebridge/src/tunnel.rs`. Decision: `docs/adr/0007-egress-routes-and-supervised-tunnels.md`.

- **Routes** are named exits: the built-in `direct` (not editable, 409), `proxy` routes with a URL, and `tunnel` routes a `use` tunnel exposes. Route URLs are sealed like secrets; JSON carries only `proxy_url_hint`, and errors never contain the URL. `GET/POST /api/admin/egress/routes`, `PATCH/DELETE /api/admin/egress/routes/{id}` (`proxy_url` only on `kind: "proxy"`), `POST /api/admin/egress/routes/{id}/test`. Each route has `status`, a masked `exit_ip_hint`, `handshake_ms` (the timed exit-IP check), `used_by` and `source` (`builtin`, `setting`, `env`, `account`). Health is checked at start and every 60 s.
- **Assignments**: one route per provider, `GET /api/admin/egress/assignments`, `PUT /api/admin/egress/assignments/{provider}`. Applies to the next request, no restart. A provider set by `ONEBRIDGE_EGRESS_<PROVIDER>` is read-only (`source: "env"`, PUT 409); when that variable is no longer set at start, its env-owned rows are dropped and the provider falls back to its setting or direct.
- **Per account**: `PATCH /api/admin/accounts/{id}` takes `egress_route` (a route id, or `null` for the provider's route) and `proxy_url: null` clears the account's own proxy.
- **Precedence** for each account: its `egress_route` override, then its own `proxy_url` (legacy, or set in Add account), then the provider's assignment, then direct. `direct` is a sentinel, never handed to an HTTP client as a URL. A route that cannot produce a URL fails closed (`egress-missing://route`) instead of silently going direct. The old Settings egress form writes through to the provider's assignment.
- **One-time migration**: on first start the legacy per-provider egress settings and account proxies become routes and assignments (marker `egress.migrated`); the old values stay in place, so an older binary still runs on the same database.
- **Verification uses the route**: adding an account, a login and a re-login verify the credential through the egress the account will use (`effective_proxy`), not the host's own IP.
- **Live changes**: route edits, assignments and tunnel changes rebuild the router snapshot at once. Pooled provider clients are keyed by `(connection epoch, proxy)`; a tunnel reconnect bumps the epoch and older clients are evicted.
- **Tunnels**: `GET /api/admin/egress/tunnels`, `PUT /api/admin/egress/tunnels/{id}` with `{mode, enabled, ssh_host, remote_port, local_port}`. `share` (`ssh -R`) lends this host's IP to a peer; `use` (`ssh -D`) exposes a peer's IP as a local SOCKS route. The supervisor in `serve` runs `ssh -N` with `BatchMode`, `ExitOnForwardFailure`, `ConnectTimeout` and `ServerAlive*`, reconnects with capped backoff and jitter, and validates the ssh alias (no option injection). Before each `share` (re)connect it clears a stale remote listener on `remote_port`, killing only `sshd` processes on that port. Warning: pointing a `share` tunnel at a port another live forward already holds (for example a LaunchAgent tunnel) takes that port over. Enabled tunnels do not start by themselves after an upgrade; disabling keeps the configuration. `IPQoS=lowdelay` was measured (median 851 ms vs 842 ms without) and stays off.
- **Warm connections**: the shared HTTP client keeps idle connections 300 s with TCP keep-alive 30 s (HTTP/2 keep-alive where the client supports it), so the first request after a pause reuses the connection. Test `ob-core http::tests::a_connection_is_reused_after_a_pause_longer_than_the_old_idle_window`.
- Tests: `ob-store/tests/store.rs` (egress rows, migration, env purge), `ob-server/tests/http.rs` (`a_route_edit_reaches_the_live_router_without_a_restart` and the egress API tests), `onebridge` `tunnel/tests.rs` (backoff, share clear and reconnect, option-injection rejection, `use -D`), `serve.rs` `a_direct_account_never_sends_the_sentinel_as_a_proxy`.
- Not verified live: a real supervised tunnel against a peer (only fake-ssh tests ran), and an older binary on a migrated database.

## Public API through the tunnel (v0.1.22)

Code: `crates/ob-server/src/openai.rs` (`tunnel_gate`, `principal_for`), `crates/onebridge/src/config.rs`. Decision: `docs/adr/0008-one-instance-and-a-public-api.md`. Spec: `docs/specs/single-instance-bbserver.md`.

| Behaviour | Source | Proof (tests) |
|---|---|---|
| `ONEBRIDGE_PUBLIC_API` is read from the CLI, the environment or `config.env`, off by default and when unreadable; a settings row cannot set it, and the settings route refuses the key | ADR 0008 | `config::tests::the_public_api_is_off_unless_the_environment_turns_it_on`, `settings_reject_security_and_locked_keys` |
| `ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT` is read the same way (off by default and when unreadable, never from a settings row). With it, Antigravity may use `direct` egress off the Mac | owner choice 2026-12-10 | `config::tests::direct_antigravity_egress_off_the_mac_needs_the_environment`, `serve::tests::antigravity_may_go_direct_on_the_mac_or_when_the_operator_allows_it`, `settings_reject_security_and_locked_keys` |
| Flag off: a tunnel request to `/v1/*` or `/p/*/v1/*` is 404 `not_found` | PRD §8 | `without_the_public_api_flag_the_tunnel_does_not_reach_v1` |
| Flag on: tunnel requests to `/v1/*`, `/p/*/v1/*` and `/v1/media/<id>` use the loopback auth (API key in `Authorization`, 401 without one); `/mcp` stays 404 | ADR 0008 | `the_public_api_flag_opens_v1_to_the_tunnel_with_a_key_but_not_mcp` |
| A rejected key (401) from a tunnel client counts against its `Cf-Connecting-IP`, trusted only from a loopback socket peer; after 5 failures in 60 s that address gets 429 `rate_limited` with `Retry-After`, before the key is checked. Other addresses and loopback keep working; a missing key is not counted | ADR 0008 | `wrong_keys_through_the_tunnel_lock_out_only_their_own_address` |
| `GET /api/admin/capabilities` through the tunnel with the flag on reports `api_base` = `https://<Host>/v1` (host restricted to letters, digits, `.`, `-`, `:`); otherwise the bind address | ADR 0008 | `a_public_api_shows_its_public_endpoint_to_the_remote_dashboard` |

- The limiter is the admin limiter (`RateLimiter`, same window and map cap). Admin failures through the tunnel are keyed by the socket peer unless Cloudflare Access is configured, so the two never share a bucket for a remote address.
- Known limit: Cloudflare's proxy read timeout (100–125 s) applies to the time before response headers. OneBridge sends headers with the first delta, so a non-streamed answer slower than that ends in `524` at Cloudflare.

## Per-key model access (v0.1.24)

Code: `crates/ob-server/src/access.rs` (matching), `openai.rs` (`resolve_permitted`, `models_response`), `handlers.rs` (`create_key`, `patch_key`), `crates/ob-store` (`api_keys.allowed_models`, migration `0013_key_model_access`). Spec: `docs/specs/key-model-access.md`, copied from 9router's key model access (owner request 2026-12-10).

| Behaviour | Source | Proof (tests) |
|---|---|---|
| A key's `allowed_models` is a JSON array; empty allows every model (every key created before v0.1.24). Entries match case-insensitively; `*` matches any run of characters, `/` included; `!x` or `-x` denies, and a deny match wins; a list of only deny entries allows everything else | 9router `modelpattern.go` | `access::tests` (13 unit tests) |
| A request is matched by the model as typed (without `@think=`), `<provider>/<typed>` on `/p/<provider>`, and the resolved target: `<provider>/<model>`, `combo:<name>` or `auto/<name>`. Allowing a combo or an `auto/*` profile allows whatever it routes to | spec §3 | `wildcards_deny_entries_and_combos_follow_the_allowlist_rules` |
| `/v1/chat/completions`, `/v1/responses`, `/p/<provider>/v1/chat/completions` and image and video generation answer `403 model_not_allowed` (`permission_error`, "This API key is not allowed to use model X") before routing, also for an unknown model the key may not name; the refusal is logged as a failed request | spec §4 | `a_key_limited_to_some_models_cannot_call_or_list_the_others` |
| `/v1/models` and `/p/<provider>/v1/models` list only the models the key may call | spec §4 | same test |
| A stored list that cannot be parsed reads as `["!*"]`: the key may call nothing until the list is saved again | fail closed | `api_key_model_access_round_trips_and_fails_closed` |
| `POST /api/admin/keys` takes `allowed_models`; `PATCH /api/admin/keys/{id} {"allowed_models": [...]}` replaces it (404 for an unknown or revoked key; a body that is not `{"allowed_models": [string, ...]}`, an unknown field included, is `400 invalid_request`); rotate keeps it; the key list returns it. Entries are trimmed and case-insensitive duplicates dropped; more than 200 entries, an empty entry or one over 200 characters → `400 invalid_allowed_models` | spec §5 | `admin_keys_carry_and_replace_the_model_list` |

- The key row is already read on every request, so the check adds no query.
- MCP tools (`test_model` and the rest) are not limited by the list: an MCP key is an admin-side scope.


## Live catalog refresh (v0.1.25)

Owner request 2026-12-10: model lists should update on their own, the way 9router's live catalog does (`9router-go internal/handlers/chat/live_catalog.go`: 5-minute cache per credential, stale catalog served while one background refresh runs).

- `GET /v1/models` and `GET /p/<id>/v1/models` call `Surface::refresh_stale_catalogs`. A live provider whose catalog was last fetched more than `LIVE_CATALOG_TTL` (5 min) ago gets one background `sync_models` for that provider. The response is built at once from the catalog the router has, so a client never waits on an upstream.
- Each catalog fetch (start-time sync, the 2-hour job, Sync catalog, an account added, a live refresh) records its time per provider. The time is set before the refresh task starts, so concurrent lists start one refresh, not one each. A failed fetch keeps the last catalog and waits the full TTL before the next try.
- When the refresh adds a model, that provider's health sweep runs, so the model is listed after its first passing probe (minutes) instead of at the next 2-hour sweep. A refresh that adds nothing sends no probe.
- Gemini and Antigravity (`CATALOG_SYNC_ONLY`) are never refreshed this way: a catalog call on a Google account can be linked to it and spends it. They keep the 2-hour job and the Sync catalog button.
- Tests (`ob-server/tests/http.rs`): `a_model_list_refreshes_a_stale_catalog_once_in_the_background` (stale list, five concurrent lists, one upstream catalog call, the new model listed after its sweep), `a_model_list_never_refreshes_a_google_account_catalog`.
- Not covered: a provider nobody lists models for is still refreshed only by the 2-hour job.

## Per-account keys on custom providers (v0.1.25)

- `POST /api/admin/providers` no longer needs `secret` for `bearer` or `header` auth. With no instance key, each account on the instance calls the upstream with its own key (`ob-openai-compat` already fell back to the account secret), the way a 9router node holds several API keys. A blank or whitespace `secret` counts as none: stored as `""` it would win over the account's key and send no `Authorization` header. Test `http.rs::an_instance_without_its_own_key_calls_the_upstream_with_each_accounts_key`.

## Dashboard self-update (v0.1.26)

Spec `docs/specs/self-update.md`. Code `crates/ob-server/src/update.rs`, wired in `crates/onebridge/src/serve.rs`.

- **Check.**
  - The `update_check` job reads GitHub's latest release of `BadryansahBangsawan/onebridge` every 6 h, plus once 30 s after start (no token, 10 s timeout).
  - Only a strictly newer semver counts. A failed check keeps the last good result and sets `check_error`.
  - `GET /api/admin/update?refresh=1` forces a check, at most once per 60 s. The first newer version seen emits `update.available`.
- **Install.** `POST /api/admin/update` `{"version":"x.y.z"}` answers 202 and works in the background:
  1. Downloads the target's tarball and `SHA256SUMS` (256 MiB cap, 5 min per download) into `.onebridge-update/` next to the binary, and verifies the checksum before anything is written next to the binary.
  2. Extracts with the system `tar` and checks that `onebridge.new --version` prints the release version.
  3. Snapshots the database with `Store::backup`. The name is `backups/onebridge-YYYYMMDD.db`, so an update replaces that day's nightly snapshot.
  4. Writes the marker `~/.onebridge/update.json` (`from`, `to`, `attempts`), then writes `onebridge.prev` through a temp file and a rename, then renames `onebridge.new` over the binary. If any of these steps fails, the steps before it are undone (the marker is removed) and the running binary is never touched. Nothing is ever copied into the binary path. An archive whose `onebridge` is a symlink is refused.
  5. Shuts down gracefully and exits 75. systemd (`Restart=on-failure`) and launchd (`KeepAlive.SuccessfulExit=false`) start it again.

  Any failure sets `state` to `failed` with `state_error`, leaves the running binary unchanged and emits `update.failed`.

  A second POST while one runs gets 409 `update_in_progress`. A version other than the latest newer release gets 409 `update_not_available`.
- **Rollback.**
  - Each start of version `to` counts an attempt, in `main` before argument parsing and config, so a release that fails on its own flags or config still counts. It holds the home lock briefly. Only `serve` counts (named, or the default command); `--version`, `--help` and every other subcommand never touch the marker. A start that finds 3 attempts already made restores `onebridge.prev` and exits 75, so the new version gets 3 real tries.
  - If the rollback cannot run (for example `onebridge.prev` is missing), the marker records the error. Every start then logs it at error level, sets `state` to `failed` with that `state_error`, and emits `update.failed` until the operator fixes it by hand: put `onebridge.prev` back, or delete `update.json`.
  - The early check mirrors the global flags that take a value (`VALUED` in `crates/onebridge/src/serve.rs`). A new global flag with a value must be added there.
  - The version that reaches ready deletes the marker and emits `update.applied` (`from`, `to`) or `update.rolled_back`. In `update.rolled_back`, `from` is the version that failed and `to` the one that came back.
  - A binary that crashes before `main` reaches the start check (a loader error, for example) never counts and is never rolled back.
  - The database snapshot is never restored automatically. To restore it by hand: stop the service, copy `~/.onebridge/backups/onebridge-YYYYMMDD.db` over `onebridge.db`, start it.
- **When install is supported.** All of these must hold:
  - it runs under systemd (`INVOCATION_ID`), or under launchd on macOS: parent pid 1 and an `XPC_SERVICE_NAME` that is a job label (non-empty, not `0`, not `application.*`). A `nohup` or terminal run reports install as unsupported, since nothing would restart it;
  - the target is `x86_64-unknown-linux-gnu` or `aarch64-apple-darwin`;
  - the binary's folder is writable;
  - `ONEBRIDGE_SELF_UPDATE` is not `false`.

  Otherwise `install.supported` is `false`, with the reason, and `install.command` gives the `deploy/deploy.sh` line.
- **bbserver.** `deploy/onebridge.service` gains `ReadWritePaths=/home/admin/apps/onebridge`. That folder holds `master.key` and `onebridge.env`, which the service can now write too. It also gains `StartLimitIntervalSec=60` and `StartLimitBurst=10`, so three failed starts plus the rollback stay within systemd's start limit. The unit change needs one copy plus `daemon-reload` on the next manual deploy.
- **Not proven live.** The restart through systemd or launchd and a real GitHub download were not run in tests. The fake-GitHub tests cover everything up to the exit request.

| Rule | Test |
|---|---|
| Only a strictly newer release counts | `update.rs::only_a_strictly_newer_release_counts`, `tests/update.rs::the_running_version_or_an_older_one_is_not_an_update` |
| A failed check keeps the cached result; refresh is limited | `tests/update.rs::a_newer_release_is_reported_and_a_failed_check_keeps_it` |
| A checksum mismatch leaves the binary unchanged | `tests/update.rs::a_checksum_mismatch_aborts_and_leaves_the_binary_unchanged` |
| A swap keeps `.prev`, writes the marker and the snapshot, and asks for a restart | `tests/update.rs::an_install_swaps_the_binary_keeps_prev_writes_the_marker_and_asks_for_a_restart` |
| Rollback after 3 starts that never reached ready; it is reported once ready | `update.rs::three_starts_that_never_reach_ready_bring_the_old_binary_back`, `tests/update.rs::a_rolled_back_start_that_reaches_ready_reports_the_rollback` |
| One install at a time; only the latest newer version | `tests/update.rs::a_second_post_while_one_runs_gets_409`, `::only_the_latest_newer_release_can_be_installed` |
| Swap order: a marker that cannot be written leaves the binary untouched; a symlinked binary is refused | `tests/update.rs::a_marker_that_cannot_be_written_leaves_the_binary_untouched`, `::a_symlinked_binary_in_the_archive_is_refused` |
| The start counts before flags and config, only for `serve`, and not while a daemon holds the lock | `serve.rs::a_serve_start_counts_before_flags_and_config_are_read`, `::other_commands_never_count_or_roll_back`, `::a_start_while_the_daemon_holds_the_lock_does_not_count` |
| A rollback that could not run is reported | `tests/update.rs::a_rollback_that_could_not_restore_the_old_binary_is_reported` |
| Only systemd or a real launchd job counts (a `nohup` run on the Mac does not) | `update.rs::only_systemd_or_a_real_launchd_job_counts_as_a_service_manager` |
| Unsupported outside a service manager, or with the switch off | `update.rs::install_needs_a_service_manager_a_target_a_writable_folder_and_the_switch`, `tests/update.rs::install_is_refused_outside_a_service_manager_and_with_the_switch_off`, `config.rs::self_update_is_on_unless_the_operator_turns_it_off` |

## Merge custom providers (v0.1.26)

Spec `docs/specs/provider-merge.md`.

- **List.** `GET /api/admin/providers` entries carry `base_url`: the instance URL for `openai-compat`, `null` for every other kind.
- **Validation.** `POST /api/admin/providers/merge` `{id, display?, sources[], dry_run?}` checks:
  - 400 when there are fewer than 2 sources, a source is unknown or not `openai-compat`, or the sources differ in `base_url` (trailing `/` ignored) or auth kind;
  - 409 `id_conflict` when `id` is a built-in, an instance that is not a source, or a configured or stored prefix alias. `fp` is the built-in alias for `freepi`, so `fp1`…`fp4` need another id, such as `fpall`.
- **The merge.** `Store::merge_providers` does it in one write transaction:
  - the target row takes the first source's settings, with no instance key;
  - each source's instance key becomes an account, sealed as an account secret, labelled with the source's display name, with priorities in source order;
  - existing source accounts move over, renamed if a name collides;
  - `<source>/` is rewritten to `<id>/` in API keys' `allowed_models`, combo steps and auto-profile allow/deny lists;
  - every source that disappears gets a prefix alias to `<id>`, so `fp1/<model>` keeps routing;
  - `provider.<id>.strategy` and `.gates` are copied from the first source;
  - the source rows are deleted.
- **What else moves or changes (review fixes):**
  - Deny entries (`!x`, `-x`) are rewritten too, and matching is case-insensitive, as in `access::matches`. Because a deny on one source now covers every merged key, the answer lists it under `warnings`.
  - Each created or moved account takes its source's egress assignment as an account-level `egress_route` (when it has none), and the source assignment rows are deleted, so traffic keeps its tunnel or proxy.
  - Existing prefix aliases pointing at a source, and model aliases whose target starts with `<source>/`, are retargeted and counted in `rewritten.aliases`.
  - `model_overrides` move to the target; the first source wins a conflict. Static `models` lists are unioned. The target is disabled only if every source was. The sources' profile and avatar settings are deleted.
  - When the target id is one of the sources, its own accounts keep their names.
- **Transaction.** Everything, including the sources, their unsealed keys, their accounts and the id conflicts, is read and checked inside the write transaction. Every source delete and account move must change exactly 1 row, a target row that is not a source is a 409, and a second merge creates no accounts. A failed live reload, rebuild or catalog sync after the commit is logged, and the merge still answers success.
- **Catalog (v0.1.27):** a source other than the target loses its catalog (`models`) and model probe (`probe_reports`) rows inside the same transaction, and so does a custom provider deleted with `DELETE /api/admin/providers/{id}`. Before, both stayed, so the Models page kept a tab per removed provider (owner report 2026-12-10: `fp1 … fp5` after merging them). Migration 0014 deletes the rows already left behind: those whose provider is neither one of the five built-ins nor a stored instance.
- **Unchanged:** request history and model overrides stay as recorded.
- **After commit:** the instances are swapped, the router is rebuilt, the target's catalog is synced, and `provider.merged` is emitted. A dry run (`Store::merge_preview`) writes nothing and returns the same answer.
- **Answer:** `{id, display, base_url, accounts[{label, from}], aliases[{from, to}], rewritten{keys, combos, auto_profiles, aliases}, warnings[]}`. `accounts` lists only accounts created from a source's instance key or moved from a source other than the target. The target's own accounts stay as they are and are not listed. The counts are rows whose stored value actually changes, so a reference that already names the target is neither written nor counted.

| Rule | Test |
|---|---|
| Errors, the dry run, the real merge, rewritten references, old names still routing, a limited key moving to the new id, and each moved key reaching the upstream | `http.rs::merging_custom_providers_keeps_old_names_keys_and_routing` |
| Deny rules rewritten case-insensitively, with a warning | `http.rs::merging_rewrites_deny_entries_case_insensitively_and_warns` |
| A target that is a source keeps its account names | `http.rs::merging_into_a_source_keeps_its_account_names` |
| A target that is a source: only real changes are listed and counted | `http.rs::merging_into_a_source_counts_only_real_changes` |
| A merged or deleted provider leaves no catalog rows | `http.rs::merged_and_deleted_providers_leave_no_catalog_rows` |
| Migration 0014 drops rows of providers that no longer exist, keeps built-ins, instances, overrides and history | `store.rs::migration_0014_drops_catalog_rows_of_providers_that_no_longer_exist` |
| Aliases pointing at a source are retargeted | `http.rs::merging_retargets_aliases_that_point_at_a_source` |
| A second merge creates no duplicates; egress assignments become account routes | `store.rs::merging_providers_migrates_rows_once_and_refuses_a_second_merge` |

## Usage with refused requests (v0.1.26)

A request refused before routing (for example 403 `model_not_allowed` from a key's `allowed_models`) is stored with `provider` NULL. Before v0.1.26, `usage_days_by_provider` read that column into a `String`, so `GET /api/admin/usage` answered 500 (`Invalid column type Null ... name: provider`) and the Usage page did not load. Rows whose provider is NULL or empty are now left out of the per-provider series, since they spent no provider tokens. Every other query over `requests` already coalesced the column. Test `http.rs::usage_skips_requests_without_a_provider` (500 on the old code).

## Admin API changes (v0.1.28)

- **Failed requests keep their failovers.** The `ChatError` from `Router::chat` carries `attempts`, the accounts tried, and the request row stores `attempts − 1`. Before, a request that failed everywhere stored 0, so the Failovers filter in Logs missed exactly those. An error before routing stores 0. Tests `a_failed_request_stores_its_failovers`, `a_failed_request_with_one_attempt_stores_no_failover`.
- **Custom provider auth.** `GET /api/admin/providers` entries of custom providers carry `auth` (`bearer`, `header` or `none`) and, for `header`, the header name as `auth_header`. The secret is never part of it. Test `admin_providers_report_custom_auth_kind_and_header_without_the_secret`.
- **Alias loops.** `POST /api/admin/aliases` refuses an alias to itself and one that closes a circle through stored aliases of the same kind, with 400 `alias_loop`; an open chain is still saved. A model target without a slash counts as `<provider>/<target>`. Test `aliases_refuse_self_and_cycles_but_save_a_chain`.
- **Login providers.** `capabilities.login_providers` leaves out a provider whose sign-in needs a browser on this host when the request cannot open one and the provider has no paste-back flow (Command Code; see `commandcode.md`).
