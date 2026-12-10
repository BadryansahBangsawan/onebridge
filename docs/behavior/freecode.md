# freecode provider behaviour

> **Removed in v0.1.23 (2026-12-10).** The owner removed FreeCode: the upstream refused inference from bbserver's IP (403 `device_verification_required`, 0 of 3 requests in 3 days succeeded), and the home-IP tunnel it needed is retired. The crate, import source, dashboard entries and the `freecode` row of `ONEBRIDGE_PROVIDERS` are gone; migration `0012_remove_freecode.sql` deletes its configuration (accounts, models, aliases, provider instance, probes, egress, settings, prompts) and keeps request, event, usage and bench history. The rest of this file is history.

Copied from `freecode-bridge` (Go, `remake-to-one-bridge/freecode-bridge`) into `crates/providers/freecode`. Each row names the old bridge source and the test that pins it.

| Quirk implemented | Source | Test that pins it |
|---|---|---|
| Identity headers on every request: `user-agent: FreeCode/<version>`, `x-freecode-version/-platform/-architecture/-device-label/-installation`; platform/arch pinned `darwin`/`arm64` on any host | `config.go:22-33`, `identity.go:120-155` | `tests/parity.rs::stream_matches_the_old_bridge_translation`, `tests/login.rs::device_code_login_finishes_and_verifies`, `identity::tests::headers_pin_the_client_identity` |
| Installation id `h1_` + 64 lowercase hex; stored in account `meta.installation`; deterministic `h1_<sha256(account id)>` fallback when absent | `identity.go:42-100` | `identity::tests::installation_ids_have_the_expected_shape`, `..._derived_stably_from_the_account` |
| Machine identity payload: base64url `{v,f,q,c}` with canonical JSON, component hashes (`freecode:machine-component:v1:` prefix), fingerprint tag, quality strong/medium/weak; only stored after a successful probe | `identity.go:160-235` | `identity::tests::machine_payload_is_base64_json_with_quality_and_components`, `identity::tests::canonical_json_sorts_object_keys_at_every_depth` |
| DPoP ES256 proof: `typ=dpop+jwt`, public JWK in the header, `htm/htu/iat/jti`, `ath=SHA-256(token)` when a token is presented, `nonce` when known; nonce learned only from `dpop-nonce` and retried once on `400 use_dpop_nonce` | `dpop.go:100-175`, `auth.go:380-430` | `dpop::tests::proof_carries_the_jwk_and_a_verifiable_es256_signature`, `dpop::tests::nonce_is_included_only_when_known` |
| Access token refreshed lazily 60s before expiry, single-flight per account; rotated refresh token replaces the old one and is persisted through `CredentialSink`; reactive 401 refresh keyed on the rejected access token | `auth.go:43,130-200,445-470` | `tests/parity.rs::a_401_refreshes_once_and_retries_with_the_new_token`, `::an_expired_token_is_refreshed_before_the_request`, `cred::tests::a_token_within_the_skew_is_stale` |
| Device-code login: `POST /api/auth/device/code` (JSON `client_id`, `scope`, `resource=api_url`), poll `/api/auth/oauth2/token` form with `urn:ietf:params:oauth:grant-type:device_code`; `authorization_pending` continues, `slow_down` adds 5s, denial/expiry fail, DPoP-signed | `auth.go:250-360` | `tests/login.rs::device_code_login_finishes_and_verifies`, `::cancel_stops_the_login` |
| OpenAI → Anthropic translation: system/developer → `system` blocks, adjacent same-role merge, tool calls → `tool_use`, tool results → `tool_result` in a following user turn, tools/tool_choice (`auto`/`any`/`tool`/`none`), `parallel_tool_calls=false` → `disable_parallel_tool_use`, default `max_tokens` 4096, `max_completion_tokens` precedence, stop string/array | `translate.go:130-460` | `translate::tests::converts_a_tool_conversation_the_way_the_api_expects`, `::tool_choice_none_drops_the_tools_entirely`, `::parallel_tool_calls_false_becomes_auto_without_parallel_use`, `::max_completion_tokens_wins_over_max_tokens` |
| `n != 1` rejected; image/audio/file input rejected as `unsupported_input`; unsupported `response_format` rejected; both reject before any upstream call | `translate.go:130-160,330-440` | `translate::tests::rejects_counts_it_cannot_honour`, `::image_audio_and_file_input_are_unsupported_not_dropped`, `::unsupported_response_format_is_rejected`, `tests/parity.rs::unsupported_input_fails_before_any_upstream_call` |
| Anthropic stream → `ChatEvent`: `text_delta` → Delta, `thinking_delta`/`redacted_thinking` → Reasoning (changed from the old bridge, which dropped them), tool calls renumbered contiguously, usage input+cache-write, `cached=cache_read_input_tokens`, stop reasons mapped, `error` events mapped to `Kind` | `translate.go:590-720` | `translate::tests::stream_maps_thinking_text_and_renumbered_tools`, `::redacted_thinking_surfaces_as_reasoning`, `::upstream_stream_errors_map_to_kinds`, `tests/parity.rs::stream_matches_the_old_bridge_translation` |
| Model catalogue: `GET /api/workspace/funded-models`, 5-minute cache, single-flight; accepts `{models:[]}`, `{data:[]}` and bare arrays, fields `id/model/slug`, `name/label`; failed refresh keeps the last good list (builtin `free` before any fetch) | `catalogue.go:18-235` | `catalog::tests::parses_every_envelope_shape`, `::failed_refresh_keeps_the_last_good_list`, `tests/parity.rs::models_are_fetched_once_and_keep_their_display_name`, `::a_failed_catalogue_refresh_keeps_the_builtin_model` |
| Builtin alias `deepseek-4.1-flash-10-17` → upstream `free`; unknown ids pass through (passthrough) | PRD §5.6.1, §6.1 (alias data; provider keeps it standalone) | `catalog::tests::the_legacy_id_reaches_the_real_model`, `tests/parity.rs::the_legacy_id_reaches_the_free_model` |
| Error mapping: OAuth (`error/error_description`) and Anthropic (`error.type/message`) bodies; 401/403 → `Kind::Upstream` (see "Expiry only on a rejected refresh" below), 402 → Quota, 429 → RateLimit, 5xx → Upstream, other 4xx → BadRequest; `overloaded_error` → Capacity; original code/type and upstream status kept; integer `Retry-After` kept | `errors.go:20-115` | `tests/parity.rs::errors_keep_the_upstream_status_code_and_retry_after`, `::contract_suite_passes_for_stream_and_errors` |
| `x-freecode-conversation` (32 hex) and `x-freecode-conversation-created-at` on every Messages request | `upstream.go:30-45` | `tests/parity.rs::stream_matches_the_old_bridge_translation` |
| Per-account egress (SOCKS via `acc.proxy_url`, else `cfg.http.proxy`), one pooled client per proxy, never a silent direct fallback | PRD §13 decision 1; `transport.go:8-16` (old bridge used env proxy) | covered by `ob_core::http::tests::configured_proxy_never_falls_back_to_direct`; no live proxy test here |

