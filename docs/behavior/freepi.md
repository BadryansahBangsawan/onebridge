# FreePi provider behaviour

Copied from `freepi-bridge` (Rust, `src/bridge.rs`) and the 9router-go FreePi fixtures into `crates/providers/freepi`. Each item names the old source and the test that pins it.

## Headers / identity
- `x-client-version`: process-wide cache, 60 s TTL, single-flight, stale-while-revalidate; a request never waits for `/client-version`. First request uses `0.6.28` and refreshes in the background. `latest` wins over `min`; a failed refresh keeps the last snapshot. Pinned by `chat_flow::client_version_is_stale_while_revalidate_and_single_flight`, `..._falls_back_when_the_endpoint_is_down`, `..._concurrent_requests_share_one_client_version_fetch`, and `..._upgrade_required_refreshes_the_version_and_retries_once`. Old source: `freepi-bridge/src/bridge.rs:24-25, 214-270, 664-666, 956-958`.
- `x-session-id`: one UUID per account, stored in `accounts.meta.session_id`; generated once through `CredentialSink` when missing, then served from memory. Never derived from the client and never random per request. It is generated at login and on first use, and is not rotated by `/session/reset` (reset releases the *other* sessions; a new id would spend one of the four slots). Pinned by `chat_flow::a_missing_session_id_is_generated_once_and_saved`, `request_headers_are_per_account_and_turn_ids_are_per_attempt`, and `capacity_reset::a_reset_on_one_account_never_touches_another`.
- `x-turn-id`: new UUID per upstream attempt. The reactive ad of that attempt reuses the same turn id. Pinned by `ads::ads_required_reports_an_impression_and_retries_once`. Old source: `bridge.rs:664-666, 293-301`.
- `/ads/*` identity: `x-client-os`, `x-client-arch`, `x-client-timezone`, `x-client-locale` from `meta.client.{os,arch,timezone,locale}`, defaulting to `darwin`/`arm64`/config timezone/`en-US`. Pinned in the same ad test. Old source: `bridge.rs:293-301`.

## In-flight gate and session reset
- `FREEPI_MAX_INFLIGHT` (provider config, per-account `meta.max_inflight` override) is one semaphore per account; a request that cannot get a permit within `queue_wait` returns `Kind::RateLimit`, code `queue_wait`, `Retry-After` 5 s. Pinned by `chat_flow::a_busy_account_answers_429_after_the_queue_wait`. Old source: `bridge.rs:646-660`; old test `:1118`.
- `409 concurrent_session` calls `POST /session/reset` with that account's JWT, then retries once. Resets are single-flight and coalesced for 5 s, so two concurrent 409s share one POST. Pinned by `capacity_reset::concurrent_session_is_reset_once_and_retried` and `parallel_concurrent_session_errors_share_one_reset`. Old source: `bridge.rs:380-390, 695-703`; old test `:1326`.
- A failed reset returns the original mapped error instead of retrying. Old source: `bridge.rs:695-703`.

## Ads
- Triggers: `403 ads_required` and `409 model_at_capacity`, only when auto-ad is effective on (`FreepiConfig::auto_ad` **and** `meta.auto_ad`, default on). Pinned by `ads::auto_ad_off_leaves_ads_required_to_the_router`.
- Throttle: 10 s per account, per successful impression. A throttled or in-flight report is skipped, but the completion is still retried once. `last_ad_reported_at` is updated in memory and saved through `CredentialSink` only when `POST /ads/impression` returns 2xx. Pinned by `ads::a_successful_impression_is_throttled_for_ten_seconds` and `last_ad_reported_at_is_only_written_on_2xx`. Old source: `bridge.rs:333-337, 303-350`.
- Flow: `GET /ads/next?slot=banner` with `x-ad-trigger: user_message`, optional `x-ad-context`; follow the Gravity `imp_url`; then `POST /ads/impression` `{ad_id, click_token, imp_fired}`. `204` means no ad (not an error) and nothing is posted. `imp_fired` is true only for `source == "gravity"` with an `imp_url`, matching the old bridge. Old source: `bridge.rs:293-360`; fixtures from 9router `testdata/freepi/ads.json`.
- `x-ad-context`: base64url (no padding) of `{"user": ..., "assistant": ...}` taken from the last user and assistant text messages, each clipped to 1,000 chars, encoded payload at most 4 KiB (halving loop). `meta.ad_context = "none"` omits the header. Pinned by unit tests in `ads.rs` and `ads::ad_context_can_be_turned_off_per_account`. Old source: `bridge.rs:125-165`.
- Single-flight without a lock across await: a per-account `inflight` flag; parallel 403s report one ad. Pinned by `ads::two_parallel_errors_report_one_ad`.
- SSRF: `imp_url` is fetched only for `http(s)` hosts in `FreepiConfig::pixel_hosts` (default `trygravity.ai`, `trygravity.com`); test adds `127.0.0.1` so the pixel is recorded by a fake upstream. Source for the host allowlist: 9router `testdata/freepi/ads.json` `_imp_url_allowlist`.

