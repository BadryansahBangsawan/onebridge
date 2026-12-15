# Command Code provider behaviour

Copied from `CommandCode-Bridge` (Go) into `crates/providers/commandcode`. Each row names the old bridge source and the test that pins it.


| Quirk implemented | Source (old bridge) | Test that pins it |
|---|---|---|
| `POST /alpha/generate`, headers `Authorization: Bearer`, `Content-Type`, `X-Cli-Environment: production`, `X-Command-Code-Version: 1.26.0`, fresh `X-Session-Id` UUID per request | `commandcode.go:20-21, 74-90` | `request_carries_the_old_bridge_headers_and_envelope` |
| Envelope `{config{workingDir,date,environment,structure,isGitRepo,currentBranch,mainBranch,gitStatus,recentCommits}, memory, taste, skills, permissionMode:"standard", threadId, params{model,messages,stream,system,max_tokens,temperature,top_p,reasoning_effort,tools}}`; `threadId` new UUID per request; UTC date | `openai_request.go:57-190` | `request_carries_the_old_bridge_headers_and_envelope`, `request::tests::*` |
| Message translation: system/developer joined with `\n\n` into `params.system`; user text blocks; assistant `tool-call` blocks (`toolCallId`, `toolName`, input object); tool → `tool-result` with `output{type:"text",value}`; only function tools; `input_schema` defaults to `{"type":"object"}` | `openai_request.go:63-170` | `system_messages_join_into_one_system_prompt`, `assistant_tool_calls_become_tool_call_blocks`, `tools_are_function_schemas` |
| `max_completion_tokens` wins over `max_tokens` | `openai_request.go:128-132` | `request::tests::max_completion_tokens_wins_over_max_tokens` |
| Per-account model allowlist: exact name first, then alias, alias rewritten to upstream name; unselected/empty set → 400 `invalid_request` “model is not enabled for this account”, no upstream call, no model names leaked | `commandcode.go:245-280` | `alias_is_rewritten_to_the_upstream_model`, `unselected_or_missing_models_never_reach_upstream` |
| Model/alias charset: old regex is relaxed; `:` allowed (PRD §5.6.1 decision), whitespace/control still rejected | `auth.go:36-37` (old restriction removed) | `credential::tests::model_set_validation_and_alias_resolution` |
| Plan presets go 7, goat 6, pro 5, team 4, max-10x 3, max-20x 2, provider 1, unspecified 0; `priority_override` 1–10 wins; legacy `priority` only when no `plan`; unknown plan/priority → 400 `invalid_routing`; account `priority` used when no plan/override | `auth.go:31-35, 53-150` | `credential::tests::plan_presets_match_the_old_bridge`, `override_beats_plan_and_legacy_priority_only_without_plan`, `invalid_plan_or_priority_is_a_routing_error` |
| Key must start `user_` and be longer; wrong `type` is another provider | `auth.go:103-118` | `key_must_look_like_a_command_code_key`, `unrelated_credential_type_is_rejected_without_leaking_the_key` |
| NDJSON events: `text-delta` (text or delta), `reasoning-delta`, `tool-input-start/delta/end`, `tool-call` (dedupes an incremental call and normalises input to compact JSON), `finish-step` (records finish reason/usage), `finish` (usage from `totalUsage` else `usage`), `error` (never content), unknown types ignored, `data:` prefix and `[DONE]` tolerated | `openai_response.go:232-360` | `stream::tests::*`, `text_fixture_streams_start_deltas_usage_done`, `reasoning_fixture_keeps_reasoning_separate_from_content`, `tool_fixture_deduplicates_the_final_tool_call`, `upstream_error_event_never_becomes_content` |
| Usage mapping: inputTokens→input, outputTokens→output, inputTokenDetails.cacheReadTokens→cached, outputTokenDetails.reasoningTokens→reasoning; `Usage` event only when `stream_options.include_usage` | `openai_response.go:351-390` | `usage_is_absent_unless_requested`, `stream::tests::text_stream_maps_deltas_usage_and_done` |
| Finish reason: `tool-calls|tool_calls`→ToolCalls, `length|max_tokens|max-tokens|max_output_tokens`→Length, else Stop | `openai_response.go:392-403` | `stream::tests::reasoning_usage_and_length_finish_are_mapped` |
| Protocol errors: malformed line, >8 MiB event, EOF before terminal → `Kind::Upstream` code `protocol_error` | `openai_response.go:10, 105-160` | `malformed_and_premature_streams_are_protocol_errors`, `stream::tests::malformed_oversized_and_premature_streams_are_protocol_errors` |
| Failures before the first byte: 401 → Auth `invalid_credentials`, 403 → Upstream `upstream_forbidden`, 429 → RateLimit `upstream_rate_limited`, other → Upstream `upstream_error`, original status kept; credential never in message | `commandcode.go:287-300` | `upstream_status_maps_to_router_kinds` |
| Catalog `GET /provider/v1/models`: trims/dedupes/sorts ids, invalid or empty catalog is an error; `models()` returns only selected models (alias as id), uses live context length, keeps selected models when live lookup fails | `models.go:15, 40-110` | `catalog_enriches_selected_models_and_keeps_them_on_failure`, `account_without_models_exposes_none_and_calls_nothing`, `catalog::tests::*` |
| Drop of the client stream closes the upstream request | PRD §5.5 / old bridge closes host stream | `provider_contract_passes` (`drop_closes_upstream`) |
| Contract: Start → Delta/Reasoning/ToolCall* → Usage? → Done | `ob_core::testkit::contract` | `provider_contract_passes` |