## Differences from the old bridge

- Upstream 401/403 on a normal call map to `Kind::Upstream` (the account cools down, it is not expired), answered as HTTP 502 (PRD §5.5: a 401 would tell the client its own key is wrong). The original status stays in `ChatError.upstream_status`, the original `code`/`type` is kept, and 429 stays 429.
- `x-freecode-request-id` is not forwarded as a response header: the `Provider` trait has no response-header channel. On errors the id is appended to the error message (`... (upstream request <id>)`); on 2xx it is a `tracing::debug!` field.
- `thinking_delta` and `redacted_thinking` become `ChatEvent::Reasoning` (the old bridge dropped them). `redacted_thinking` has no plaintext, so its opaque `data` string is the reasoning text.
- The installation id lives in the account's `meta.installation` (set at login), with a stable fallback `h1_<sha256(account id)>`. There is no `installation.json`.
- `quota()` is empty (unknown): the upstream has no quota endpoint.
- The provider always emits one `Usage` event; ob-server decides whether the client sees a usage chunk (`stream_options.include_usage`).
- Only the streaming path is ported: `Provider::chat` is always a stream and ob-server collects it for non-stream clients.
- Machine identity reads DMI/sysfs/procfs on Linux. On macOS it runs the same probes as `freecode-bridge/identity.go:276-372` (`system_profiler`, `sw_vers`, `sysctl`, `hostname`, `ifconfig`), each with a timeout and killed when dropped, so a Mac can report `strong` quality (v0.1.8; before that it reported `weak`/`medium`).
- The model catalogue cache is per provider (shared by its accounts); tokens, refresh locks and proxies are per account.