## Capacity fallback
- `409 model_at_capacity`: report an ad when auto-ad is effective, retry the same model once, then switch to the catalog `default_model` only when `ChatRequest::allow_model_fallback` is true and the requested model differs from it. Otherwise return `Kind::Capacity`. Pinned by `capacity_reset::capacity_falls_back_to_the_default_model`, `capacity_never_switches_when_the_router_has_a_next_step`, `capacity_reports_an_ad_before_switching_models`, and `a_model_that_is_already_the_default_is_not_switched`. Old source: `bridge.rs:703-735`; old tests `:1400-1461`.
- `ChatEvent::Start { served_model }` reports the model actually served (the default after a switch), so the router can cooldown `sub:<model>`. Old source: `with_response_model` `bridge.rs:168-180`.

## Errors
- Branch on the structured `code` (top-level or inside `error`), never on message text. Reset precedence: `clears_at`, `refill_at`, `retry_after_seconds`, `retry-after-ms`, `Retry-After`. Pinned by unit tests in `error.rs` and `chat_flow::structured_errors_map_to_router_kinds`.
- Kinds: hourly/rolling/`rate_limit_exceeded` → RateLimit (until reset); `daily_cap` and the four proxy daily codes (`creditlimitexceeded`, `insufficient_quota`, `billing_error`, `budgetlimiterror`, `gousagelimiterror`) → Quota (until 00:00 UTC when no reset); credit codes → Quota (`refill_at` or 24 h); `401`/`expired`/`expired_token`/`consent_required` → Auth; `account_review` → Banned; `ip_blocked`/`region_unavailable`/`global_cap`/`queue_wait` → RateLimit with reset, code preserved for egress/provider scoping; `429 concurrent` → RateLimit 5 s; `ads_required` unhandled → RateLimit 5 min; `concurrent_session` → RateLimit, no default retry (router ladder); `model_at_capacity` → Capacity; client codes (`context_ceiling`, `image_input_not_allowed`, `payload_too_large`, `bad_request`, `not_found`) → BadRequest. The daily-code list is from 9router `testdata/freepi/error-429-taxonomy.json`; the table itself is PRD §5.6.1.
- `426 upgrade_required`: drop the cached version, force one fetch, retry once; a failed/same fetch returns `Kind::Upstream`. Pinned by `upgrade_required_refreshes_the_version_and_retries_once`.
- Transport and malformed bodies → Upstream; bodies are read with a 64 KiB error cap / 16 MiB chat cap.

## SSE and JSON
- OpenAI-shaped SSE is parsed only enough to emit `ChatEvent`s (content, `reasoning_content`/`reasoning`, tool-call deltas, finish reason, usage). `Start` is emitted before the first chunk; `Usage` is emitted at most once, just before `Done`; a stream that ends without `[DONE]` still gets `Done`. Pinned by the contract and `chat_flow::non_stream_json_answers_become_events`.
- The client-visible model-name rewrite (PRD: "write the requested model back in JSON and SSE chunks") is represented at this seam by `Start.served_model`; `ChatEvent` chunks carry no model. The `/v1` serializer must write the requested model into its response. This is an interface note for the server lead.

