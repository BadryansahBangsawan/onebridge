# Antigravity provider behaviour (`ob-antigravity`)

Direct Cloud Code path copied from 9router-go into `crates/providers/antigravity`, with the agyp safety rules (PRD §5.6.1, §13 decision 15). Each row names the 9router-go source and the test that pins it.

| Quirk implemented | Source (9router-go) | Test |
|---|---|---|
| Envelope `{project,model,userAgent:"antigravity",requestId,request}`, `requestType` omitted; chat on `daily-cloudcode-pa/v1internal:streamGenerateContent?alt=sse`, also for non-stream clients since v0.1.23 (the server collects the stream) | `internal/translator/antigravity.go:94-107`, `internal/proxy/gemini.go:96-127` | `identity_headers_and_envelope`, `a_non_stream_client_uses_stream_generate_content` |
| `requestId` = `agent/<conversation uuid>/<ms>/<trajectory uuid>/<step>`; step = `max(contents*2-1,1)`; UUIDs sha256-seeded | `antigravity_request.go:72-80,18-28` | `identity_headers_and_envelope` |
| Deterministic numeric `sessionId`: integral id unchanged, else `-<sha256[0..8]&0x7fff…>`, blank omitted | `antigravity_request.go:50-70` | `identity_headers_and_envelope` |
| Antigravity identity prepended to `systemInstruction` unless already present | `antigravity_request.go:…ensureAntigravityIdentity` | `identity_headers_and_envelope` |
| `maxOutputTokens` capped 65 536 (Hydrogen 256 000); thinking budget gets +8 192 headroom; blacklisted root thinking fields removed | `antigravity.go:10-18,145-200` | `identity_headers_and_envelope` |
| Client tool names suffixed `_ide` (21 native names untouched) and restored in the answer; `tool_choice` none/required/auto → NONE/ANY/VALIDATED; schema drops `$schema`/`additionalProperties`/`strict`/`nullable` | `antigravity.go:120-190`, `gemini_request.go` tools block | `tool_names_are_cloaked_and_restored` |
| Thought parts → `Reasoning`, text → `Delta`, `functionCall` → `ToolCall`, `usageMetadata` once, `finishReason` mapping | `translator/gemini_response.go:143-260` | `reasoning_usage_and_finish_reason` |
| Any `429` (bare or with a quota marker) fails the attempt with its reset and is never resent; the router cools the account. 9router's fold-and-resend of a bare `429` was removed in round 6 (ban-risk pass) | `proxy/gemini.go:178-205` (not ported) | `bare_429_is_not_resent` |
| `400` thought-signature error retried once with the known-valid default signature, then stripped | `proxy/gemini.go:214-300` | `thought_signature_retry_replaces_then_succeeds` |
| Reactive `401` refresh once (single-flight per account), proactive 10 min before expiry; rotated pair saved via `CredentialSink`; `invalid_grant`/`refresh_token_reused` → `Kind::Auth` | PRD §5.10, §5.7 | `expired_token_refreshes_and_is_saved` |
| Onboarding `loadCodeAssist` → `onboardUser` (max 2), prod host, `lcaMetadata {ideType:9, platform, pluginType:2}`; empty answer cached 10 min | `handlers/chat/antigravity_project.go:180-330` | `onboarding_provisions_project_and_caches_an_empty_answer` |
| Catalog from `fetchAvailableModels`, blocklist of non-chat/retired ids, 404 blocks that model on that account for 6 h; quota from `remainingFraction`/`resetTime` (missing fraction + future reset = 0), weekly `retrieveUserQuotaSummary` fallback | `providers/antigravity_models.go`, `antigravity_quota_refresh.go:60-130`, `antigravity_quota_weekly.go:144-345` | `catalog_filters_non_chat_models`, `quota_uses_model_fractions_then_weekly_fallback` |
| Headers: `Authorization: Bearer`, CLI UA `antigravity/cli/<v> (aidev_client; os_type=X; arch=Y; cl=…; auth_method=consumer)`, `X-Client-Name: antigravity`, `X-Client-Version`; UA OS and `lcaMetadata.platform` derive from one pair | `providers/client_identity.go:40-50`, `proxy/gemini.go:135-150` | `identity_headers_and_envelope` |
| Errors: `TOS_VIOLATION` (or ban sentence, or `cloudcode-pa` + `PERMISSION_DENIED`) → `Kind::Banned` permanent; appeal URL allowlisted (`forms.gle`, `accounts.google.com`, `docs.google.com/forms`) and never put in the error/log; `VALIDATION_REQUIRED` → `Kind::Auth`; both trip the lane breaker (see Round 6); quota 429 with `Retry-After`/`retryDelay` reset; bare 429 → `RateLimit`; transport → `Kind::Upstream` 502, no fallback to direct | `providers/antigravity_ban.go`, `antigravity_quota.go` | `quota_error_carries_reset_and_validation_requires_login`, `contract_stream_error_and_cancel`, `error::tests` |
| Egress mandatory: provider egress or account `proxy_url`; `direct` only with `allow_direct`; an invalid proxy fails the request, never falls back | PRD §5.6.1 safeguard 5 | `egress_is_mandatory` |
| Login with Google: consent URL (`access_type=offline`, `prompt=consent`, CLI scopes), Chrome `--guest`, loopback `/callback`, state check, code exchange, email from `id_token`; `verify` runs onboarding + catalog from the target egress | `handlers/oauth/antigravity.go:31-46,80-120`, PRD §5.6.3 | `login_exchanges_code_and_reads_email` |
| Leased account (`linked_to_agy` or a saved agyp profile) is never used, refreshed or polled; the lease is checked right before every RPC and follows agyp's profile index at run time | PRD §5.7 | `leased_account_is_not_used`, `a_lease_taken_mid_poll_stops_before_the_next_rpc`, `serve::tests::a_profile_saved_after_start_leases_its_account_at_once` |
| Stream drop cancels the upstream request | PRD §5.5 | `contract_stream_error_and_cancel` |