OneBridge differences from the old bridge (PRD §6): `n != 1`, `response_format`, and `stop` are rejected before any request with `Kind::Unsupported` / code `unsupported_input` (the old bridge silently ignored them). Test: `unsupported_features_are_rejected_before_upstream`.


Also different: model and alias ids may contain `:`. `quota()` is empty for now (the old bridge has no quota endpoint). Accounts are added by API key, import, or (since v0.1.21) a browser login; see "Login with Command Code" below.

## Review fixes (2026-12-07)

- Upstream 400 and 422 map to `Kind::BadRequest` (`invalid_request`), so a bad client payload does not fail over or cool the account (`tests/commandcode.rs::upstream_status_maps_to_router_kinds`).
- Key check (`check_credential`, 2026-12-07): the catalog endpoint is public (200 with no key), so it proves nothing. An empty `POST /provider/v1/chat/completions` with the key answers 401 for a bad key before body validation and 400/422/429 for a good one; 401/403/5xx are errors, anything else is accepted. `catalog()` returns the full upstream list; a key added from the dashboard starts with every catalog model selected. Tests `check_credential_reads_401_as_a_bad_key_and_a_body_error_as_accepted`, `catalog_returns_every_model_and_rejects_a_catalog_error`.
- `account.proxy_url` is honoured per account for chat and catalog; an invalid URL is `Kind::Upstream` + `bad_proxy` and never falls back to direct (`an_invalid_account_proxy_never_falls_back_to_direct`).
- A `role: tool` message without `name` takes `toolName` from the earlier assistant `tool_calls` entry with the same `tool_call_id` (`request::tests::tool_result_names_resolve_through_the_tool_call_id`).
- Upstream refusal text (2026-12-07): on a non-2xx answer the error body's message (for example "insufficient credits", "MODEL_NOT_IN_PLAN") is appended to the error, capped and with the API key redacted; kind, code and status mapping stay the same, except credit exhaustion: since v0.1.8 it is `Kind::Quota` with code `insufficient_credits` (400/402), so only that account and model cool down and `:free` models keep working. A key without credits gets this on paid models while `:free` models still answer.

## Parity pass (2026-12-08, v0.1.8)

