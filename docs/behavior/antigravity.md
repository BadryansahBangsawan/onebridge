# Antigravity provider behaviour (`ob-antigravity`)

Direct Cloud Code path copied from 9router-go into `crates/providers/antigravity`, with the agyp safety rules (PRD §5.6.1, §13 decision 15). Each row names the 9router-go source and the test that pins it.

| Quirk implemented | Source (9router-go) | Test |
|---|---|---|
| Envelope `{project,model,userAgent:"antigravity",requestId,request}`, `requestType` omitted; chat on `daily-cloudcode-pa/v1internal:streamGenerateContent?alt=sse` and `:generateContent` for non-stream | `internal/translator/antigravity.go:94-107`, `internal/proxy/gemini.go:96-127` | `identity_headers_and_envelope`, `non_stream_generate_content` |
| `requestId` = `agent/<conversation uuid>/<ms>/<trajectory uuid>/<step>`; step = `max(contents*2-1,1)`; UUIDs sha256-seeded | `antigravity_request.go:72-80,18-28` | `identity_headers_and_envelope` |
| Deterministic numeric `sessionId`: integral id unchanged, else `-<sha256[0..8]&0x7fff…>`, blank omitted | `antigravity_request.go:50-70` | `identity_headers_and_envelope` |
| Antigravity identity prepended to `systemInstruction` unless already present | `antigravity_request.go:…ensureAntigravityIdentity` | `identity_headers_and_envelope`, `bare_429_retries_with_system_instruction_folded` |
| `maxOutputTokens` capped 65 536 (Hydrogen 256 000); thinking budget gets +8 192 headroom; blacklisted root thinking fields removed | `antigravity.go:10-18,145-200` | `identity_headers_and_envelope` |
| Client tool names suffixed `_ide` (21 native names untouched) and restored in the answer; `tool_choice` none/required/auto → NONE/ANY/VALIDATED; schema drops `$schema`/`additionalProperties`/`strict`/`nullable` | `antigravity.go:120-190`, `gemini_request.go` tools block | `tool_names_are_cloaked_and_restored` |
| Thought parts → `Reasoning`, text → `Delta`, `functionCall` → `ToolCall`, `usageMetadata` once, `finishReason` mapping | `translator/gemini_response.go:143-260` | `reasoning_usage_and_finish_reason` |
| Bare `429 RESOURCE_EXHAUSTED` (no quota marker) retried once with `systemInstruction` folded into `contents[0]` | `proxy/gemini.go:178-205` | `bare_429_retries_with_system_instruction_folded` |
| `400` thought-signature error retried once with the known-valid default signature, then stripped | `proxy/gemini.go:214-300` | `thought_signature_retry_replaces_then_succeeds` |
| Reactive `401` refresh once (single-flight per account), proactive 10 min before expiry; rotated pair saved via `CredentialSink`; `invalid_grant`/`refresh_token_reused` → `Kind::Auth` | PRD §5.10, §5.7 | `expired_token_refreshes_and_is_saved` |
| Onboarding `loadCodeAssist` → `onboardUser` (max 2), prod host, `lcaMetadata {ideType:9, platform, pluginType:2}`; empty answer cached 10 min | `handlers/chat/antigravity_project.go:180-330` | `onboarding_provisions_project_and_caches_an_empty_answer` |
| Catalog from `fetchAvailableModels`, blocklist of non-chat/retired ids, 404 blocks that model on that account for 6 h; quota from `remainingFraction`/`resetTime` (missing fraction + future reset = 0), weekly `retrieveUserQuotaSummary` fallback | `providers/antigravity_models.go`, `antigravity_quota_refresh.go:60-130`, `antigravity_quota_weekly.go:144-345` | `catalog_filters_non_chat_models`, `quota_uses_model_fractions_then_weekly_fallback` |
| Headers: `Authorization: Bearer`, CLI UA `antigravity/cli/<v> (aidev_client; os_type=X; arch=Y; cl=…; auth_method=consumer)`, `X-Client-Name: antigravity`, `X-Client-Version`; UA OS and `lcaMetadata.platform` derive from one pair | `providers/client_identity.go:40-50`, `proxy/gemini.go:135-150` | `identity_headers_and_envelope` |
| Errors: `TOS_VIOLATION` (or ban sentence, or `cloudcode-pa` + `PERMISSION_DENIED`) → `Kind::Banned` permanent; appeal URL allowlisted (`forms.gle`, `accounts.google.com`, `docs.google.com/forms`) and never put in the error/log; `VALIDATION_REQUIRED` → `Kind::Auth`; quota 429 with `Retry-After`/`retryDelay` reset; bare 429 → `RateLimit`; transport → `Kind::Upstream` 502, no fallback to direct | `providers/antigravity_ban.go`, `antigravity_quota.go` | `quota_error_carries_reset_and_validation_requires_login`, `contract_stream_error_and_cancel`, `error::tests` |
| Egress mandatory: provider egress or account `proxy_url`; `direct` only with `allow_direct`; an invalid proxy fails the request, never falls back | PRD §5.6.1 safeguard 5 | `egress_is_mandatory` |
| Login with Google: consent URL (`access_type=offline`, `prompt=consent`, CLI scopes), Chrome `--guest`, loopback `/callback`, state check, code exchange, email from `id_token`; `verify` runs onboarding + catalog from the target egress | `handlers/oauth/antigravity.go:31-46,80-120`, PRD §5.6.3 | `login_exchanges_code_and_reads_email` |
| Leased account (`linked_to_agy`) is never used or refreshed | PRD §5.7 | `leased_account_is_not_used` |
| Stream drop cancels the upstream request | PRD §5.5 | `contract_stream_error_and_cancel` |

