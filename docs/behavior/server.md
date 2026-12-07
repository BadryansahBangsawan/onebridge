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
| `conversation_key` = `user` field, otherwise first user message hash, then the router's 30 min affinity applies | router contract | exercised through selection; no dedicated assert |
| Aliases, combos and gone models are pushed into the router (`set_aliases` with model aliases expanded to `provider/model`, `set_combos`, `set_gone_models`); `/v1` and admin `test_model` call `Router::resolve` only (the old server-side alias pass is removed) | PRD §6.1, router API | `combos_and_aliases_round_trip_through_the_admin_api`, `provider_route_keeps_bare_ids_and_models_are_canonical` |
| Every request writes one `requests` row through the non-blocking writer: requested model, served model, provider, account, status, TTFT, duration, four token counts, failovers = attempts − 1 | PRD §5.8 step 10 | `stream_and_non_stream_answers`, `failover_before_commit_then_post_commit_error` |
| Router `account.status` events are persisted to `accounts` (`status`/`status_reason`) and republished as both the M0 `event` envelope and the contract-named `account.status`; a derived `provider.health` is emitted too | admin contract | `auth_failure_persists_the_account_status`, unit `account_status_events_publish_the_contract_payload` |
| Admin provider object: health = down (disabled/all inactive), idle (no accounts), limited (any cooling/exhausted/degraded), else healthy; endpoint `/p/<id>/v1`; removable only for instances | admin contract | `admin_provider_crud_serves_an_instance_without_restart` |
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

- Provider settings that configure a provider crate (for example FreePi `auto_ad`) are read when the provider is built; changing them from the dashboard needs a restart. Gates, strategy (`rotate`, `lru`, `priority`, `fill-first`, `sticky`), mode and enabled are live.
- An API key with several non-`pool` scopes is denied (`scope_denied`), because the router filter is single-valued.
- `cooldown_until_ms` is not in account JSON yet: router cooldowns live in memory.
- Model `status` is `ok`/`down` only.
- Client disconnect (499 `client_disconnected`) is covered by the stream's drop path, not by its own test.
- The dashboard FreePi session reset goes through a server-side hook in `onebridge` and does not share the provider's 5 s reset coalescing.
- For a combo, the combo or auto system prompt is applied once before routing; a step's own model prompt is not re-applied after a failover (PRD §5.16 asks for per attempt).
- `events_days` retention is stored, but no job prunes events yet.
- Free-lane `probe_reports` are saved but not loaded back into the provider's hidden set after a restart.
- Usage days are UTC, not `ONEBRIDGE_TZ`.
- Egress proxy URLs in settings are stored as plain JSON.

## M4 additions (media, Responses, popup login, forecasts, MCP hooks)

- **Reserved instance ids** (`surface::add_provider`): the built-in provider ids this build ships (`gemini`, `freecode`, `freepi`, `free`, `commandcode`, `antigravity`), every `RouterConfig.prefixes` key (`gsb`, `fpi`, `fp`, `ofm`, `cmc`, `ag`, `agcpy`) and every stored `prefix` alias are refused with `400 id_reserved`, message naming the clash. Test above.
- **Shared account**: a provider with `shared_account()` counts as 1 total / 1 ready; `provider.health` is `healthy`, never `idle`. `EventBus` marks shared providers so `account.status` → `provider.health` agrees. Tests above.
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
- `target_peer` on `POST /api/admin/login/start` and `POST /api/admin/accounts/import` (PRD §5.6.3) are not implemented: a Mac login cannot be forwarded to bbserver. Add bbserver accounts on the bbserver dashboard (FreePi sign-in, Gemini cookie paste, Command Code key) or through `POST /api/admin/peers/{id}/accounts`.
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
- `bench.hour` is UTC. A manual `POST /api/admin/bench/run` is not capped by the nightly budget.
- Bench traffic writes no `requests` rows, so it does not move the 24 h success/TTFT stats.
- The peer SSE proxy has the 2 s connect limit but no total limit; peer SSE forwarding has no test.

## Live-test fixes (2026-12-07)

- `requests.routed_model` (migration `0007_routed_model`) stores the catalog id the router chose. Per-model stats key on it; rows written before it fall back to the client id without its `<provider>/` prefix. Failed requests that never routed keep the client id. Test: `ob-store tests/store.rs::request_stats_use_the_routed_catalog_id`.
- The auto-profile candidate list uses `ob_router::auto_score`, so the dashboard shows the order the router routes by.
- MCP `status` lists every configured provider, including one whose only account is a shared account.