## Configuration

- `ONEBRIDGE_EGRESS_ANTIGRAVITY`: provider egress (residential proxy); an account's `proxy_url` wins. `direct` only with `allow_direct`: on the Mac, or where `ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT=true` (2026-12-10).
- On macOS the provider is always built, with `direct` egress unless `ONEBRIDGE_EGRESS_ANTIGRAVITY` is set, so Login with Google works while the lane is off; it serves requests only after it is enabled. On Linux (bbserver) it is built only when listed in `ONEBRIDGE_PROVIDERS` or given `ONEBRIDGE_EGRESS_ANTIGRAVITY` (test `serve::tests::antigravity_login_exists_on_the_mac_even_when_the_lane_is_off`).
- `ONEBRIDGE_ANTIGRAVITY_OAUTH_CLIENT_SECRET`: the Antigravity CLI's OAuth client secret. It is not in the repository (secret scanners and push protection flag it); without it login and refresh fail with `oauth_client_secret_missing` before any network call. The client id defaults to the public CLI id (`ONEBRIDGE_ANTIGRAVITY_OAUTH_CLIENT_ID` overrides it).
- `ONEBRIDGE_ANTIGRAVITY_VERSION` and the `cl`/platform values are configuration, not code.

## Not in this crate

- Gates (1 parallel, queue 4, 60 s wait, 1.5 s min interval, 20 RPM) and the quota refresh cadence are the router's. Since round 6 the server polls quota only for an Antigravity account the router used in the last 30 min, and the catalog sync asks one account, not each (`ob-server` `surface.rs`, test `http::antigravity_polls_only_recently_used_accounts_and_one_catalog_account`).
- Competitive-prompt rewriting, decoy tools, image models and media lanes from 9router-go were not ported.
- The login loopback listener and browser launch are not integration-tested; no live Antigravity call was made (needs a spare account over residential egress, M4 live check).

## Review fixes (2026-12-07)

- Errors row: `TOS_VIOLATION` keeps `Kind::Banned`; when Google ships an allowlisted appeal link the code is `TOS_VIOLATION::[verification-url]` and the message carries the same marker, so the persisted status reason, dashboard and Telegram notice show that an appeal exists. The single-use URL/token is never in `code`, `message` or a log line. `extract_appeal_url` remains the allowlisted extractor for an owner-only channel.
- Refresh row: the refreshed credential is cached per account in memory under the single-flight lock; concurrent requests holding the same stale snapshot share one POST. Forced refresh on 401 skips the cache. `chat/models/quota` refresh before `project()` so `loadCodeAssist`/`onboardUser` use the new token.
- Egress row: invalid provider/account proxy URL → `Kind::Upstream`, code `egress_invalid` (failover-eligible), never a 400.
- Stream row: an in-stream `{"error":…}` frame terminates the stream immediately; later frames in the same chunk and trailing keepalives are not processed.