## Configuration

- `ONEBRIDGE_EGRESS_ANTIGRAVITY`: provider egress (residential proxy); an account's `proxy_url` wins. `direct` only with `allow_direct` on the Mac.
- On macOS the provider is always built, with `direct` egress unless `ONEBRIDGE_EGRESS_ANTIGRAVITY` is set, so Login with Google works while the lane is off; it serves requests only after it is enabled. On Linux (bbserver) it is built only when listed in `ONEBRIDGE_PROVIDERS` or given `ONEBRIDGE_EGRESS_ANTIGRAVITY` (test `serve::tests::antigravity_login_exists_on_the_mac_even_when_the_lane_is_off`).
- `ONEBRIDGE_ANTIGRAVITY_OAUTH_CLIENT_SECRET`: the Antigravity CLI's OAuth client secret. It is not in the repository (secret scanners and push protection flag it); without it login and refresh fail with `oauth_client_secret_missing` before any network call. The client id defaults to the public CLI id (`ONEBRIDGE_ANTIGRAVITY_OAUTH_CLIENT_ID` overrides it).
- `ONEBRIDGE_ANTIGRAVITY_VERSION` and the `cl`/platform values are configuration, not code.

## Not in this crate

- Gates (1 parallel, queue 4, 60 s wait, 1.5 s min interval, 20 RPM) and the quota refresh cadence are the router's.
- Competitive-prompt rewriting, decoy tools, image models and media lanes from 9router-go were not ported.
- The login loopback listener and browser launch are not integration-tested; no live Antigravity call was made (needs a spare account over residential egress, M4 live check).

## Review fixes (2026-12-07)

- Errors row: `TOS_VIOLATION` keeps `Kind::Banned`; when Google ships an allowlisted appeal link the code is `TOS_VIOLATION::[verification-url]` and the message carries the same marker, so the persisted status reason, dashboard and Telegram notice show that an appeal exists. The single-use URL/token is never in `code`, `message` or a log line. `extract_appeal_url` remains the allowlisted extractor for an owner-only channel.
- Refresh row: the refreshed credential is cached per account in memory under the single-flight lock; concurrent requests holding the same stale snapshot share one POST. Forced refresh on 401 skips the cache. `chat/models/quota` refresh before `project()` so `loadCodeAssist`/`onboardUser` use the new token.
- Egress row: invalid provider/account proxy URL → `Kind::Upstream`, code `egress_invalid` (failover-eligible), never a 400.
- Stream row: an in-stream `{"error":…}` frame terminates the stream immediately; later frames in the same chunk and trailing keepalives are not processed.

Open: the raw appeal link has no owner-only channel yet (`ChatError` has no field for it); the owner sees the redacted marker.

## Parity pass (2026-12-08, v0.1.8)