- Credit exhaustion is `Kind::Quota` / `insufficient_credits`; the account check sends the old bridge's headers.
- The NDJSON stream always yields usage, tool names missing on `tool-result` are back-filled from the assistant's `tool-call`, and stream errors are redacted.
- Account secrets saved from the old dashboard (models as plain strings, empty aliases, `null` priority) are accepted.
- Routing (router hooks, see `router.md`): an account only serves the models it enabled (`Provider::account_supports_model`); a model no account enables is 400 `invalid_request` with no upstream call. The provider defaults to `Strategy::Priority` with concurrency 4, and an account without its own priority gets its plan preset (Go 7, GOAT 6, Pro 5, Team 4, Max 10x 3, Max 20x 2, Provider 1) through `Provider::account_priority`. Adding a key stores a priority only when the owner gave one; the plan preset is derived at routing time and never saved as an override (`ob-server/tests/http.rs::a_command_code_key_is_checked_and_gets_an_initial_model_set`). Tests `router_filters_by_account_allowlist_uses_plan_priority_and_cools_only_paid_model`, `router_uses_provider_plan_priority_when_the_account_priority_is_unset`.

## Catalog before the first key (2026-12-08, v0.1.9)

- With no Command Code account the provider publishes the old bridge's bundled list (`CommandCode-Bridge/internal/modelsnapshot/snapshot.json`, 55 models, byte-identical copy in `crates/providers/commandcode/src/snapshot.json`) through `Provider::static_catalog()`, so the dashboard card is not empty. Since round 6 (v0.1.14) client lists (`/p/commandcode/v1/models`, `/v1/models`) show a model only after it passed the health sweep, so they stay empty until an account exists and a check passes. Test `ob-server/tests/commandcode_e2e.rs::the_catalog_is_on_the_dashboard_before_any_account_exists`.
- The first catalog sync from a real account replaces the snapshot on that same sync: the store remembers that the rows came from the static list (`settings['catalog.<provider>.source']`) and drops ids the account does not list. Account-to-account syncs keep the two-missed-syncs grace. Tests `ob-store/tests/store.rs::account_sync_replaces_static_snapshot_immediately_while_account_syncs_keep_grace` and `commandcode_e2e.rs::a_pasted_key_is_verified_seeds_models_and_serves_chat_with_the_old_bridge_headers` (whole API-key path: add by key, verify, seed models, chat with `Authorization: Bearer`, `X-Cli-Environment`, `X-Command-Code-Version`, `X-Session-Id`).
- Until v0.1.21 Command Code was API key only (`user_…`). Since v0.1.21 it also has a browser login; see "Login with Command Code".

## Latency and stability pass (round 5, 2026-12-08, v0.1.10)

- Audit only, no code change: error bodies and the catalog read were already bounded by size and idle timeout, and the catalog is not on the chat path (the router reads its in-memory copy). (There was no login flow at the time; v0.1.21 added one.)
- Live: no API key was configured at measurement time, so there is no live latency cell.

## Login with Command Code (v0.1.21, posted form since v0.1.28)

`crates/providers/commandcode/src/login.rs` implements `Loginer` the way the Command Code CLI signs in.

