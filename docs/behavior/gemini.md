# Gemini provider behaviour

Copied from gemini-stealth-bridge (gsb, Go) into `crates/providers/gemini`: Gemini Web chat, catalog, quota and cookie rotation. Each row names the gsb source and the test that pins it.

| Quirk | Source (gsb) | Test |
|---|---|---|
| 23 canonical cookie names in wire order; unknown names dropped | `internal/cookies/jar.go:17-45,106-116` | `cookies::tests::parses_all_essential_cookies_in_canonical_order`, `unknown_cookies_are_not_emitted` |
| The M0 17-cookie subset is accepted as long as the core groups exist (`SID`; `__Secure-1PSID` or `__Secure-3PSID`; `SAPISID`; `OSID` or `__Secure-OSID`) | `docs/behavior/m0-spikes.md` (a), PRD §5.6.1 | `a_17_cookie_subset_is_accepted_and_keeps_what_is_present`, `missing_core_group_is_reported_without_values` |
| Raw Cookie header, multiline F12 header block, quoted values; gsb credential JSON (`cookies`, `at`, `bl`, `fSid`, `authUser`, `email`) round-trips and never prints a value | `jar.go:83-103,244-263` | `multiline_cookie_headers_and_quotes_are_understood`, `credential_round_trips_raw_and_json_secrets`, `debug_never_prints_values` |
| `Set-Cookie` absorption only for the 23 names; deletion on empty/`deleted`/`""`/`Max-Age<=0`/past `Expires` (RFC 1123, RFC 850 and ANSI C dates, as Go's `http.ParseTime` accepts); deletion alone is not a rotation | `jar.go:122-216,547-563` | `set_cookie_absorbs_values_and_honours_every_deletion_marker`, `expired_and_future_expires_are_compared_to_now`, `rfc850_and_ansi_dates_are_understood`, `deletion_only_is_not_a_rotation` |
| `Authorization: SAPISIDHASH <unix>_<sha1(unix sapisid origin)>` | `jar.go:224-236` | `sapisid_hash_matches_the_documented_google_scheme` (vector from `shasum -a 1`) |
| Rotation interval default 9 min, clamp 60 s–1 h | `rotate.go:14-56` | `clamp_and_init_parsing_follow_gsb` |
| Sentinel `POST https://accounts.google.com/RotateCookies` body `[000,"-0000000000000000000"]` verbatim, canonical jar, CORS headers | `rotate.go:15-30,110-165` | `sentinel_path_rotates_and_saves_the_canonical_jar` |
| Per-account 60 s sentinel gate; a second call inside it returns without network or iframe fallback (a second `/RotateCookies` would 429) | `rotate.go:110-121,238-273` | `second_call_within_sixty_seconds_touches_no_network` |
| 401/403/429 on the sentinel path stop there; other non-200 falls through | `rotate.go:145-165` | `sentinel_401_403_429_stop_without_the_iframe_path` |
| Iframe `GET RotateCookiesPage?og_pid=658…`, `init('<id>',x,<interval>)`, then `POST [658,"<id>"]`; server interval honoured | `rotate.go:14-24,167-240` | `iframe_path_posts_the_658_id_and_honours_the_page_interval` |
| Rejected iframe POST restores the pre-page jar; deletion-only 200 is not `rotated` | `rotate.go:240-270` | `rejected_iframe_post_restores_the_pre_page_jar`, `deletion_only_200_is_not_reported_as_rotated` |
| `/app` bootstrap extracts `SNlM0e` (at), `cfb2h` (bl), `FdrFJe` (f.sid), email; `DefaultBL` fallback; 4 safe same-origin redirects; sign-in redirect/401/403/missing token = Auth; explicit `TOS_VIOLATION`/`PERMISSION_DENIED` = Banned | `client.go:36,615-680,695-930` | `extracts_tokens_from_the_embedded_page_json`, `safe_redirect_rejects_other_hosts_and_keeps_the_account_slot`, `sign_in_locations_are_recognised`, `missing_core_cookies_are_auth_without_network`, `stream_401_is_reported_before_the_stream` |
| StreamGenerate URL/query (`hl`, `_reqid`, `authuser`, `bl`, `f.sid`) and headers (`x-same-domain`, `x-goog-ext-525005358/73010989/73010990`, model header); no `Authorization` | `internal/gemini/stream.go:378-470` | `chat_sends_the_gsb_envelope_and_streams_events` |
| 81-slot inner request; `inner[59]` UUID, `[79]` model number, `[80]` thinking level, token streaming; model header 17/18-slot shape with capacity field 12/13 | `stream.go:255-355`, `models.go:358-382` | `inner_request_sets_the_slots_gsb_sets`, `model_header_carries_id_capacity_and_fsid` |
| Form/query encoding matches Go `url.Values.Encode` (space `+`, `%XX`) | `stream.go:425-440` | `form_and_query_encoding_match_go` |
| JSPB envelope: `wrb.fr`, `er` codes, `e`/`di`/`af.httprm` stream end, ids at `[1]`, context at `[25]`, answered model at `[39]/[42]` (14–16 hex), activity at `[6]`, candidates at `[4]`, done at `c[8][0]==2`, thoughts at `c[37][0][0]` | `parser.go:728-873,894-1016` | `keepalive_and_metadata_frames_parse`, `stream_emits_start_then_deltas_and_done` |
| Candidate text/thoughts are cumulative; only the suffix becomes `Delta`/`Reasoning`; a revision after streaming is `upstream_revision` | `parser.go:961-1016`, `stream.go:520-560` | `stream_emits_start_then_deltas_and_done` |
| Inline `<think>`/`<thinking>`/`<thought>` and ```thinking blocks move to reasoning; an unclosed block is reasoning, not answer | `parser.go:303-446` | `inline_thinking_is_moved_out_of_the_answer` |
| Error codes: 1014 Upstream, 1016 Auth, 1037/1060 RateLimit, 1185 Upstream, 1013 Upstream, 1050/1052 BadRequest, 400 BadRequest, 401/403 Auth, default Upstream; the numeric code is kept verbatim in `ChatError::code` | `parser.go:1261-1356` | `rpc_errors_are_classified`, `error::tests::rpc_codes_map_to_router_kinds_and_keep_the_code_in_the_message`, `stream_1016_is_an_expired_account` |
| Model id prefixes stripped one at a time (`gsb/`, `google/`, `models/`, `vx/`, `vertex/`) and `@think=` split | `models.go:384-410` | `strips_gsb_prefixes_and_reads_the_inline_think_suffix` |
| Model identity: id equal, or served label matches name/alias with a thinking suffix stripped; `gemini-auto` is a router tier and may serve any label; a mismatch is `Kind::Quota` code `model_substitution` (429) before Start | `models.go:412-600`, `server/chat.go:1358-1375` | `downgrade_is_rejected_before_the_first_delta`, `downgrade_is_rejected_before_start`, `a_thinking_label_suffix_still_identifies_the_tier`, `router_tier_accepts_any_served_label` |
| Thinking enum low=1 / medium=4 / high=2; precedence: the `@think=` suffix, the client's `reasoning_effort`, the `default_effort` setting (v0.1.24, below), then medium when advertised, else the first level, else low (gsb's advertised default; gsb's daemon default without a client effort is `low`, `config.go:240-249`, `models.go:679-687`: a known difference, see round 6) | `models.go:237-330,620-720` | `thinking_levels_follow_the_registry_policy` |
| Role-prefix defanging at line start (`Assistant:`, `Instruction:`, `[Harness/Tool reminder:`, `[Context note:` from gsb; PRD also names `User:`, `[System note:`, `[System correction:`) | `internal/prompt/prompt.go:36,446-476` | `role_prefixes_are_defanged_at_line_start_only` |
| Prompt flattening: one user turn stays raw; multiple turns become `User:`/`Assistant:`/`Instruction:` plus a trailing `Assistant:`; system text is a header; tool output is a `User: [Harness tool result for …]` turn | `prompt.go:543-660,780-806` | `one_user_turn_stays_raw_and_multi_turn_is_labeled`, `system_becomes_a_header_and_tool_output_is_a_user_turn` |
| Catalog `otAQ7b`: `p[15]` models, `p[16]/p[17]` tier/cap flags → capacity, `p[24]` thinking policy; name is `gemini-<category-slug>`, registry id and display are aliases; capabilities stay Unknown unless the registry proves reasoning | `client.go:1266-1425`, `models.go:142-192` | `registry_entries_become_onebridge_models`, `missing_or_empty_registry_is_a_clean_error`, `catalog_lists_registry_names_and_caches_them` |
| Account verdicts from `p[14]`: 0/1000 ok, 1014 Upstream, 1016 Auth, every other code Banned | `client.go:1288-1335,1685-1716` | `account_verdicts_stop_a_registry_sync`, `account_status_keeps_permanent_verdicts_apart_from_retries` |
| Quota `qpEbW` with gsb's Flash/Advanced payloads; a bucket >5000 total is the weekly window, others the 5 h window; GraphQL `GXU_FIVE_HOURLY`/`GXU_WEEKLY` percentages override; the weekly remaining also lowers the 5 h bucket | `client.go:38,1434-1660` | `quota_items_are_classified_by_total_size`, `quota_pools_parse_percentages_and_resets`, `quota_falls_back_to_the_qpebw_windows` |
| Rotation job saves through `CredentialSink` and emits `account.expired` / `cookie.rotate_failed` / `cookie.rotate_throttled` events, never a cookie value | `rotate.go`, OneBridge scheduler | `rotation_job_saves_rotated_cookies_through_the_sink`, `rotate_never_logs_cookie_values` |
| Chrome 150 browser identity and TLS/HTTP2 fingerprint via `wreq`; one client per `proxy_url`, pooled, no system proxy for a direct account | `internal/transport/client.go:80-116,693-885` | `clients_are_reused_per_egress_and_reject_a_bad_proxy` (build/refusal only; no live handshake test) |
| Dropping the client stream cancels the upstream request | PRD §5.5; gsb stops streaming on drop | `dropping_the_stream_closes_the_upstream_request` |
| A keepalive-only stream fails the no-frame watchdog instead of hanging | `stream.go:53-57,520-580` | `stream_watchdog_fails_a_keepalive_only_turn` |
| JSPB scanner tolerates length lines, a single outer array, split XSSI prefixes, and a UTF-8 character split across chunks | `stream.go:736-880` | `scanner_handles_length_lines_and_split_chunks`, `scanner_accepts_one_outer_array`, `scanner_keeps_a_multibyte_character_split_across_chunks` |
| Contract order Start → Reasoning/Delta/ToolCall* → Usage? → Done; no Usage because Gemini Web sends no token counts | `ob_core::testkit::contract` | `provider_contract_passes` |

## Deliberate differences from gsb

- An unknown model returns `Kind::Unsupported` / `model_not_found` even in passthrough mode. Gemini Web needs the registry model id and number to build `x-goog-ext-525001261-jspb`; there is no honest passthrough. PRD §5.6.2's passthrough rule cannot be met for this provider without inventing a registry id. Test: `unknown_model_is_rejected_without_sending_a_turn`.
- `quota()` reports the real `5h`/`week` windows only. Synthetic `sub:<model>` buckets are router state (already implemented by `m1-router`); the provider signals a substitution with `Kind::Quota` code `model_substitution` so the router creates/extends that bucket. Duplicating the ladder inside the provider would create two sources of truth.
- The provider never mutates account status. A chat `Auth` error is how the router marks `expired`; rotation 401/403 emits `account.expired` for the dashboard but the scheduler cannot change the DB row.
- `wreq` cannot reproduce bogdanfinn's `Chrome_150_PSK` exactly: no PSK extension, and one Chrome header order (the CORS one) for all request kinds instead of separate navigate/iframe orders. TLS version/cipher/sigalg/curve order, ALPN, GREASE, ECH GREASE, session tickets, HTTP/2 pseudo order and window sizes are set.
- The numeric Google RPC code is what `ChatError::code` carries.

## Build requirement

`wreq` builds BoringSSL (`btls-sys`), so `cmake` and a C toolchain must be installed, also on CI.

## Slice 2: tools, continuation, grounding, media, Login with Google

| Quirk implemented | gsb source | Test |
|---|---|---|
| Tool definitions/`tool_choice` are validated (array, unique 1–128-char names, `auto`/`none`/`required`/function, unknown forced tool 400); `tools` are no longer rejected | `internal/toolbridge/contract.go:254-378` | `toolbridge::tests::validates_tools_and_choice` |
| Prompt-level protocol: tool JSON lines, exact `{"tool_calls":[…]}` envelope, no batch limit, forced/required clauses, cached instructions and reminder; continuation reminder repeats required arg names | `contract.go:419-560` | `instructions_and_reminders_carry_the_envelope_and_no_batch_limit` |
| Assistant `tool_calls` render as the same JSON block; tool results become `[Harness tool result for name (id)]`; names resolve from the prior assistant turn | `prompt.go:389-660` | `request::tests::system_becomes_a_header_and_tool_output_is_a_user_turn` |
| Reply parsing: fenced ```json, `<tool_call>`, top-level array, bare call with preamble; repairs trailing commas and the `<Foo Bar \|>` HTML-sanitizer pipe; unknown tool and schema violations are `tool_call_error` 502 | `parser.go:1140-1323`, `schema.go` | `parses_fenced_xml_array_and_bare_envelopes`, `repairs_trailing_commas_and_sanitized_pipes`, `rejects_unknown_tools_and_schema_violations` |
| Schema coercion (string→integer/number/boolean, number→string) before validation; required/min/max/enum/additionalProperties | `schema.go:14-560` | `coerces_string_numbers_and_rejects_out_of_range` |
| Hallucinated tool-budget/availability refusal and `<prohibit_tool_calling>` are retryable `tool_call_error`; guard text is stripped from answers | `parser.go:91-270,1140-1290` | `refusal_and_guard_are_detected_and_stripped`; `stream` tool test |
| Tool turns buffer text until it is proven not to be an envelope, then emit `ChatEvent::ToolCall` header+arguments and `Done(ToolCalls)` | `streamer.go`, `server/chat.go` gate | `stream::tests::tool_envelope_becomes_tool_call_events_not_deltas` |
| `response_format` `json_object`/`json_schema` (and `text.format`) accepted and the markdown fence unwrapped; other formats 400 `unsupported_input`; `stop` rejected 400 because Gemini Web cannot express it | `server/native_compat.go:17-77,204`; PRD §6 | `response_format_json_object_unwraps_the_markdown_fence` |
| Continuation: 10-slot metadata `[cid,rid,rcid,null×5,context]` in `inner[2]` and `inner[71]`, only new turns sent, key hashes account+model+normalised history+tools+choice, 30 min TTL, 256 LRU, failed continuation evicted | `server/cache.go:19-31,203-350`; `server/accounts.go:1968-2000`; `prompt.go:926-1000`; `gemini/stream.go:329-337` | `second_turn_reuses_the_gemini_conversation_and_sends_only_the_new_turn`; `session::tests::cache_is_bounded_lru_and_expires`, `failed_continuation_evicts_the_entry…` |
| Grounding: candidate `[2][1]` chunks, source `[url,title,favicon,snippet]`, strip `#:~:text=`, dedupe by URL, chat answer gets the numbered source list | `gemini/grounding.go:11-96`; `server/grounding.go:11-31` | `stream::tests::grounding_sources_are_parsed_deduplicated_and_appended`; `grounding::tests` |
| `web_search`: temporary chat, no continuation cache entry, returns answer + sources; MCP formatting adds the snippet line | `server/mcp.go:448-555` | `web_search_returns_the_grounded_answer_and_sources` |
| Media generation: prompt wrapper `Generate an image/video (aspect ratio …): …`, temporary flag `inner[45]=1`, images `candidate[12][7][0]`, videos `candidate[12][59]`, Google URL `=s0-d` / PNG `=s0-rp` / GIF original | `server/media.go:499-666`; `gemini/parser.go:1081-1207` | `media::tests::generated_images_and_videos_are_extracted`; `media_generation_downloads_bytes_and_hands_them_to_the_store` |
| Async video: `hNvQHb` payload `[cid,10,null,1,[1],[4],null,1]`, candidates at `payload[0][0][3][0]`, 4 s poll | `gemini/stream.go:881-987` | `media::tests::conversation_poll_payload_yields_generated_videos`; end-to-end polling not exercised |
| Media download: HTTPS Google media origins only, default port, ≤10 redirects, `text/plain` body as redirect, 64 MiB cap, cookies only on `.google.com` and dropped when a redirect leaves it | `gemini/media_download.go:15-121`; PRD §5.6.1 | `media_hosts_are_allowlisted_and_ports_restricted`; download path covered by the generation test |
| Image input: data URL and remote URL parts, `[Attached image #n]` placeholder, upload to `content-push.googleapis.com/upload` multipart, resumable fallback, `inner[0][3]` file slot | `prompt.go:117-360`; `stream.go:77-240` | `image_input_is_uploaded_and_referenced_in_the_inner_request` |
| Remote `image_url` SSRF: dial-time resolver rejects loopback/RFC1918/CGNAT/link-local/ULA/documentation/special-use, IPv6 limited to `2000::/3`, IP literals rejected before connecting, https→http redirect refused, 20 MiB, raster magic required | `prompt.go:255-360`; PRD §8 | `ssrf_filter_denies_private_ranges_and_special_use`, `remote_image_fetch_blocks_loopback_at_dial`, `data_urls_decode_and_require_raster_magic` |
| Login with Google: one attempt at a time (`409 login_busy`), 5 min deadline, `0700` temp profile, exact Chrome flags with the six DBSC features, never headless/guest/automation/pipe; CDP requires a `gemini.google.com` page, base cookies (SAPISID, `__Secure-1PSID`, `__Secure-1PSIDTS`), rotation cookies; stable 1.8 s or 12 s grace; browser closed and profile removed | `internal/cookies/isolated_login.go:121-527`; PRD §5.6.3 | `login::tests::chrome_flags_match_the_gsb_isolation_contract`, `cookie_selection_requires_the_core_groups_and_the_rotation_set`, `selection_prefers_dot_google_com…`; `login_with_google_returns_a_verified_credential_and_cleans_the_profile`, `login_verify_runs_bootstrap_models_and_quota_before_saving` |
| Login verification runs bootstrap + models + quota before a credential is handed over; identity is the Google email | PRD §5.6.3 | `login_verify_runs_bootstrap_models_and_quota_before_saving` |

### Public API added for the server

```rust
GeminiProvider::new(config: GeminiConfig, deps: GeminiDeps) -> Result<Self, ChatError>
GeminiProvider::config(&self) -> &GeminiConfig
GeminiProvider::web_search(&self, account, query: &str, model: &str)
    -> Result<GroundedAnswer, ChatError>          // temporary grounded turn; model "" = first catalog entry
Provider::media(&self) -> Option<&dyn MediaMaker> // Some(GeminiProvider)
Provider::login(&self) -> Option<&dyn Loginer>    // Some(GeminiProvider)
```

`GeminiDeps` gained two optional fields:

```rust
pub media_store: Option<Arc<dyn ob_gemini::media::MediaStore>>,
pub browser: Option<Arc<dyn ob_gemini::login::BrowserLauncher>>,
```

Small new interfaces (in this crate; listed because the server implements them):

```rust
#[async_trait] pub trait MediaStore: Send + Sync {
    async fn save(&self, kind: MediaKind, mime: &str, bytes: Bytes) -> Result<String, ChatError>;
}

#[async_trait] pub trait BrowserLauncher: Send + Sync {
    async fn launch(&self, profile: &Path, port: u16) -> Result<Box<dyn BrowserSession>, ChatError>;
}
#[async_trait] pub trait BrowserSession: Send + Sync {
    async fn poll(&self, port: u16) -> Result<Option<BrowserCookies>, ChatError>;
    fn exited(&self) -> bool;
    async fn close(&mut self);
}
```

`GeminiConfig` gained `session_ttl` (30 min), `session_max_entries` (256), `upload_url`, `upload_resumable_url`, `media_base_url` (CDN/mirror override; tests use the fake upstream, production `None`), `video_poll_attempts` (45; 0 disables), `video_poll_interval` (4 s).

Internal pub signatures that changed: `request::flatten_prompt` now takes `Option<&Contract>`; new `request::flatten_prompt_from(messages, contract, start, continuation)`; `request::inner_request` now takes `temporary` and `files`; `stream::events` takes tool contract, JSON mode, `SessionSaver`, grounding/media/continuation outputs, and an append-citations flag. No external caller outside this crate.

New crate dependencies: `sha2`, `base64` (both already in the workspace dependency table; only `crates/providers/gemini/Cargo.toml` changed). No root manifest line was needed.

## Not verified / server work

- No live Google or real Chrome run: login uses a fake launcher in tests; a real login needs a manual run on a Mac with Chrome.
- Video polling end to end is not exercised; the poll sends `source-path=/app` where gsb sends `/app/<cid short>` (parity risk for the live check).
- Tool calls are emitted once the envelope is complete, not incrementally like gsb's live streamer.
- The continuation cache is in memory only (gsb persisted it); a restart starts a fresh conversation.
- `stop` is rejected 400; `max_tokens` and `n` are not enforced by the provider.
- Responses API: `responder` stays `None`; the server can adapt Responses to Chat.
- The server must implement `ob_gemini::media::MediaStore`, wire `/v1/images/generations`, `/v1/videos/generations`, `GET /v1/media/<id>` and MCP `generate_image`/`generate_video`, and render the `Popup` login flow (Mac instance only).

## Review fixes (2026-12-07)

- SSRF: `url_host` handles bracketed IPv6 and `userinfo@`; every redirect hop re-checks the literal address before dialing (the DNS resolver does not run for IP literals).
- Stream: text that arrives before `answered_model_id`/`label` goes through `gate_buffer` when tools or `response_format: json_object` buffer the turn.
- Tool bridge: trailing-comma repair is UTF-8 safe.
- Login CDP: the 2 s read bound covers the frame header, extended length and payload.

## Manual rotation (2026-12-07)

`POST /api/admin/accounts/{id}/rotate` runs the same two rotation paths as the schedule (`/RotateCookies`, then the `RotateCookiesPage` iframe for SIDCC), skipping the 60 s sentinel gate; the new jar is saved through `CredentialSink`.

## Versioned model ids (2026-12-07, v0.1.6)

The registry entry's category holds the short tier name ("Carbon") and its description (`md[12]`, else `md[2]`) the versioned product name ("4 Carbon"). As in gsb `registryModelNames`, the versioned spelling is the id (`gemini-4-carbon`, `gemini-4-neon`, `gemini-4-hydrogen`, `gemini-adapts-to-your-needs`) and the category name (`gemini-carbon`, `gemini-auto`), the display slug and `gemini-<registry id>` stay aliases, so ids from 9router and omp (PRD §6.1) resolve. The auto tier counts as a router tier through its aliases. Found during the M5 cut-over: before the fix `gsb/gemini-4-carbon` answered `model_not_found`. Tests `catalog::tests::registry_names_follow_gsb_versioned_ids`, `a_versioned_entry_parses_and_still_matches_its_short_name`, `the_auto_tier_stays_a_router_tier_under_its_versioned_name`.

## Paused accounts and stock apologies (2026-12-07, v0.1.7)

- The rotate job only rotates accounts in the live set the server passes through `retain_accounts` (enabled accounts); a paused or deleted account is dropped at the next rebuild. Before v0.1.7 it rotated every account it had loaded, paused or not. During the M5 cut-over on bbserver that rotated three jars gsb was also using (pengujilabs1, restutzy7, stokml7654); Google then refused gsb's rotation with HTTP 401 "re-login required" from 09:55 UTC. Restoring the newer jars from OneBridge into gsb brought all four accounts back to HTTP 200 rotations at 10:12–10:14 UTC. Test `the_rotation_job_skips_an_account_the_server_dropped`.
- Stock apologies (`canned.rs`, ported from gsb `parser.go`): a reply that equals or starts with one of the known phrases (at most 200 characters), or contains one of the "anywhere" phrases (at most 400 characters), is an error, not an answer. When no tools or JSON mode buffer the turn, the stream holds text only while it is, or may still become, such a phrase (the 200/400-character limits are matching caps, not a hold length; a normal answer is held for a few characters), and ends with `Kind::Upstream` / `upstream_error_reply` / 502 before any delta, so the router fails over. Since v0.1.23 it pauses that account+model for a fixed 60 s instead of a ladder step (`docs/behavior/router.md`, "Routing batch"). A real answer is released at its first byte that cannot be an apology. gsb's regular-expression matcher is not ported. Tests `a_canned_apology_fails_before_any_delta`, `an_apology_split_over_frames_still_fails`, `a_real_answer_after_a_held_prefix_streams_normally`, `canned::tests::*`.
- Not verified: why OneBridge got stock apologies from all four accounts during the cut-over while gsb, on the same jars, got them only now and then. The request envelopes compared equal. One known gap: gsb `ComputeCapacity` also maps tier flags 21/22 (field 13), capacity 115 (→ 4) and 16/106 (→ 3); OneBridge maps only 8/19 (→ 2). Until that is settled the Gemini provider stays off on bbserver (`ONEBRIDGE_PROVIDERS` leaves out `gemini`) and 9router's `gsb` node still points at gemini-stealth-bridge.

## Parity pass (2026-12-08, v0.1.8)

- Capacity: the full gsb `ComputeCapacity` (`models.go:329`): tier 21 → (1, field 13), tier 22 → (2, 13), cap 115 → (4, 12), tier 16 or cap 106 → (3, 12), tier 8 or cap 19 → (2, 12), else (1, 12). Before this an account with cap flag 115 sent capacity 2 where gsb sends 4. That is a candidate cause of the stock apologies seen in the cut-over, not a proven one. Test `compute_capacity_maps_every_gsb_tier_and_cap_flag`.
- Query and `_reqid`: keys are sorted and encoded like Go `url.Values.Encode`; `_reqid` starts at `100000 + nanos % 800000` and steps by 100000 (gsb `client.go:141,1672`).
- Each account has its own HTTP/2 client with gsb's Chrome 150 header orders (navigate, iframe, CORS) and TLS settings; rotation requests send the full client-hint set. No live TLS handshake was compared.
- Bootstrap: an `/app` page without `SNlM0e` rotates cookies once and retries (a rotation 429 is `RateLimit`). The push id (`qKIAYe`/`q2k`) and `Ylro7b` context are sent on uploads. batchexecute `["er", code]` and error extensions use the RPC code table. Set-Cookie is absorbed from batch and usage calls. A stream Auth/1016 verdict drops the cached `at` token.
- Video polling sends `source-path=/app/<cid without c_>` (or `/u/N/app/<cid>`), retries transient failures and stops on Auth/RateLimit. This removes the video row from "Not verified".
- Still open: tool calls are emitted once the envelope is complete; the continuation cache is memory-only; whether the stock apologies are gone needs a live run (Gemini stays off on bbserver until then).

## Latency and stability pass (round 5, 2026-12-08, v0.1.10)

- The `/app` token and the `otAQ7b` catalog are fetched once per account at a time (single flight, as gsb's `bootMu`): concurrent cold chats share one bootstrap and one catalog call. Test `concurrent_cold_chats_share_one_bootstrap_and_catalog_fetch`; `a_cold_chat_pays_three_round_trips_and_a_warm_one_pays_one` records the round trips.
- A `gemini_warm` job (every 5 min) refreshes a stale token and catalog off the chat path (gsb `PrewarmXSRF`, `EnsureModels`); a catalog another request refreshed while the job waited is reused, not fetched again. Tests `the_warm_job_refreshes_a_stale_catalog_and_a_fresh_one_costs_nothing`, `a_stale_catalog_costs_a_round_trip_unless_the_warm_job_ran`, `the_warm_job_reuses_a_catalog_refreshed_while_it_waited_for_the_lock`.
- Jar safety for the warm and rotate jobs: they do nothing until the server has published the routed (live) set, and they re-read that set right before each account, so an account paused while a job runs is never touched (its jar may be shared with gemini-stealth-bridge). Tests `the_warm_job_touches_no_jar_before_the_live_set_is_known`, `the_rotation_job_touches_no_jar_before_the_live_set_is_known`, `the_warm_job_rechecks_the_live_set_before_each_account`, `the_rotation_job_rechecks_the_live_set_before_each_account`, `the_rotation_job_skips_an_account_the_server_dropped`.
- Live: the Mac has no Gemini account and the provider stays off on bbserver, so there is no live latency cell.

## bbserver cut-over (2026-12-08, v0.1.13)

- gemini-stealth-bridge is stopped and disabled on bbserver (backup `~/gsb-backup-20261208-gsb-cutover.tgz`, folder kept until 2026-12-21). Only after that were its four accounts imported active (`onebridge import --from gsb --activate`) and `gemini` added to `ONEBRIDGE_PROVIDERS`, so the two never rotated a jar at the same time.
- 9router's `gsb` node is recreated with its old id `openai-compatible-chat-gsb` and prefix `gsb`, pointing at `http://127.0.0.1:20140/p/gemini/v1` with the OneBridge key in `~/apps/onebridge/9router-key`, so `gsb/<model>` ids from omp keep working and 9router's usage history stays on the same node id.
- Catalogs differ per account: `gemini-4-neon` is only in the catalogs of badrylabs and pengujilabs1, and restutzy7 has no `gemini-4-carbon`. A model missing from one account's catalog now returns `Kind::Conversation` (`model_not_found`, 404): the router tries the next account without cooling this one or spending an attempt. Before v0.1.13 it was `Kind::Unsupported` and ended the request on the first account that lacked the model. An empty catalog stays `Kind::Upstream`. When every account misses, the client gets 404 `model_not_found`. Tests `a_model_missing_from_this_accounts_catalog_is_a_per_account_refusal`, `http.rs::a_catalog_miss_on_every_account_is_a_404_model_not_found`.
- `gemini-4-neon` answers stock apologies (502 `upstream_error_reply`) on both accounts that have it. It failed the same way through gsb (9router usage for 2026-12-03: 7 requests, 7 errors), so this is upstream behaviour for those accounts, not a OneBridge regression. Carbon and hydrogen answer.

## Latency pass (round 6, 2026-12-08, v0.1.14)

- Stage marks (`ob_core::stages`): `prepared_ms`, `headers_ms`, `first_frame_ms`, `first_text_ms`, `released_ms`, from the provider call's start, land on `request.commit` (see `server.md`). Reading them: `prepared_ms` = token, catalog and uploads; `headers_ms - prepared_ms` = connect, TLS and Google's time to headers; `call_ms - headers_ms` = the Set-Cookie save on the request path; `first_frame_ms - call_ms` = Google's time to the first frame; `first_text_ms - first_frame_ms` = thinking before text; `released_ms - first_text_ms` = OneBridge's gates. Test `a_served_turn_marks_every_latency_stage`.
- Every frame whose cumulative text or thoughts grew is reported as upstream progress, so the router's first-byte budget restarts while a gate holds text (`router.md`, Gemini latency pass). Test `stream::tests::held_tool_turn_text_is_reported_as_upstream_progress`.
- Every JSPB line of a network chunk is handled. Before, a chunk's lines were handled only up to the first one that produced an event, so when the last two frames shared a chunk the rest of the answer and the done marker were lost (truncated answer, then a post-commit 502 `incomplete_upstream_response`). Test `stream::tests::two_frames_in_one_chunk_are_both_handled`.
- Checked and kept: `/app` bootstrap is cached per account (20 min, single flight, warmed every 5 min); one pooled client per account and egress (idle 90 s, so a request after 90 s idle pays a new TLS handshake); the second turn of a conversation reuses the Gemini conversation; a cold per-account catalog miss costs one ~640 ms fetch and the warm job keeps it warm.
- Live on bbserver after v0.1.14 (2026-12-08 14:04 UTC, stream "Reply with OK."): OneBridge's own share is small. `prepared_ms` is 0 ms warm and up to 1.2 s cold, `headers_ms` 0.4–3.2 s, and the gates add 0 ms (`released_ms` = `first_text_ms`). The wait is Google's time from headers to the first frame (3–18 s). The `upstream_first_byte_timeout` seen in the run carried only `headers_ms` and no frame, so it was a real upstream stall, not text held by a gate. Stalls and stock apologies cool the account for that model; with restutzy7 lacking carbon, a short burst left every account cooling, and the client got 429 `account_cooling` (no longer 404).


## Faster first text on tool turns and the cooling wait (v0.1.21)

- **Early prose on tool turns.** A tool turn's reply is buffered until 2000 bytes so a tool envelope or a refusal never reaches the client as text. Since v0.1.21 plain prose may stream before that gate. It is checked again on every frame and allowed only while (1) the request does not require a call (`tool_choice: required` or a forced function holds everything, because a reply without a call is a retryable error), (2) the whole text so far opens as prose (`toolbridge::opens_as_prose`: more than 320 bytes, no leading whitespace, bracket, fence or thought marker, and no `tool` or `function` word anywhere; every tool marker and refusal pattern needs one of those words), and (3) the last 512 bytes (`EARLY_TAIL`) stay held back. Nothing from a code fence on streams before the turn ends. When the turn finishes, only the part after what already streamed is sent, so a stripped budget line or multi-byte text is neither skipped nor repeated.
- **Cost and limit.** Plain prose starts after about 512 bytes instead of 2000. A refusal that starts more than about 512 bytes into the prose cannot be retried any more (the earlier prose already reached the client), and a budget line that already streamed cannot be taken back.
- Tests in `src/stream.rs`: `a_required_tool_choice_never_streams_prose_early` and the early-release, late-refusal, `finish_buffered` alignment and `opens_as_prose` word-guard tests.
- **Cooling wait.** Catalogs differ per account (tier). `Provider::account_supports_model` now reports an account unsupported only when its known catalog lacks the model and a sibling's known catalog lists it. Before, such an account counted as a candidate: with the siblings cooling and it busy, a request queued up to the 30 s queue wait, got a catalog miss and then 429 `account_cooling` (22.7 s on average, 42 s at most, on bbserver). Now the cooling answer comes at once with `Retry-After`. An account with no known catalog, or a model nobody lists, stays a candidate, so `404 model_not_found` and the health sweep are unchanged. Tests `ob-router/tests/cooling_wait.rs`. Known gap: a request that already queued on an account which starts cooling while it waits is still sent to that account.
- **Warm connections (v0.1.21).** The `wreq` client keeps idle connections 300 s with TCP keep-alive; `wreq` 0.16.5 does not expose HTTP/2 keep-alive pings. Its client cache key includes the egress connection epoch (see `router.md`).

## Cookie jar safety and warm-ahead (v0.1.23)

Live bbserver, 3 days before: 14 × `credential.save_failed` "rotated gemini cookies could not be saved", all for account id `pending`, and 18 × `account.expired` "gemini cookie rotation was rejected" on two accounts that stayed active.

- **Verify keeps the rotated jar.** Adding or re-logging an account verifies it under a temporary id `pending-<uuid>`. `/app` may rotate the pasted cookies; the provider now saves nothing for a `pending-*` id, hands its current jar back through `Provider::verified_secret`, and drops the temporary state. The server stores that jar instead of the pasted one, so the stored `__Secure-1PSIDTS` is the live one. Tests `verify_keeps_the_rotated_jar_and_saves_nothing_for_pending`, `ob-server/tests/verify_secret.rs`.
- **A rebuild no longer reverts the jar.** After each successful save the provider remembers the saved secret; `sync` (run on every router rebuild) replaces the live jar only when the stored credential really changed (re-login or import, a different session identity), and keeps the tokens and the catalog. Before, any admin change replaced the live jar with the store copy (stale when the last save failed or was still in flight) and wiped the catalog, which made every account a candidate for every model again. Test `a_router_rebuild_keeps_the_live_jar_tokens_and_catalog`.
- **No lost cookie updates.** `/app`, the catalog fetch and the rotate job apply only the `Set-Cookie` changes they received to the current jar under the write lock, instead of writing back a whole copy taken before the network call. Test `a_rotation_during_bootstrap_is_not_overwritten`.
- **Saves are off the request path.** One background saver per account holds the newest jar; the request path hands it over and goes on. A failed save stays pending and is retried on the next warm tick. Test `a_slow_credential_save_does_not_delay_the_stream` (a 1.5 s save no longer delays the stream).
- **Warm-ahead.** `gemini_warm` renews the `/app` token and the catalog once their age passes TTL − 2 × `warm_every` (config `warm_every`, default 5 min), and creates state for every live account, so requests after expiry or a restart no longer pay `/app` and `otAQ7b` inline (live `prepared_ms` p95 was 568 ms). The job never calls StreamGenerate. Test `the_warm_job_renews_tokens_before_expiry`.
- Measured, not changed: Gemini's first frame takes 8.7 s p50 and 26 s p95 after headers that arrive in 0.56 s, and `released_ms == first_text_ms == first_frame_ms`, so the text gate adds nothing; that wait is Google's.

## Default thinking effort (v0.1.24)

Owner question 2026-12-10: where to set Gemini's default effort; it was fixed at medium. Spec: `docs/specs/key-model-access.md` §7.

- `provider.gemini.settings.default_effort` is `low`, `medium` or `high`. It sets the thinking level only when the client sends no `reasoning_effort` and no `@think=` suffix; a level the model does not advertise falls back to the model's default.
- Set it in Providers → Gemini → Configure → Routing → Default effort, or with `PATCH /api/admin/providers/gemini {"settings": {"default_effort": "high"}}`. Any other value → 400 and nothing is saved. The admin provider JSON shows `medium` until it is set.
- It applies at once (`Provider::apply_settings`) and after a restart (`serve.rs` applies the stored settings when it builds the provider).
- Per request a client still chooses: `reasoning_effort` (`xhigh` and `max` map to high) or a model suffix such as `gemini/gemini-4-carbon@think=high`.
- Tests: `the_configured_default_applies_only_without_a_client_effort` (unit), `the_default_effort_setting_sets_the_thinking_level_without_a_client_effort` (the level in the `x-goog-ext-525001261-jspb` header), `gemini_default_effort_shows_medium_and_takes_only_known_levels` (admin API).