- Request translation: empty contents, identity de-duplication, schema `type` keys, `tool_choice`, stop sequences and thinking budget, `json_schema` unwrap, `reasoning_effort: none`, model tier and `(suffix)` resolution.
- Non-stream SAFETY/PROHIBITED candidates finish normally instead of a 502; no `Done` follows an error frame at stream EOF.
- ToS bans and validation errors are classified on every RPC (catalog, weekly quota, onboarding); appeal URLs stay allow-listed and redacted.
- A reactive 401 refresh is single-flight per account; the onboarded project is persisted through `CredentialSink`; a weekly bucket without `remainingFraction` but with a future reset is 0% (proto3 drops zeros); quota refresh is throttled; internal models are filtered from the catalog.
- Login checks the OAuth client secret before it opens a listener or a browser, and a finished attempt no longer blocks the next one with 409. Still no live login in tests.

## Linux host (checked 2026-12-08)

- The provider itself reads no Keychain, agy profile or local file; the agy vault lease is macOS-only (`serve.rs` passes no vault off the Mac) and browser login is refused on a Linux host without `browser_login` (paste is the path). The default identity is `linux`/`amd64` (platform 3).
- To run it on bbserver it needs, in the same restart: `ONEBRIDGE_ANTIGRAVITY_OAUTH_CLIENT_SECRET`, a residential `ONEBRIDGE_EGRESS_ANTIGRAVITY` (without egress the daemon refuses to start, `egress_required`), and `antigravity` in `ONEBRIDGE_PROVIDERS`; accounts come by paste or peer, never `onebridge import --from agy` (that reads the Mac's profiles).
- Owner decision 2026-12-08: Antigravity runs on the Mac (home egress, local agy profiles); the Mac LaunchAgent carries `ONEBRIDGE_ANTIGRAVITY_OAUTH_CLIENT_SECRET`.

## Latency and stability pass (round 5, 2026-12-08, v0.1.10)

- Project onboarding (`loadCodeAssist`/`onboardUser`) runs once per account at a time, and the onboarded `project_id` survives a token refresh. The 10-minute empty-answer cache is unchanged. Test `concurrent_cold_requests_share_one_onboarding_and_preserve_project_across_refresh`.
- Token rotation is tracked across several hops, and an empty `access_token` never matches an earlier snapshot, so a revoked refresh token is not replayed and a new login does not reuse the previous account's token. Tests `multi_hop_rotation_does_not_replay_revoked_refresh_token_for_stale_snapshot`, `relogin_with_empty_access_token_does_not_reuse_previous_account_token`.
- `meta.linked_to_agy` refuses chat, models, quota and rotate even without the external lease, and the lease is checked again after waiting for the refresh or project lock and before every resend. Tests `linked_to_agy_meta_is_refused_even_without_external_lease`, `dynamic_lease_acquired_while_waiting_for_refresh_lock_blocks_refresh`.
- `models()` and login verify skip the weekly `retrieveUserQuotaSummary` call; only `quota()` uses it, and `models()` warms the quota cache when the catalog carries quota info. A cached 0 % bucket expires at its reset time. Quota buckets accept `remaining_fraction`/`reset_time` as well as the camelCase names; RFC 3339 times are validated, with fractional milliseconds. Tests `models_skips_weekly_quota_rpc_and_warms_quota_cache`, `quota_cache_expires_immediately_when_zero_bucket_reset_passes`, `time::tests::rfc3339_ms_validates_ranges_and_parses_milliseconds`.
- Errors: a 429 carrying `quotaResetDelay`, `quotaResetTimeStamp` or "quota will reset after" is `Kind::Quota` and skips the bare-429 instruction-fold retry; durations accept days; a message containing `validation_required` is `Auth` even with a `cloudcode-pa` domain; a wrapped non-stream error is classified from the inner error. Duplicate clean tool-call ids get a suffix, and non-object tool arguments are sent as `{}`. Tests `quota_429_with_reset_metadata_skips_fold_retry_and_maps_to_quota`, `wrapped_non_stream_error_preserves_structured_classification`, `duplicate_clean_tool_call_ids_and_non_object_args_translate_correctly`, `error::tests::validation_required_in_message_with_cloudcode_domain_is_auth_not_banned`, `error::tests::retry_delay_parses_days_unit`.
- Not checked live (the Mac had no Antigravity account): real Google 429 bodies for the new markers, and that Gemini accepts `{}` for non-object tool arguments.