Open: the raw appeal link has no owner-only channel yet (`ChatError` has no field for it); the owner sees the redacted marker.

## Parity pass (2026-12-08, v0.1.8)

- Request translation: empty contents, identity de-duplication, schema `type` keys, `tool_choice`, stop sequences and thinking budget, `json_schema` unwrap, `reasoning_effort: none` (no `thinkingConfig`), model tier and `(suffix)` resolution.
- Non-stream SAFETY/PROHIBITED candidates finish normally instead of a 502; no `Done` follows an error frame at stream EOF.
- ToS bans and validation errors are classified on every RPC (catalog, weekly quota, onboarding); appeal URLs stay allow-listed and redacted.
- A reactive 401 refresh is single-flight per account; the onboarded project is persisted through `CredentialSink`; a weekly bucket without `remainingFraction` but with a future reset is 0% (proto3 drops zeros); quota refresh is throttled; internal models are filtered from the catalog.
- Login checks the OAuth client secret before it opens a listener or a browser, and a finished attempt no longer blocks the next one with 409. Still no live login in tests.

## Linux host (checked 2026-12-08)

- The provider itself reads no Keychain, agy profile or local file; the agy vault lease is macOS-only (`serve.rs` passes no vault off the Mac) and on a Linux host without `browser_login` Login with Google runs as the paste-back flow below (before 2026-12-09 it was refused there). The default identity is `linux`/`amd64` (platform 3).
- To run it on bbserver it needs, in the same restart: `ONEBRIDGE_ANTIGRAVITY_OAUTH_CLIENT_SECRET`, an `ONEBRIDGE_EGRESS_ANTIGRAVITY` (a residential proxy, or `direct` together with `ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT=true` since 2026-12-10; without egress the daemon refuses to start, `egress_required`), and `antigravity` in `ONEBRIDGE_PROVIDERS`; accounts come by paste or peer, never `onebridge import --from agy` (that reads the Mac's profiles).
- Owner decision 2026-12-08: Antigravity runs on the Mac (home egress, local agy profiles); the Mac LaunchAgent carries `ONEBRIDGE_ANTIGRAVITY_OAUTH_CLIENT_SECRET`.
- Owner decision 2026-12-09: Antigravity also runs on bbserver, for 2 accounts added from the dashboard at onebridge.badry.engineer, with the home IP as egress (setup in the next section).

## Sign in from another browser (2026-12-09)

- A host without a display (no `browser_login`, such as bbserver) no longer refuses Login with Google for Antigravity. `Loginer::signs_in_remotely` is true for this provider, so `POST /api/admin/login/start` calls `start_remote` and answers `flow: "redirect"` with `auth_url`: the same consent URL, with `redirect_uri` `http://127.0.0.1:<random port 49152-65535>/callback` and a fresh `state`. The attempt lives 5 min (`LOGIN_TTL`).
- The operator opens the link in any browser and signs in. Google then sends that browser to the loopback address, which does not load. The operator copies that address from the address bar and pastes it into the dashboard, which sends it to `POST /api/admin/login/{id}/complete` `{redirect_url}`. The bare query string (`code=…&state=…`) is accepted too.
- `complete` checks that the attempt is still pending and that `state` matches, then exchanges the code through the provider egress (or the `proxy_url` given at start). The attempt finishes through the usual poll, so verify and save stay on one path. Errors: `login_paste_invalid` (not a callback address or no code), `login_state_mismatch`, `login_in_progress` (a paste is already being exchanged; the same code is never spent twice), `login_finished`, `login_not_found` / `404 not_found` (unknown or expired attempt), `login_timeout`; a Google `error=` parameter fails the attempt. Server-side, an empty `redirect_url` is `400 invalid_request` and a finished attempt is `409 login_finished`.
- CLI: `onebridge login antigravity` on such a host prints the link and reads the pasted address from stdin.
- Tests: `antigravity.rs::remote_login_completes_from_the_pasted_redirect_address`, `http.rs::a_headless_host_signs_in_from_any_browser_with_a_pasted_address`, web `AddAccountDialog.test.tsx`.

**bbserver setup (2026-12-09, outside git).**
- Egress through the home IP: the Mac LaunchAgent `engineer.badry.agy-egress-tunnel` keeps `ssh -N -R 127.0.0.1:20181 bbserver` open. That is a SOCKS proxy on bbserver's loopback whose traffic leaves through the Mac. The exit IP was checked to be the Mac's IP. Log: `~/.onebridge/logs/agy-egress-tunnel.log` on the Mac.
  - Round 8 (2026-12-09): the tunnel had restarted 77 times in 15 h. 61 of the failures were `remote port forwarding failed for listen port 20181`: a dropped connection kept its sshd session, and the port, on bbserver for up to 6 min (sshd `ClientAliveInterval 120` × 3), so every new tunnel was refused until it timed out. The LaunchAgent now runs `~/apps/onebridge/agy-egress-tunnel.sh` (not in git): it first kills whatever sshd session still holds 20181 on bbserver (launchd starts it only when the old tunnel is gone, so that session is stale), then runs the same `ssh -R` with `ServerAliveInterval 10`, `ServerAliveCountMax 3`, `ExitOnForwardFailure=yes`; `ThrottleInterval` is 5 s. Checked by holding the port with a second tunnel and reloading the agent: the stale session was closed and the new tunnel carried traffic. The Mac must stay on and online for this lane to work.
- 2026-12-10 (v0.1.21): the LaunchAgent and its script are retired (moved to the Trash). OneBridge on the Mac supervises the same forward as tunnel `share-20181` (Settings → Network → Device tunnel), and clears a stale sshd listener on 20181 before each connect. After the switch, `env:antigravity` on bbserver tested `ok` with the Mac's exit IP.
- 2026-12-10 (v0.1.22, ADR 0008): the Mac instance is disabled, and `share-20181` went with it. The LaunchAgent is back, now in git as `deploy/engineer.badry.agy-egress-tunnel.plist`: before each connect it kills an sshd that still holds 20181 on bbserver, then runs the same `ssh -N -R 127.0.0.1:20181 bbserver` (`ServerAliveInterval 10`, `ServerAliveCountMax 3`, `ExitOnForwardFailure=yes`, `ThrottleInterval` 5 s). Log: `~/Library/Logs/agy-egress-tunnel.log`. Checked: `env:antigravity` tested `ok` with the home exit IP, and `antigravity/gemini-4-hydrogen-high` answered 200 through `onebridge.badry.engineer`.
- `~/apps/onebridge/onebridge.env` on bbserver: `antigravity` added to `ONEBRIDGE_PROVIDERS`, `ONEBRIDGE_EGRESS_ANTIGRAVITY=socks5h://127.0.0.1:20181`, and `ONEBRIDGE_ANTIGRAVITY_OAUTH_CLIENT_SECRET` copied from the Mac LaunchAgent. Backup `onebridge.env.bak-20261209-agy`.
- When the Mac sleeps or the tunnel drops, Antigravity requests on bbserver fail on egress; they never go out directly.
- Do not use the same Google account in the agy CLI and in OneBridge at once.

## Latency and stability pass (round 5, 2026-12-08, v0.1.10)

- Project onboarding (`loadCodeAssist`/`onboardUser`) runs once per account at a time, and the onboarded `project_id` survives a token refresh. The 10-minute empty-answer cache is unchanged. Test `concurrent_cold_requests_share_one_onboarding_and_preserve_project_across_refresh`.
- Token rotation is tracked across several hops, and an empty `access_token` never matches an earlier snapshot, so a revoked refresh token is not replayed and a new login does not reuse the previous account's token. Tests `multi_hop_rotation_does_not_replay_revoked_refresh_token_for_stale_snapshot`, `relogin_with_empty_access_token_does_not_reuse_previous_account_token`.
- `meta.linked_to_agy` refuses chat, models, quota and rotate even without the external lease, and the lease is checked again after waiting for the refresh or project lock and before every resend. Tests `linked_to_agy_meta_is_refused_even_without_external_lease`, `dynamic_lease_acquired_while_waiting_for_refresh_lock_blocks_refresh`.
- `models()` and login verify skip the weekly `retrieveUserQuotaSummary` call; only `quota()` uses it, and `models()` warms the quota cache when the catalog carries quota info. A cached 0 % bucket expires at its reset time. Quota buckets accept `remaining_fraction`/`reset_time` as well as the camelCase names; RFC 3339 times are validated, with fractional milliseconds. Tests `models_skips_weekly_quota_rpc_and_warms_quota_cache`, `quota_cache_expires_immediately_when_zero_bucket_reset_passes`, `time::tests::rfc3339_ms_validates_ranges_and_parses_milliseconds`.
- Errors: a 429 carrying `quotaResetDelay`, `quotaResetTimeStamp` or "quota will reset after" is `Kind::Quota` and skips the bare-429 instruction-fold retry; durations accept days; a message containing `validation_required` is `Auth` even with a `cloudcode-pa` domain; a wrapped non-stream error is classified from the inner error. Duplicate clean tool-call ids get a suffix, and non-object tool arguments are sent as `{}`. Tests `quota_429_with_reset_metadata_skips_fold_retry_and_maps_to_quota`, `wrapped_non_stream_error_preserves_structured_classification`, `duplicate_clean_tool_call_ids_and_non_object_args_translate_correctly`, `error::tests::validation_required_in_message_with_cloudcode_domain_is_auth_not_banned`, `error::tests::retry_delay_parses_days_unit`.
- Not checked live (the Mac had no Antigravity account): real Google 429 bodies for the new markers, and that Gemini accepts `{}` for non-object tool arguments.

## Round 6: ban-risk pass (2026-12-08, v0.1.14)

- **Bare 429 is never resent.** Any 429 fails the attempt and carries its `Retry-After`/`retryDelay`/reset; the router cools the account. Nothing showed that a bare `RESOURCE_EXHAUSTED` is about request shape rather than rate, and resending the same prompt in a new shape right after a 429 is the quota-evasion pattern. Test `bare_429_is_not_resent` (replaces `bare_429_retries_with_system_instruction_folded`).
- **Lane breaker.** The first `Kind::Banned` (`TOS_VIOLATION`) or `VALIDATION_REQUIRED` on any RPC of any account (chat, an in-stream error frame, models, quota, onboarding, rotate, login verify) pauses the whole lane. Every later call on every account is refused locally with `Kind::Capacity`/`lane_paused` before any network I/O; that also stops health-sweep traffic and quota polls. The router ends the request at the ban signal and tries no sibling (`ob-router` `stops_lane`). The binary's `StoreLaneSwitch` writes `provider.antigravity.enabled = false` and the record `antigravity.lane_pause` (`{account_id, code, at_ms}`), and emits `provider.lane_paused` (Telegram, once per hour, key `lane:paused:antigravity`). A restart keeps the lane paused. Only the owner turning the lane back on (dashboard provider toggle) resumes it; the next call clears the record. The banned account stays quarantined. Tests `a_ban_signal_pauses_the_whole_lane_until_the_owner_resumes`, `an_in_stream_ban_frame_pauses_the_lane`, `a_persisted_pause_survives_a_restart`, `sticky::an_antigravity_ban_signal_never_moves_to_a_sibling`, `notify::tests::an_antigravity_lane_pause_alerts_once`, `serve::tests::an_antigravity_lane_pause_is_persisted_announced_and_resumed_only_by_the_owner`.
- **Lease.** A gate (breaker, then lease) runs right before every upstream RPC, including `fetchAvailableModels`, the thought-signature resend and each `onboardUser` step. The agy lease is rebuilt when agyp's `profiles.json` changes and at least every 5 s, so a profile saved after start is leased without a restart. Tests `a_lease_taken_mid_poll_stops_before_the_next_rpc`, `serve::tests::a_profile_saved_after_start_leases_its_account_at_once`.
- **Fewer calls.** The quota cache lasts 5 min, not 30 s (`config::tests::quota_is_fetched_at_most_every_five_minutes`); idle accounts are not polled and the catalog comes from one account (see "Not in this crate"); the model health sweep sends no prompts on this lane (`docs/behavior/server.md`, "Model health sweep").
- **Fill-first** already held (sticky, one active account per group, at most 2 automatic switches an hour) and was not changed.
- Not verified live: real Google bodies for an in-stream `TOS_VIOLATION` frame or a `VALIDATION_REQUIRED` during refresh; a ban worded differently from the `error.rs` rules is not caught. Open gaps: an agy sign-in made without agyp (live keyring slot only) is not leased; an API key scoped to one account or group can use a second account in parallel with the default group's active one (owner configuration); the dashboard shows the lane off but not why.

## Ban-risk assessment (round 6, 2026-12-08)

**What Google can see.** Every call carries an account's own OAuth token, and the CLI user agent, client headers and `lcaMetadata` say it comes from the official CLI. Calls come from the owner's home IP (Mac, `direct` egress) or the configured proxy. Google can therefore see:
- which Google accounts call Cloud Code from the same IP with the same client fingerprint;
- how often and when each account calls (chat, `fetchAvailableModels`, `retrieveUserQuotaSummary`, `loadCodeAssist`/`onboardUser`, token refresh);
- that the requests are not shaped like the real IDE or CLI: prompt shape, tool names, session ids and timing differ from a person at a terminal;
- that one account stops when its quota runs out and another on the same IP starts at once.

In short, Google can link the pooled accounts to one person and one tool. OneBridge does not try to hide that: no IP rotation, no fingerprint randomisation, no fake human timing.

**What the code lowers.**
- Fill-first: one account at a time, concurrency 1, 20 RPM, 1.5 s minimum gap, at most two automatic switches an hour; no parallel use of several accounts.
- Quota is respected: an account stops at its 5% reserve, and every 429 is honoured with its reset and never resent.
- The lane breaker stops every account at the first `TOS_VIOLATION` or `VALIDATION_REQUIRED`, survives a restart, alerts on Telegram, and resumes only on the owner's toggle. No other account is tried after a ban signal.
- Fewer calls: refresh only on use (10 min before expiry, single-flight); quota polled only for an account used in the last 30 min, at most every 5 min; the catalog from one account every 2 h; onboarding once per account, persisted; no health-sweep prompts.
- The agy lease: an account agy holds is never used, refreshed or polled, re-checked right before every RPC.

**What the code cannot remove.**
- Pooling several Google accounts for free Antigravity quota may itself break Google's terms. No code makes that ban-proof. A ban can come for the pooling alone, for all linked accounts at once, and possibly for the owner's main Google account if it is in the pool or linked to it.
- Google can change its detection, error codes or terms at any time. The breaker reacts only to signals Google sends; a silent ban or a shadow limit is not caught.
- The first ban signal still costs that account; the breaker protects the others.
- Linkage through IP, device, payment or recovery details is outside OneBridge's reach.

**Existing identity code (listed, not extended).** The CLI user agent (`config.rs`), `lcaMetadata` ideType 9/pluginType 2 (`config.rs`), `X-Client-Name`/`X-Client-Version` (`provider.rs`), the Antigravity identity in `systemInstruction` (`translate.rs`), `_ide` tool-name suffixes (`translate.rs`), the synthetic `agent/<uuid>/…` requestId and sessionId (`translate.rs`), the envelope `userAgent: "antigravity"`, and per-account `proxy_url` egress (`provider.rs`, the owner's own setting). Round 6 added none and changed none.

**Recommended limits for the owner.**
1. Never put the main or a work Google account in the pool; use only accounts whose loss is acceptable.
2. At most 2–3 pooled accounts, one active at a time (the default). Do not raise concurrency, RPM or the switch budget for this lane.
3. Interactive work only: no unattended batch jobs or benchmarks on this lane; keep the nightly bench off for Antigravity.
4. Do not run the agy CLI and OneBridge on the same account; do not clear `linked_to_agy` by hand.
5. After a lane pause, check the account in the browser (appeal or verification) before turning the lane back on. After a `TOS_VIOLATION`, assume the pool is under review: wait days, not minutes, and consider retiring the lane.
6. Stay well under the free quota (the reserve) and do not use the lane to work around a limit Google set.

## Round 8: usable on bbserver (2026-12-09)

Live checks on bbserver with one account showed the lane could not be used from a client, although direct upstream calls worked (hydrogen-high, gemini-3-flash, gemini-3.8-flash-tiered, gemini-3.1/3.5-flash-lite all answered 200 with the catalog id sent verbatim).

- **Catalog ids go upstream as listed.** The static alias table turned `gemini-3-flash` into `gemini-3.8-flash-high`, which the upstream answers with 404. The provider now remembers each account's catalog (`models()`), and a requested id that account lists is sent unchanged; the alias rules apply only to ids it does not list. Effort still sets `thinkingLevel`. Test `a_model_the_account_catalog_lists_goes_upstream_unaliased`.
- **Disabled catalog entries are skipped** (`"disabled": true`, for example the `*-disabled` Claude ids). Test `catalog_skips_models_the_upstream_marks_disabled`.
- **The models are listed.** See `docs/behavior/server.md`, "Model health sweep": never-checked Antigravity models are listed while an account can serve them.
- **The dashboard Test works on thinking models.** Its 16-token cap ended in `MAX_TOKENS` before any text, which the router treated as an empty stream and failed over. A length stop is now an answer (`docs/behavior/router.md`).
- Not changed: omp's `9router/ag/...` entries route through 9router, which is off and has no Antigravity connection. A client that wants this lane must call OneBridge (`/v1` with `antigravity/<model>`, or `/p/antigravity/v1`).

## Header timeout and cooldowns (2026-12-10)

- Chat calls go straight to `daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent` with the account's OAuth token. They never go through the agy CLI or agy-acp.
- The response-header timeout is 120 s, not the shared 30 s (`AntigravityConfig::default`, test `config::tests::the_header_timeout_bounds_a_dead_connection_not_a_thinking_model`). The upstream holds its headers until the first token, and `gemini-4-hydrogen-high` on 3K-token prompts took up to 24 s. 30 s cut it before the router's adaptive first-byte budget (2 × p95, at most 60 s) could apply. 9router-go waits 2 minutes (`DefaultResponseHeaderTimeout`).
- A timeout no longer cools the account (`docs/behavior/router.md`, "A slow upstream does not cool the account"). Before, the only bbserver account cooled for 60 s after each one, and BMJ's requests in that window got 429 `account_cooling`.
- Measured from bbserver on 2026-12-10 (an unauthenticated POST to `loadCodeAssist`, 5 runs each): a new TLS connection takes 0.05 s direct and 0.55–0.67 s through the home-IP tunnel `127.0.0.1:20181`. Successful `gemini-4-hydrogen-high` requests had a TTFT of 5.8 s on a short prompt and 14 s on average (24 s max) on 3K-token prompts, so most of the wait is upstream, not the tunnel. No Antigravity timing from 9router was left to compare (its request details keep a few days, and they hold no Antigravity rows).
- 9router served `gemini-4-hydrogen-high` from 3 Antigravity accounts (1,977 successes, 2026-11-28 to 12-05) plus 5 agy-acp profiles. bbserver has one Antigravity account, so parallel clients queue on it.

## Direct egress from bbserver (2026-12-10)

- Owner choice: Antigravity on bbserver leaves from bbserver's own IP, not through the home-IP tunnel. This replaces the residential-egress rule of PRD decision 15 for bbserver. Risk accepted by the owner: Google may treat a datacenter IP as riskier (`VALIDATION_REQUIRED`, 403). A ban signal still pauses the lane (round 6 breaker), and going back is an env change.
- Code: `ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT=true` lets the provider accept `ONEBRIDGE_EGRESS_ANTIGRAVITY=direct` off the Mac. Without it, `direct` off the Mac is refused as before (`egress_required`). The flag comes from the CLI, the environment or `config.env`. A settings row cannot set it, and `PUT /api/admin/settings` refuses the key.
- Rollout (not deployed yet). The binary and the env change go out in one restart, because v0.1.22 and older refuse `direct` off the Mac and the daemon would not start:
  1. Back up `~/apps/onebridge/onebridge.env`.
  2. Set `ONEBRIDGE_EGRESS_ANTIGRAVITY=direct` and add `ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT=true`.
  3. Run `deploy.sh bbserver` with the new version.
  4. Check that `env:antigravity` tests `ok` with bbserver's exit IP, and that a short `antigravity/gemini-4-hydrogen-high` chat answers.
  5. Rollback: restore the env backup and restart. The tunnel stays up until step 4 passes.
- After the switch, nothing on bbserver uses `127.0.0.1:20181`: `egress_assignments` holds only `antigravity → env:antigravity`, and no account has a `proxy_url` on that port. The Mac LaunchAgent `engineer.badry.agy-egress-tunnel` can then be booted out. FreeCode, the only other user, is removed in v0.1.23, so the LaunchAgent and its plist (`deploy/engineer.badry.agy-egress-tunnel.plist`) are retired together.

## Streaming, refresh and connections (v0.1.23)

- **Always `streamGenerateContent`.** A non-stream client used to trigger `:generateContent`, so Google sent nothing until the whole answer was ready and the router's first-byte budget (2 × p95, at most 60 s) had to cover the whole answer; long answers were cut as `upstream_first_byte_timeout` after spending quota. Now every call streams upstream and the server collects the stream for a non-stream client. The stream parser also reads an error frame wrapped in `response`, so a wrapped `TOS_VIOLATION` still counts as a ban. Test `a_non_stream_client_uses_stream_generate_content`.
- **Background token refresh.** Job `antigravity_token_refresh` runs every 5 minutes and renews accounts with less than 15 minutes of token life through the existing single-flight refresh, so no request pays the refresh and its credential save inline. It skips leased accounts (`linked_to_agy` or an agyp profile), paused accounts, and everything while the lane breaker is open. The provider is built with `AntigravityProvider::into_shared()` so the job can hold a weak handle. Test `the_refresh_job_renews_a_token_inside_the_lead_window`.
- **Idle connections live 15 minutes** (`HttpOpts::pool_idle_timeout`, new; every other provider keeps 300 s), so a request after a quiet spell skips the TLS handshake. Test `config::tests::the_connection_pool_outlives_a_quiet_quarter_hour`.
- **Thoughts when asked.** With reasoning parameters (`reasoning_effort` or a thinking budget) `thinkingConfig.includeThoughts` is always true, also when the client sent `include_thoughts: false`, so reasoning streams early and the router commits on it. Without reasoning parameters no `thinkingConfig` is sent, as before. Test `translate::tests::reasoning_params_always_include_thoughts`. Not covered: OpenAI `reasoning: {effort}` and Anthropic `thinking: {budget_tokens}` nested inside a chat-completions body still give no `thinkingConfig`.
- Verify ids: every `pending-<uuid>` id is temporary, so onboarding during a verify neither saves nor caches a project for it (`onboarding_sends_client_headers_persists_project_and_skips_pending_cache`).


## No setup, like FreePi (v0.1.26)

Owner request 2026-12-10: "freepi kan sdh ada memang defaultnya tampa harus di setup manual lagi kan? nah saya ingin agy jg seperti itu".

- `antigravity` is in `DEFAULT_PROVIDERS` (`crates/onebridge/src/config.rs`), so a fresh install builds and enables the lane with no `ONEBRIDGE_PROVIDERS`. An operator list without it still keeps the lane off; on the Mac the provider is still built for Login with Google.
- Egress: `ONEBRIDGE_EGRESS_ANTIGRAVITY` when set, else `direct` on every host (`serve.rs::antigravity_egress`). `ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT` now defaults to `true`; `false` from the environment, CLI or `config.env` forbids direct off the Mac (the provider then answers `egress_required` until a proxy is set). A settings row still cannot change it.
- OAuth client secret: `ONEBRIDGE_ANTIGRAVITY_OAUTH_CLIENT_SECRET` at run time, else `ob_antigravity::BUILT_IN_CLIENT_SECRET`, which the release workflow embeds at compile time from the repository's Actions secret `ANTIGRAVITY_OAUTH_CLIENT_SECRET` (build variable `ONEBRIDGE_BUILD_ANTIGRAVITY_CLIENT_SECRET`). The repository is public and push protection flags the literal, so it never enters the source. A local `cargo build` has none and keeps the old `oauth_client_secret_missing` behaviour.
- Tests: `config::tests::providers_default_includes_antigravity`, `::direct_antigravity_egress_is_allowed_unless_the_operator_forbids_it`, `serve::tests::antigravity_goes_direct_unless_the_operator_forbids_it_off_the_mac`, `::a_default_install_builds_antigravity_on_any_host`; `antigravity_login_exists_on_the_mac_even_when_the_lane_is_off` now turns the lane off with `ONEBRIDGE_PROVIDERS=gemini`. The embed was checked by building with a dummy value (present in the binary) and without it (absent).
- Risk the owner accepted: direct egress from a datacenter IP raises the ban risk PRD decision 15 guarded against; the lane breaker (round 6) still pauses the lane on a ban signal. Each install should log in its own Google accounts.