Not tested against the live upstream; every test is fixture-driven on a loopback `FakeUpstream`.

## Review fixes (2026-12-07)

- A gate remembers up to 8 rotated-out refresh tokens, so an account snapshot that arrives before the router swap does not reseed the gate with a revoked token (`tests/parity.rs::a_stale_account_snapshot_keeps_the_rotated_gate`).
- `n != 1` is `Kind::Unsupported` + `unsupported_input` (PRD §6).
- Login attempts that are finished or expired are evicted, so their credentials do not stay in memory (`login::tests::finished_attempts_do_not_accumulate_forever`).

## Token check (2026-12-07)

`check_credential` calls `GET /api/workspace/funded-models` (the call `Loginer::verify` makes): a 401 rejects the token before an account is saved and does not trigger a refresh.

## Parity pass (2026-12-08, v0.1.8)

- Null JSON optionals (`n`, `max_completion_tokens`, ...) behave like absent fields.
- A malformed `response_format` (not an object, or a non-string `type`) is a 400 `invalid_request_error`.
- Tool results merge into the preceding user turn; an empty tool `type`/`description` counts as absent.
- A stream error ends the translator (`finish()` emits nothing more); `insufficient_quota` maps to `Kind::Quota`.
- DPoP `htu` and the nonce cache keep an explicit port; a 400 that is not a nonce challenge is handed back intact; body reads are bounded.
- `x-freecode-conversation-created-at` is `YYYY-MM-DDTHH:MM:SS.mmmZ` from the real milliseconds (before v0.1.8 it was `…T12:34:56Z.000Z`).
- The model list refreshes the token once on 401 and exposes the live catalog; removed gates are evicted.
- Device-code polling matches the old bridge's form encoding, nonce and token checks.
- Tests: `crates/providers/freecode/tests/parity.rs` and the crate's unit tests; each fix was shown to fail without it.

## Expiry only on a rejected refresh (2026-12-08, v0.1.9)

On bbserver a freshly logged-in account went `active -> expired` (reason `api_error`) the moment the provider was tested, twice. A 401/403 with an `api_error` body on a normal call was mapped to `Kind::Auth`, and the router expires an account on `Kind::Auth`. The old bridge discards a credential only when the refresh grant is rejected (`auth.go:196-210`).