## Login (Sign in with GitHub)
- `POST /auth/connect/start` body `{"consent_version":"4"}`; accepts `poll_secret` (aliases `secret`, `poll_token`), `session_id` (required), `confirm_code` (aliases `user_code`, `code`), `connect_url` (aliases `url`, `verification_uri_complete`), `expires_in` (default and cap 30 min). `poll_secret` stays in memory; `LoginAttempt` exposes only id, `LoginFlow::Url { connect_url, code }`, and expiry. Non-HTTPS URLs are refused. Pinned by `login::connect_start_returns_the_url_flow_and_rejects_a_second_attempt` and `a_non_https_connect_url_never_reaches_the_dashboard`.
- One attempt at a time: a second `start` returns `Kind::BadRequest`, code `login_in_progress`, status 409; a Done attempt releases the slot. Pinned by the first login test and `poll_pending_then_done_and_new_login_after_success`.
- `POST /auth/connect/poll` `{"poll_secret":...,"session_id":...}` (live check 2026-12-07: the secret alone answers `400 bad_request "invalid body"`, which failed every sign-in before v0.1.4): `{"token":...}` → Done; `200` with no token (`{"status":"pending"}`, `{}`) → Pending; `403`/`consent_required` → Failed; `404/410` → Failed (expired); `429`/5xx/transport → Pending. `cancel` removes the attempt; a later poll is `Failed` code `unknown_attempt`. Pinned by `login::*`.
- Fallback `POST /auth/github/device` → `LoginFlow::DeviceCode`; the first poll records `POST /auth/consent` (consent_version) then polls `POST /auth/token`; 15 min cap. Pinned by `device_flow_is_the_fallback_when_connect_start_fails`. Shape from 9router `testdata/freepi/auth-github-device.json`, `auth-token-*.json`, `consent.json`.
- Identity: JWT payload `sub` without verification (PRD §5), fallback `/me` fields; `exp` becomes `meta.token_expires_at`; `meta` also gets a fresh `session_id`, `consent_version`, `auto_ad: true`, `ad_context: "user_message"`, and best-effort `/me/stats` `tier`/`lane`/`refill_at`/credit fields. Pinned by `poll_pending_then_done_and_new_login_after_success`.
- `verify` (bbserver import) calls `GET /me` with the token; 2xx + `ok != false` passes, 401/403 → Auth. Pinned by `verify_accepts_a_live_token_and_rejects_a_dead_one`.

## Catalog and quota
- `models()` reads `/client-version` `models[]` (`id`, `name`, `context_window`/`context`/`limits.context_window`), maps `tools`/`vision`/`reasoning` and keeps `free_unlimited`/`requires_credits` in `caps.flags`. Credit-only models are filtered out unless `meta.credit_credits`/`remaining_credits_today`/`credits` is explicitly positive. Pinned by `credit_only_models_are_only_offered_to_accounts_with_credits`. Fixture: 9router `testdata/freepi/client-version.json`; per-model flags are the PRD §5.6.2 catalog flags (inferred on the wire).
- `quota()` reads `GET /me/stats`: `day` from `spent_usd_today`/`cap_usd_today` with reset at the next UTC midnight, `credits` from `remaining_credits_today`/`allowance_credits` (or `credit_credits`) with `refill_at`. Pinned by `chat_flow::quota_reads_me_stats`.

## Not done in this crate yet

- `connect/start` and `connect/poll` were checked live for start + poll (2026-12-07); a full login with a real GitHub account has not been completed yet.
- `x-session-id` is not rotated by `/session/reset`, matching the old bridge and 9router: reset releases the other sessions, and a new id would spend one of the four slots.

Not tested against the live upstream; every test is fixture-driven on a loopback `FakeUpstream`.

The router also enforces the credit rules (`docs/behavior/router.md`, FreePi credits row): the provider's catalog filter is not the only enforcement point.

## Review fixes (2026-12-07)