- Flow: the dashboard starts a login (`POST /api/admin/login/start`, provider `commandcode`). The provider binds `127.0.0.1` from port 5959 upward (20 tries, like the CLI) and opens `https://commandcode.ai/studio/auth/cli?callback=http://127.0.0.1:<port>/callback&state=<state>&mode=redirect` in the browser of the machine running OneBridge.
- Answer: Command Code's page posts a hidden form (`application/x-www-form-urlencoded` with `apiKey`, `userId`, `userName`, `keyName`, `state`, or `error`) to that callback. Before v0.1.28 OneBridge expected those values in the address, so the sign-in never finished. The callback takes only a POST to `/callback`: another path is 404, another method 405, another content type 415, a body over 64 KiB 413; a request has 5 s to arrive.
- Only on a host with a browser: the form goes to the loopback address of the machine whose browser is open, and the address bar never shows the key, so there is nothing to paste back. Without a browser on the host (`browser_login: false`: bbserver, a dashboard through the tunnel) `start` is refused and the dashboard offers the API key alone. Before v0.1.28 such a host asked for a pasted address that Command Code never shows.
- State: 256-bit random, compared in constant time. A wrong state is answered 400 (`login_state_mismatch`) and the attempt stays open.
- One result per attempt: a repeat submit is answered 410. The listener closes 2 s after the result.
- Lifetime 5 minutes (`login_ttl`); after it the attempt shows `expired` (`login_timeout`). The dashboard can cancel (`DELETE /api/admin/login/{id}`), which closes the listener and the browser window it opened.
- Errors: `error=access_denied` is `login_denied`; any other upstream error is `login_failed` with only a sanitised code. A key that is not `user_…` is `login_malformed`; a callback without `userId` is `login_identity_missing`.
- Saving: the key goes through the same check as a pasted key (`check_credential`, then the catalog seeds `meta.models`). A rejected key finishes the login `failed` with `credential_rejected` and nothing is stored. The account identity is the upstream `userId`, so a second login of the same user replaces the key of the existing account instead of adding one, and keeps the owner's model selection. Re-login of a chosen account ("Sign in again") fails with `identity_mismatch` when the account belongs to another user than the one who signed in. An account saved from a pasted key has no user yet: its re-login binds it to the user who signed in, unless another account already holds that user (`identity_in_use`), so there is one account per user. A new login whose account name already belongs to another Command Code account (for example a pasted key) fails with `account_name_taken` and changes nothing. A key on an unsupported plan finishes it with `plan_not_supported` (next section).
- The login state reports `identity` and `identity_bound` so the dashboard can say "Now signed in as <identity>".
- Secrets: the key is stored only in the sealed secret column, never in meta, logs, events, error text or the callback page (`Cache-Control: no-store`, `Referrer-Policy: no-referrer`).
- `GET /api/admin/capabilities` lists `commandcode` in `login_providers` only when the request may open a browser on this host.

Tests: `crates/providers/commandcode/tests/login.rs` (`local_sign_in_opens_the_url_and_takes_the_posted_form_callback`, `a_finished_sign_in_closes_the_loopback_callback_after_a_short_grace`, `a_callback_for_another_state_is_refused_and_the_attempt_stays_open`, `get_on_the_callback_is_refused_with_method_not_allowed`, `a_callback_form_must_be_a_small_urlencoded_body`, `a_denied_form_ends_the_attempt_denied`, `an_attempt_expires_after_its_ttl`, `a_callback_without_a_command_code_key_or_user_is_rejected_without_echoing_it`) and `crates/ob-server/tests/commandcode_e2e.rs` (`capabilities_list_commandcode_only_on_a_host_with_a_browser`, `a_command_code_sign_in_has_no_paste_back_address_to_complete`, `a_command_code_login_is_verified_saved_and_a_second_login_of_the_same_user_replaces_the_key`, `a_login_whose_key_fails_the_check_saves_nothing_and_leaks_nothing`, `a_denied_command_code_login_ends_failed_without_an_account`, `a_re_login_of_a_pasted_json_account_keeps_models_and_plan_and_binds_the_user`, `a_re_login_of_a_pasted_bare_key_seeds_the_catalog`, `a_re_login_as_a_user_another_account_holds_is_refused`, `a_first_login_named_like_a_pasted_account_fails_clearly_without_a_duplicate`).

## The Go plan is refused upstream (v0.1.28)

Command Code answers a Go plan key with 403 `upgrade_required`: that plan works only inside Command Code itself. OneBridge does not work around it; it says so and stops calling the account.

- The refusal becomes `Kind::Auth` with code `plan_not_supported` and "This Command Code plan works only inside Command Code. OneBridge needs the GOAT plan or above." An `upgrade_required` about an out-of-date client keeps its upstream message and is not a plan problem.
- The account expires with that reason, so the next request goes to another account without calling it again, until its key is replaced or tested again.
- Adding such a key, or signing in with it, answers 400 `plan_not_supported` and stores nothing.
- The `go` routing preset (7) stays for imported accounts, but such an account cannot serve a request.

Tests: `commandcode.rs::go_plan_refusal_is_a_plan_problem_that_takes_the_account_out_of_rotation`, `::an_outdated_client_upgrade_required_keeps_its_upstream_message`, `commandcode_e2e.rs::a_go_plan_key_is_refused_with_a_plan_explanation_and_stores_nothing`, `::a_plan_refusal_leaves_the_account_expired_and_never_calls_it_again`.