- Only a refresh answered `invalid_grant`, `access_denied` or `device_revoked` is `Kind::Auth` and expires the account. A 401/403 on a normal call (also after the one reactive refresh) is `Kind::Upstream`: the account cools down on the router ladder. Tests `tests/parity.rs::a_401_api_error_after_the_refresh_is_not_an_expiry`, `::a_403_api_error_does_not_expire_the_account`, `::a_refresh_rejected_with_a_generic_api_error_is_not_an_expiry`.
- Two `use_dpop_nonce` rejections in a row are `Kind::Upstream` with code `use_dpop_nonce`, never an expiry and never a spurious refresh (`::two_consecutive_dpop_nonce_rejections_return_upstream_without_expiring`).
- Credential verification before an account exists (`check_credential`, login verify) still treats 401/403 as `Kind::Auth`; it has no expiry side effect.
- Exception (round 8, 2026-12-09): a 401/403 whose message says the device was "signed out" ("This device was signed out of your account. Sign in again to continue.") is `Kind::Auth` with code `device_signed_out` and expires the account. On the Mac it answered 29 requests in a row while the card read Healthy; only a new sign-in helps. A generic 403 still only cools the account. Test `tests/parity.rs::a_403_saying_the_device_was_signed_out_expires_the_account`.
- The `account.status` event data now carries the upstream `status` and a redacted `message` (at most 300 characters, `ob_core::error::redact_message` masks key/value secrets, `Bearer`/`DPoP`/`Basic` credentials, known key prefixes, JWTs and long opaque runs), plus a warn log line. Tests `ob-router/tests/failover.rs::a_status_event_records_the_upstream_status_and_a_redacted_capped_message`, `ob-core error::tests::redacted_messages_mask_all_secret_shapes_without_leaking`.
- The built-in catalog advertises the old bridge's `deepseek-4.1-flash-10-17` ("DeepSeek 4.1 Flash 10-17", upstream `free`) and hides upstream ids a declared model claims (`catalogue.go` `mergeModels`).
- An account expired by the old rule stays `expired` after the upgrade: resume it (or log in again) once.
- Proven against mock upstreams; not checked against FreeCode production in this pass.

## Latency and stability pass (round 5, 2026-12-08, v0.1.10)

- An in-stream `error` event with `authentication_error` or `permission_error` is `Kind::Upstream` (the code is kept), never `Kind::Auth`: only a refresh grant rejected with `invalid_grant`/`access_denied`/`device_revoked` expires an account (section above). Test `translate::tests::upstream_stream_errors_map_to_kinds`.
- Every buffered body read (refresh, error bodies, catalog, device-code start and poll, probe) is capped and also bounded by the idle timeout, so a response that stalls mid-body fails instead of holding the refresh or catalog lock and the router permit. Test `tests/parity.rs::a_stalled_error_body_idles_out_instead_of_hanging`.
- A cancelled login attempt can no longer be finished by a poll that lands after the cancel. Test in `src/login.rs` (cancel race).
- Live: the bbserver account was expired at measurement time, so no live latency cell; the crate adds no round trip on the chat path.
- Health (2026-12-08, v0.1.13): a streak of `api_error` answers ("couldn't verify this device" from a cloud IP, "This device was signed out of your account") makes FreeCode `down` while the account stays `active`, because those errors are not a rejected refresh grant. The account still needs a new login.

## Model test and the 403 on bbserver (v0.1.21)

- The dashboard model test of `freecode/deepseek-4.1-flash-10-17` failed because the router followed the seeded model alias (`deepseek-4.1-flash-10-17 → free`) before the provider saw the id. Since v0.1.21 an id the catalog lists is served as-is; the provider still maps it to upstream `free` (see `router.md`).
- "couldn't verify this device" (403) on bbserver, research only, not proven: no FreeCode call was made and no bbserver data was read. Most likely cause: accounts imported from freecode-bridge carry `installation` but no `meta.machine_identity`, so on bbserver the headers pair the installation id of the Mac that signed in with a machine-identity payload computed on the Linux VM (`identity.rs` non-macOS snapshot: Debian distro, cloud DMI vendor next to pinned `darwin`/`arm64`). The egress tunnel changes only the IP, which fits "even through the home-IP tunnel". Next step: check which bbserver FreeCode accounts lack `meta.machine_identity`; the recommended fix is to sign in on the Mac and forward the account to bbserver (`target_peer`), which carries the Mac's identity.
  - Checked 2026-12-10 (read-only): bbserver has one FreeCode account, and it already carries `meta.machine_identity`, so the missing-identity cause does not apply to it. It made 3 requests in the last 3 days, all failed on 2026-12-08 (`no_active_account`, `api_error`).
  - The same day its leftover `proxy_url` (`socks5h://127.0.0.1:20181`, from the home-IP test) and the migrated per-account route were cleared, so it follows the provider route (`direct`); a probe afterwards returned `active`.