- `clears_at`, `refill_at` and `retry_after_seconds` are also read inside `{"error":{...}}` (`error::tests::reset_time_inside_the_error_object_is_read`).
- An invalid account `proxy_url` is `Kind::Upstream` + `bad_proxy` (`chat_flow::an_invalid_account_proxy_is_an_upstream_error`).

## Scheduled ads and token check (2026-12-07)
- Scheduled ad job: `Provider::scheduled_account_task`, run by `FreepiAdJob` every 10 min with jitter for accounts with `auto_ad` used in the last 30 min, through the same throttled `report_ad`; writes `freepi.ad_reported`. `auto_ad` can be set per account (`PATCH /api/admin/accounts/{id}`) and per provider, live.
- `check_credential` calls `GET /me` with the token (same helper as `verify`): 2xx with `ok != false` passes; 401/403 or `{"ok":false}` is rejected before an account is saved.

## Parity pass (2026-12-08, v0.1.8)

- SSE and JSON parsing: empty keepalive bodies, tool calls and reasoning aliases no longer fail as malformed.
- Error codes match case-insensitively; `Retry-After` accepts fractions; reset times parse in more formats.
- Ads: the account's own session id is used for the lookup, a cancelled request no longer leaves the single-flight stuck, and the impression pixel is only counted when it fired. The whole report (`/ads/next`, pixel, impression) and the requests waiting on it give up after three per-call budgets (the smaller of the 5 s ad timeout and the header timeout), so a stalled ad body cannot hold the account (`tests/ads.rs::a_stalled_ad_body_does_not_hang_the_request`).
- `model_at_capacity` with a cold version cache fetches `default_model` before falling back; `upgrade_required` is not retried when the refreshed client version did not change; the catalog skips malformed rows.
- Quota sync writes credit metadata back when it changed; login polling survives non-JSON transient answers, 202 and `authorization_pending`, and concurrent login starts share one upstream start.
- The router enforces the account-limit scopes (`router.md`, "Provider hooks and FreePi limit scopes").

## Latency and stability pass (round 5, 2026-12-08, v0.1.10)

- Hot path: a warm chat is one blocking upstream request (`POST /v1/chat/completions`); the ad flow adds 4 and a session reset 2, both off the normal 200 path. The request is serialised once per attempt. Measured crate overhead is about 3.5 ms; live TTFT (2.5–4.4 s p50 at baseline) is upstream model time. Tests `tests/latency.rs` (`a_warm_chat_makes_exactly_one_upstream_request` asserts every recorded path, not only chat paths).
- The `x-session-id` cold lookup and save are serialised per account, so a slow credential write for one account cannot delay another account's chat. Test `tests/latency.rs::a_cold_session_save_never_blocks_another_account`.
- Stage timings are debug-only (`RUST_LOG=ob_freepi=debug`): `session_us, client_us, gate_us, retry_us, encode_us, headers_us, to_first_byte_us, total_us, calls, pixel_ok, reported`. Nothing is logged at info.
- Cross-account conversation refusal (live bug on v0.1.9): FreePi answers HTTP 200 with the assistant text "This conversation belongs to another Freepi account. Sharing or rotating accounts isn't allowed; use one account per person." when one conversation moves between accounts. The text is detected before the commit point (held in a stream guard, or in a JSON body) and becomes `Kind::Conversation` / `conversation_foreign`; it is never forwarded and never cools the account. The router pins each FreePi conversation to its account (`docs/behavior/router.md`, round 5). Held guard text is released before any reasoning or tool-call event, so event order is kept. Tests `chat_flow::a_cross_account_refusal_in_a_stream_is_a_conversation_error`, `..._in_a_json_body_...`, `::held_refusal_prefix_text_is_flushed_before_a_reasoning_delta`, `::held_refusal_prefix_text_is_flushed_before_a_tool_call`.
- Buffered reads (error bodies, JSON answers, the client-version check) are bounded by the idle timeout as well as the byte cap, so a stalled body cannot hold the account's permits. Test `chat_flow::a_stalled_error_body_idles_out_instead_of_holding_the_account`.
