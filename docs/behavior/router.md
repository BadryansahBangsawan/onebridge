# Router behaviour (`ob-router`)

The router resolves a model id to a provider, picks an account, admits the request through the per-account gates, and fails over until the commit point. Each row names where the behaviour came from and the test that pins it.

## Contract for `ob-server`

- `chat` returns only after the **commit point**: the first **content** event (a delta, reasoning or tool call), or `Done(Length)`. `Usage` or any other `Done` before any content is an empty answer (`upstream_empty_stream`) and fails over. A length stop with no text is an answer: a thinking model spent the whole `max_tokens` on reasoning the upstream did not stream (round 8, test `failover.rs::a_length_stop_without_text_is_an_answer_not_an_empty_stream`). All failover happens inside `chat`; errors before commit are `Err(ChatError)` and map to the JSON status via `ChatError::http_status()`. Send HTTP headers only after `chat` returns.
- `Routed.stream` replays `Start` then the commit event, then forwards the rest. A post-commit upstream error is forwarded as the last item and ends the stream; no account switch.
- Dropping `Routed.stream` drops the provider stream (cancels the upstream) and releases the account's concurrency permit.
- Local gate rejections are `Kind::RateLimit`, codes `rpm_limit` / `account_busy`, with `retry_after`; they never change account health.
- No candidate: `Kind::Auth` + `no_active_account` (all expired/quarantined/paused/leased); quota → `Kind::Quota` + `quota_exhausted` with retry-after; internal cooldown → `Kind::RateLimit` + `account_cooling` with retry-after; filter mismatch → `Kind::BadRequest` + `scope_denied`; provider not registered → `Kind::Unsupported` + `provider_not_available`. A paused Antigravity lane answers `Kind::Capacity` + `lane_paused` (503) from the provider before any network call.
- Strict mode (`ProviderPolicy::passthrough = false`) rejects with code `model_not_found`; M1 has no store setting, so the default is passthrough and the server must map that code to 404 when it wires strict mode.
- `ob-server` should fill `ChatRequest.conversation_key` for session affinity; without it every request follows the strategy.

## Behaviour

| Quirk implemented | Origin | Test |
|---|---|---|
| `/v1` accepts `<provider>/<model>`, splits at the first `/` (model may contain `/` and `:`), and maps legacy prefixes `gsb/→gemini`, `fpi/`+`fp/→freepi`, `ofm/→free`, `cmc/→commandcode`; prefix table is configurable | PRD §5.9, §6.1; 9router-go `resolveModelEntry`/`wireModelForNode` behaviour described in PRD | `resolve.rs::canonical_ids_and_legacy_prefixes_resolve`, `prefixes_can_be_configured` |
| `/p/<provider>` keeps the bare upstream id (9router strips the node prefix); gsb aliases at `/p/gemini` remain raw for M2 | PRD §5.9 last paragraph | `resolve.rs::compatibility_route_keeps_the_bare_upstream_id` |
| Malformed ids: `model_required`, `model_prefix_required`, `unknown_provider` | PRD §6 error envelope; new routing input | `resolve.rs::malformed_and_unknown_ids_fail_loudly` |
| `rotate` default, round-robin cursor per provider; admission advances the cursor | gsb `internal/server/accounts.go:1402` (`rotate`), `:1408` (`rotateIndex`) | `selection.rs::rotate_is_the_default_and_alternates` |
| `lru` orders by last served time | gsb `config.go:278` (`BRIDGE_ACCOUNT_STRATEGY` accepts `lru`) | `selection.rs::lru_picks_the_account_used_longest_ago` |
| `fill-first`: configured account order, recent failure demoted, idle account ahead of a busy one (borrow); a success clears the demotion and the cooldown ladder step | gsb `accounts.go:1048` (`isAccountBusy`), `:1126` (`rankedReadyAccount`), `:1363` (`fillFirstFailCooldown`), `:1381` (`accountRanks`) | `selection.rs::fill_first_sticks_to_the_primary_while_it_is_idle`, `fill_first_borrows_an_idle_account_when_the_primary_is_busy`; `failover.rs::a_success_clears_the_fill_first_demotion` |
| FreePi default `fill-first` with borrow | PRD §5.9 owner decision 2026-12-07; `ProviderPolicy::for_provider("freepi")` | same fill-first tests (policy flow pinned by `gates`/`selection` helpers) |
| `priority`: highest `Account.priority` first, round-robin inside the tier (`Go 7 … Provider 1` is store data) | CommandCode `auth.go:31` (`planPriorities`), `:58`; PRD §5.9 | `selection.rs::priority_serves_the_highest_priority_tier_and_round_robins_inside_it` |
| Session affinity (soft): for providers without `conversation_affinity`, the account that served the conversation ranks first, 30m TTL; no queueing, no exclusivity. FreePi uses the hard pin in "Latency and stability pass (round 5)" below | gsb `accounts.go:1058` (`hasSessionCacheHit`), `cache.go:20` (`sessionCacheTTL`) | `selection.rs::a_conversation_sticks_to_the_account_that_served_it` |
| RPM token bucket per account, consumed atomically with the concurrency permit | PRD §5.9 gate row; gsb account rate limit | `gates.rs::rpm_bucket_limits_per_account_and_refills`, `concurrent_admissions_never_overspend_the_rpm_bucket` |
| Concurrency semaphore with bounded queue (max waiters, one shared deadline); 429 + retry-after on timeout/full queue | PRD §5.9; FreePi `freepi-bridge/src/bridge.rs:645` (`timeout(state.queue_wait, gate.acquire_owned())`), `:852` (`FREEPI_MAX_INFLIGHT`) | `gates.rs::a_queued_request_runs_when_the_slot_frees`, `queue_wait_timeout_is_a_429_with_retry_after`; `selection.rs::retry_after_of_a_full_queue_is_reported` |
| `min_interval` between request starts per account; request waits inside the queue budget, then 429 | PRD §5.9 antigravity 1.5s; gsb pacing equivalents | `gates.rs::min_interval_blocks_a_second_start_until_it_elapses` |
| Concurrency-1 providers try idle accounts before queueing | PRD §5.9 | `selection.rs::fill_first_borrows_an_idle_account_when_the_primary_is_busy` |
| Commit point = first content event (delta, reasoning, tool call); pre-commit failure fails over, post-commit failure is forwarded once | PRD §5.8 step 8 | `failover.rs::reasoning_or_tool_calls_count_as_the_commit_point`, `post_commit_failures_are_forwarded_without_switching_accounts`, `usage_after_the_commit_point_still_reaches_the_client` |
| Cooldown per account+model: ladder 1m→5m→15m→1h→6h→24h; upstream `retry_after` wins; RateLimit clamped 30m; quota reset not clamped; success resets the step | PRD §5.9 cooldown row; gsb `accounts.go:851` (`quotaExhaustionBackoff`), `:1189` (`quotaResetHeaders`) | `failover.rs::a_failure_before_the_first_delta_moves_to_the_next_account`, `the_cooldown_ladder_escalates_per_account_and_model`, `a_success_resets_the_ladder_step`, `rate_limit_resets_are_clamped_to_thirty_minutes`, `quota_resets_are_not_clamped` |
| Auth → account `expired` (account-wide); Banned → `quarantined`; both emitted as `account.status` events, no automatic clear | PRD §5.5 Kind table, §5.9 status row | `failover.rs::auth_and_banned_change_account_status_and_emit_events` |
| Capacity/BadRequest/Unsupported stop immediately; max 3 attempts total; never leaves the filter | PRD §5.5 Kind table, §5.9 failover row | `failover.rs::client_and_capacity_errors_do_not_switch_accounts`, `max_three_attempts_total`; `selection.rs::filter_limits_to_group_or_account_and_denies_scope` |
| Stall tracker: two distinct accounts failing with `Kind::Upstream` in one request → roll back their cooldowns and `last_fail`, return the failure, do not try a third | gsb `accounts.go:1297` (`requestStallTracker`), `:1303` (`recordError`) | `failover.rs::the_stall_tracker_stops_after_two_accounts_and_rolls_back_cooldowns` |
| Dropping the client stream cancels the upstream and frees the slot | PRD §5.5, §5.8 step 8 | `failover.rs::dropping_the_stream_cancels_the_upstream_and_frees_the_slot` |
| Empty upstream stream, including one that sends only `Usage`/`Done`, is `Kind::Upstream` (`upstream_empty_stream`) and fails over; it sets `last_fail` but no per-account+model cooldown (round 5) | new: provider contract says the stream must answer; review fix 2026-12-07 | `failover.rs::an_empty_stream_is_an_upstream_failure_and_fails_over`, `failover.rs::an_answer_with_only_usage_and_done_is_empty_and_fails_over` |
| Adaptive first-byte timeout: the first content event, or new upstream progress the provider reports (round 6), must arrive within 2 × `ModelStats.ttft_p95_ms`, clamped 10–60 s, counted from the start of the attempt and covering the provider call (round 8); without a measurement the provider's own header timeout applies to the call and 30 s from its return to the first content; else the attempt fails over | PRD §5.9 timeout row | `failover.rs::a_stalled_first_byte_times_out_and_fails_over`, `::a_provider_call_that_holds_its_headers_fails_over_at_the_measured_budget`, `::an_unmeasured_model_keeps_a_slow_provider_call`, unit `the_first_byte_budget_is_twice_p95_clamped` |
| A depleted bucket without `reset_at` is `Kind::Quota` + `quota_exhausted` (429, no `Retry-After`), not `no_active_account` | PRD §5.5 | `selection.rs::a_depleted_bucket_without_a_reset_is_quota_not_auth` |
| FreePi credits: regular traffic prefers accounts without positive credits in `meta` (`credit_credits`, `remaining_credits_today`, `credits`); `requires_credits` models only reach accounts with credits, none → `Kind::Quota` + `quota_exhausted`; auto candidates use the same rule | PRD §5.9 FreePi rows | `credits.rs` (3 tests) |
| Quota: `sub:<model>` blocks only that model; account-wide empty bucket blocks unless the catalog model has `caps.flags.free_unlimited = true` | PRD §5.6.1 FreePi `daily_cap` rule (free models keep working) | `selection.rs::quota_buckets_block_only_what_they_cover` |
| Provider `shared_account()` is routable without account rows (free lane) | PRD §5.5 `shared_account` | `selection.rs::a_provider_without_account_rows_uses_its_shared_account` |
| Catalog public ids are `<provider>/<model>`; unknown models route in passthrough (default), strict rejects | PRD §5.6.2, §6 | `selection.rs::catalog_publishes_canonical_ids_and_passthrough_routes_unknown_models` |
| Runtime gates survive an account snapshot refresh (status/fields come from the store) | PRD §5.9 snapshot row | `failover.rs::account_cooldowns_survive_an_account_snapshot_refresh` |
| Local rejections are not upstream failures: no cooldown, no status event, token spent only when admitted | PRD §5.8 steps 6–8 | structurally separated in `Router::chat`/`admission`; concurrency test proves no over-admission |

## Combos, aliases and sticky (M3/M4)

Combo targets resolve to `Target { provider: "combo", model: "<name>" }` and `chat` expands them; `Routed` names the step that served. New API: `set_combos`, `set_aliases`, `set_gone_models`; `Strategy::Sticky` with `ProviderPolicy::reserve` (default 0.05).

| Quirk implemented | Origin | Test |
|---|---|---|
| `combo:<name>` resolves to a chain; unknown/empty combo is `Unsupported` + `combo_not_available`; combos are published in `catalog()` as `combo:<name>` exactly once | PRD §5.9 naming row, §5.6.2 | `combos.rs::a_combo_resolves_and_reports_the_step_that_served`, `an_unknown_combo_is_unsupported`, `combos_are_listed_in_the_catalog_once` |
| `fallback` always starts at the head; `round-robin` starts at the stored cursor and holds it for `stickiness` turns (cursor is in memory) | OFM `src/combos.js:180-260` (`comboChain`, rotation map) | `combos.rs::fallback_always_starts_at_the_head`, `round_robin_keeps_a_step_for_its_stickiness_then_rotates` |
| Nested combos flatten in order with a depth cap of 8 and cycle protection | OFM `src/combos.js:120-175` (`buildComboCatalog` recursion) | `combos.rs::a_nested_combo_is_flattened_in_order` |
| A step failing before the commit point moves on only for Quota/RateLimit/Capacity/Upstream/Auth/Banned (via `ChatError::fails_over_step`); BadRequest/Unsupported stop the chain | PRD §5.5 Kind table, `ob-core/src/error.rs:70` | `combos.rs::a_failed_step_moves_to_the_next_before_the_commit_point`, `capacity_moves_to_the_next_step_and_bad_request_stops_the_chain` |
| An abandoned (pre-commit failed) step is cancelled and drained before the next step starts, bounded at 1 s | PRD §5.9 timeout row | `combos.rs::an_abandoned_step_is_cancelled_before_the_next_one_starts` |
| A step whose `(provider, model)` the catalog marks `gone` (or the owner removed, which the server pushes in the same set) is skipped and emitted as `combo.step_skipped` (`reason: gone`); an unresolvable stored step is skipped with `reason: unresolved` | PRD §5.6.2 combo row | `combos.rs::a_gone_step_is_skipped_and_logged` |
| Attempt budget (`max_attempts`, default 3) is shared by the whole chain; `attempts` counts every account try | PRD §5.9 failover row | `a_failed_step_moves_to_the_next_before_the_commit_point` (`attempts == 2`) |
| Model aliases are accepted as a whole id (`gemini-auto`) and after a provider prefix (`gemini/gemini-auto` → `gemini/gemini-adapts-to-your-needs`); a model alias is not added to the catalog | PRD §5.6.2 aliases row | `aliases.rs::a_model_alias_is_accepted_on_requests`, `aliases_are_not_published_as_extra_catalog_entries` |
| A prefixed id the provider's catalog lists is served as-is; a model alias after a provider prefix applies only to ids that catalog does not know (v0.1.21: the seeded `deepseek-4.1-flash-10-17 → free` alias no longer rewrites FreeCode's advertised id, so the dashboard model test reaches it) | v0.1.21 batch item 2 | `ob-server/tests/http.rs::model_test_of_an_advertised_freecode_alias_reaches_the_provider` |
| Prefix aliases come from `set_aliases`; `ag`/`agcpy` → `antigravity` are in the default table | PRD §5.6.2, §6.1 | `aliases.rs::a_prefix_alias_resolves_to_its_provider`, `the_ag_prefix_works_without_a_pushed_alias` |
| Sticky: one active account per `group_name` (provider+group key; accounts without a group form a group of one), continues until quota is at or below `reserve` (default 5%), exhausted, `expired`, `quarantined`, or the account is leased | PRD §5.9 strategy row; agyp `stickyLimit` equivalent | `sticky.rs::one_account_serves_until_it_reaches_the_reserve`, `an_expired_active_account_switches`, `a_leased_active_account_is_skipped`, `groups_stick_independently` |
| A RateLimit/Upstream blip never switches accounts: the request fails (429 `account_cooling`) and the next request still targets the same account | PRD §5.9 strategy row, §5.5 Kind table | `sticky.rs::a_rate_limit_blip_fails_the_request_without_switching` |
| At most two automatic switches per group per rolling hour; the third returns `RateLimit` + `switch_budget` and `Retry-After` up to the oldest switch + 1 h. The first assignment of a group is not a switch | PRD §5.9 strategy row | `sticky.rs::at_most_two_automatic_switches_per_hour` |
| Sticky is the antigravity default; switching emits an `account.switch` event | PRD §5.9 | `sticky.rs::antigravity_defaults_to_sticky` |

The switch budget is a rolling hour from the oldest switch. When several groups are in scope, sticky uses the group of the first account in snapshot order.

## Auto profiles, TTFT tie-break and quota forecast (M6)

New API: `set_auto_profiles`, `set_model_stats`, `refresh_auto_candidates` (60 s tick), `forecast::eta_exhausted`. `auto/<name>` resolves to `Target { provider: "auto", model: "<name>" }` and reuses the combo walker; skips emit `auto.step_skipped` (combo skips carry both `chain` and `combo` keys).

| Quirk implemented | Origin | Test |
|---|---|---|
| `auto/<name>` resolves to a virtual target; unknown profile is `Unsupported` + `auto_not_available`; profile listed once in `catalog()` | PRD §5.16 | `auto.rs::auto_profiles_are_listed_and_resolve`, `unknown_auto_profile_is_unsupported` |
| Candidate score = `success_rate × w.success + 1/(1 + ttft_p50 s) × w.ttft + bench_score/100 × w.bench` (every term 0–1, exported as `ob_router::auto_score`); a missing metric contributes zero to its term, so an unmeasured model never outranks a measured healthy one (`auto.rs::a_measured_healthy_model_outranks_an_unmeasured_one`); ties by lower `ttft_p50_ms`, then public id; top three form the chain | PRD §5.16 | `auto_serves_the_best_scoring_model_and_reports_it` |
| Eligibility: not `gone`, required caps `Yes` (unknown never guessed), `min_context` met, provider allowed and not denied, at least one account ready now (active, not leased, not cooling for the model, not out of quota) | PRD §5.6.2, §5.16 | `auto_respects_required_capabilities_and_provider_scope`, `a_model_needs_a_ready_account_to_be_a_candidate`, `auto_without_an_eligible_model_is_unsupported` |
| Chain is cached and rebuilt from the snapshots at most once per 60 s (a profile change invalidates it immediately); the serving step is reported in `Routed.provider`/`Routed.model` | PRD §5.16 | `auto_chains_rebuild_only_after_a_minute` |
| Auto chains reuse the combo walker: same attempt budget, same pre-commit failover by `fails_over_step`, skip events under `auto.step_skipped` | PRD §5.9, §5.16 | `the_auto_chain_falls_over_to_the_next_model_before_commit` |
| Commit-point TTFT is folded into a per-account EWMA with a 1 h time constant (`ewma = ewma·e^(−Δt/3600s) + ttft·(1−e^(−Δt/3600s))`) | PRD §5.9.1, LiteLLM latency-based routing | `latency.rs::fill_first_breaks_equal_ranks_by_the_lowest_ttft_ewma` |
| Exact tie-break rule: EWMA is compared only when both accounts have a measurement and the strategy ranks them equal; otherwise the strategy's own order (round-robin distance, priority tier, fill-first order) decides. `rotate` and `priority` therefore still round-robin inside a tier regardless of TTFT | chosen reading of PRD §5.9.1 ("must not break round-robin inside a priority tier") | `latency.rs::priority_still_round_robins_inside_a_tier_despite_ttft`, `fill_first_breaks_equal_ranks_by_the_lowest_ttft_ewma` |
| Quota ETA: readings from the last 60 min only, sorted; time-decayed EWMA (tau 60 min) of the per-interval burn rates; `Some(now)` for an already empty bucket; `None` with fewer than two readings, a flat/refilling bucket, or a non-positive rate | PRD §5.16 "Ramalan kuota" | `forecast::tests::*` (4 unit tests), `tests/forecast.rs` |

The router has no model `state`, so the server pushes only active models (or `new` ones with a bench score) as auto candidates.

## Not in the router yet

- Cooldowns live in router memory (not persisted); account JSON shows the latest active one as `cooldown_until_ms` + `cooldown_reason` (2026-12-07).
- System prompts are applied per attempt through `PromptHook` after model resolution; manual `model_overrides` reach the router's catalog and win over sync (2026-12-07).
- Session affinity: two maps (soft pins, 30 min, every provider without `conversation_affinity`; hard pins, 24 h, FreePi), at most 10 000 entries each, pruned only when full, never persisted (round 5).

## Review fixes (2026-12-07)

- Sticky switch compares the observed active account inside the lock, so a stale or duplicate observation does not spend a second switch slot or emit a second `account.switch` (unit `a_repeated_switch_to_the_same_account_does_not_spend_a_second_slot`).
- Smooth drain: the runtime keeps one hour of quota readings per bucket; an account forecast (via `forecast::eta_exhausted`) to run out within 15 minutes and before its reset is demoted in `sort_candidates` (`rotate`, `lru`, `fill-first`, `priority`; sticky is unchanged). Tests: `forecast.rs::an_account_forecast_to_exhaust_before_its_reset_is_demoted`, `an_account_that_resets_before_the_forecast_is_not_demoted`.
- `ModelStats` gained `ttft_p95_ms`, which the server's 60 s stats tick fills from the request log; a model with no measurement uses the 30 s fallback.
- The FreePi credit keys are duplicated from `crates/providers/freepi/src/meta.rs::has_credits`; keep them in step.

## Provider hooks and FreePi limit scopes (2026-12-08, v0.1.8)

- `Provider::account_supports_model(account, model)` filters accounts before admission (default: every model). When no account in scope enables the model the router answers 400 `invalid_request` without calling upstream. Command Code uses it for its per-account model set.
- `Provider::account_priority(account)` replaces the row priority under `Strategy::Priority` (default: the row's `priority`). Command Code derives it from the plan when the row has none, and defaults to `Strategy::Priority`.
- FreePi account-limit codes have their own scope (PRD §5.6.1) on top of the per-account+model cooldown ladder:
  - `hourly_ceiling` / `rolling_cap`: the whole account cools, so another model does not touch it.
  - `daily_cap` and the proxy daily codes: the account cools for paid models only; `free_unlimited` models keep running, so the account still counts as ready (`ob-server/tests/http.rs::a_paid_only_daily_cap_leaves_the_account_ready`).
  - `global_cap`: the provider pauses until the reset (`retry_after`, else 60 s); siblings are not tried.
  - `ip_blocked` / `region_unavailable`: every FreePi account on the same egress (its `proxy_url`, or the one shared direct egress) pauses; accounts on another proxy keep serving.
  - These scopes apply to FreePi only, the account-wide hourly and daily cooldowns included: the same codes from another provider cool only that account+model. The free lane also reports `region_unavailable`, but there it refuses one model, so it stays a normal per-account+model cooldown.
- Tests `credits.rs::freepi_*`, `region_and_global_codes_from_other_providers_do_not_pause_siblings` and `account_limit_codes_from_other_providers_cool_only_the_model`.

## Account-wide readiness query (2026-12-08, v0.1.9)

`Router::account_blocked(id)` answers whether the router would skip an account for every model: live runtime status not Active, an account-wide FreePi cooldown that is not the paid-only daily cap, a provider pause, an egress pause, or an agy lease. Per-model cooldowns (`cooldown_snapshot()` is their maximum) are not consulted. The server uses it for `accounts_ready` and provider health. Test `selection.rs::a_failure_that_transitions_an_account_blocks_it`.

## Combo step-over and the global failover policy (2026-12-08, dashboard v3)

- Each combo stores `step_over`: the failure classes that move the walk to the next step, a subset of `quota`, `rate_limit`, `capacity`, `server_error` (migration 0008, add-only; old rows and new combos read all four, which equals the old `fails_over_step` rule). A failed step whose class is not listed returns that error. `auth`/`banned` and errors outside the four classes keep the old rule. An empty list means the walk never leaves a step. `PUT /api/admin/combos/{name}` rejects unknown class names with 400 and keeps the stored list when the field is omitted; the MCP combo tool keeps the stored list on edit. Tests `combos.rs` (two step-over cases), `http.rs::combo_step_over_is_stored_validated_and_returned`.
- `settings['routing.failover_policy']` holds `{max_attempts, failover_on}` (`GET/PUT /api/admin/routing/policy`; `max_attempts` 1..=10, classes from `quota, rate_limit, capacity, server_error, auth`). It only narrows today's account-failover eligibility, so the default changes nothing; `max_attempts` is the budget for one request, also across combo and `auto/*` steps (`max_attempts = 1` means one account). `first_token_only` is always true and ignored on PUT. The router swaps the policy live and re-applies it on rebuild. Tests `policy.rs` (three cases), `http.rs::routing_policy_round_trips_validates_and_persists`.
- Failover events carry `class`; events written before this change are mapped from their error code.
- A conversation refusal (`conversation_foreign`, round 5) has no class: the policy's class list never stops it from moving to the next account, and it does not spend `max_attempts`. Its failover event carries `class: null`. Test `policy.rs::a_conversation_refusal_fails_over_even_when_the_policy_lists_no_class`.

## Latency and stability pass (round 5, 2026-12-08, v0.1.10)

- Overhead: the router adds 0–1 ms before the provider call and 1–4 ms after the commit (baseline v0.1.9, unchanged). `Routed.select_ms` is account selection plus permit wait only; the provider call up to the first committed event is `upstream_ms`. Both go into the `request.commit` event with `parse_ms`, `resolve_ms` and `route_ms` (`docs/behavior/server.md`). Test `selection.rs::select_ms_excludes_the_upstream_call`.
- An empty upstream stream (`upstream_empty_stream`) still fails over and sets `last_fail`, but no longer cools the account for that model: with one account for a model, the next request was a 429 `account_cooling` for a whole ladder step (live `stealth/tinsel-alpha`). The old dsh bridge treated this as a transient lane error, not an account cooldown. Test `failover.rs::an_empty_stream_does_not_cool_the_only_account_for_the_model`.
- The stall rollback restores `last_fail` and touches cooldowns only when the failed attempt itself cooled, so it never removes another request's cooldown. Test `cooldown_rollback.rs::a_stall_rollback_keeps_another_requests_cooldown`.
- Conversation affinity (FreePi, `ProviderPolicy::conversation_affinity`): FreePi refuses a conversation that moves to another account (`docs/behavior/freepi.md`, round 5), so its conversations are pinned to the account that served them, provider-scoped, 24 h TTL. An eligible pinned account is tried alone; when it is only waiting for its slot or minimum gap, the request queues on it instead of borrowing a sibling. A pin that is out of RPM goes back into normal selection (a sole account answers 429 `rpm_limit` with the bucket's Retry-After; a busy pin out of RPM does not queue). Tests `selection.rs::a_pinned_conversation_waits_for_its_account_instead_of_borrowing`, `::an_rpm_exhausted_pin_reports_rpm_limit`, `::a_busy_pin_out_of_rpm_falls_back_to_an_idle_sibling`.
- `Kind::Conversation` (code `conversation_foreign`, 502 when no account is left) fails over to the next account, does not spend `max_attempts` (each account is still tried once) and never changes `last_fail`, cooldowns or status. `Routed.attempts` still counts every provider attempt, also across combo and `auto/*` steps. Tests `selection.rs::a_conversation_refusal_fails_over_without_cooling_and_repins`, `::a_conversation_refusal_does_not_demote_a_healthy_account`, `::a_non_conversation_failure_still_stops_at_max_attempts`, `combos.rs::a_conversation_refusal_still_counts_as_an_attempt`.
- Pins of one class never evict the other (`router::affinity_tests::soft_pins_never_evict_a_freepi_pin`, `::only_affinity_providers_store_hard_pins`).
- Dropping the client stream cancels the upstream and frees the slot, also with gates (`gates.rs::dropping_the_client_stream_cancels_the_upstream_and_frees_the_slot`).

## Failing streak for provider health (2026-12-08, v0.1.13)

- Each account runtime keeps a failing streak: counted failed attempts since the last success and the time of the newest. `FAILING_STREAK = 3` and `FAILING_WINDOW = 15 min` (`runtime.rs`); a committed answer resets it, and a streak whose newest failure is older than the window starts over. `BadRequest`, `Unsupported` and `Conversation` are not counted. Selection never reads it: it only feeds provider health (`docs/behavior/server.md`).
- `Router::account_failing(id)` answers it; the router emits `account.failing` with `data {failing, reason}` (`reason` is the error's envelope code) when the answer changes. The stall rollback does not undo the streak.
- Tests in `tests/health.rs`: `three_failed_attempts_in_a_row_make_the_account_failing`, `a_success_clears_the_failing_streak`, `failures_older_than_fifteen_minutes_no_longer_count`, `client_errors_and_conversation_refusals_do_not_count`, `the_router_emits_an_event_when_the_account_starts_and_stops_failing`.

## Per-account refusals and the first-byte budget (2026-12-08, v0.1.13)

- `Kind::Conversation` means this account cannot serve this request but another may: FreePi conversation pinning, or a model missing from one Gemini account's catalog (`docs/behavior/gemini.md`). It always fails over, never cools, expires or quarantines the account, and does not spend the attempt budget; only the tried set bounds it. Since round 6 the 404 holds only when no account was skipped for a cooldown, quota or limit; otherwise that 429 wins (see Gemini latency pass). It does not count toward the stall stop (`StallTracker` counts `Kind::Upstream` only), and a combo moves to its next step. The OpenAI paths still answer 404 for `model_not_found`. Tests `selection.rs::a_per_account_catalog_miss_fails_over_without_cooling_or_spending_an_attempt`, `::a_catalog_miss_on_every_account_tries_each_once_and_reports_model_not_found`.
- The adaptive first-byte budget (2 × TTFT p95, clamped 10–60 s) applies only when the 24 h window holds at least 20 TTFT samples for the provider and model; below that `ttft_p95_ms` is unset and the 30 s default applies. Live cause: two carbon answers (4.4 s, 9.4 s) set an 18.7 s budget, and the next normal, slower answer timed out on two accounts in a row. Test `tests.rs::a_ttft_p95_needs_twenty_samples`.

## Hidden models and health probes (round 6, 2026-12-08, v0.1.14)

- `Router::set_hidden_models` takes the `(provider, model)` pairs the server's health sweep has not listed; `Router::listed_catalog()` is the catalog without them and feeds `/v1/models`, `/p/<id>/v1/models` and the MCP `models` tool. `auto/*` chains skip hidden models. `catalog()` stays complete, so combo validation and routing by id are unchanged: a hidden model still routes when a client names it. Test `auto.rs::a_hidden_model_is_neither_listed_nor_an_auto_candidate_but_still_routes`.
- `ob_router::PROBE_EXTRA` tags a health probe. A tagged request passes every gate (RPM, concurrency, interval, reserve, cooldown, lease filter of its scope) but does not move the failing streak, record a TTFT sample or set the account's last-use time; the tag is removed before the provider sees the request. Test `health.rs::probe_attempts_never_make_the_account_failing_or_count_as_use`.

## Antigravity ban signal stops the request (round 6, 2026-12-08, v0.1.14)

- `stops_lane`: on the `antigravity` provider a `Kind::Banned` (`TOS_VIOLATION`) or a `VALIDATION_REQUIRED` error ends the request at once and pauses that provider scope; no sibling account is tried. Other providers keep the normal failover for those kinds. The lane-wide pause itself lives in the provider (`docs/behavior/antigravity.md`, Round 6). Test `sticky.rs::an_antigravity_ban_signal_never_moves_to_a_sibling`.

## Gemini latency pass (round 6, 2026-12-08, v0.1.14)

- **A refusal no longer hides a cooldown.** When the last error is a per-account refusal (`Kind::Conversation`) and admission then reports `RateLimit` or `Quota` for the accounts left, the request ends with that answer (429 with `Retry-After`, code `account_cooling`, `quota_exhausted`, `rpm_limit` or `account_busy`). Only a refusal from every usable account gives 404 `model_not_found`; expired or quarantined siblings still give 404. Live cause: every `gemini-4-carbon` request on bbserver answered 404 "model does not exist" while the two accounts that have carbon were cooling, and 9router's node breaker then answered 503. A FreePi `conversation_foreign` refusal while siblings cool also answers 429 now. Tests `selection.rs::a_catalog_miss_while_the_other_accounts_cool_reports_the_cooldown`, `ob-server http.rs::a_catalog_miss_while_the_other_account_cools_is_a_429_with_retry_after`.
- **Upstream progress restarts the first-byte budget.** Providers report progress through `ob_core::stages::progress()`; Gemini reports every frame whose cumulative text or thoughts grew. The budget value is unchanged (30 s, or 2 × p95 clamped 10–60 s); it is measured from the newest progress, so an upstream whose text a gate still holds (identity check, stock-apology prefix, the 2000-byte tool/JSON gate) is not cancelled, and an upstream that goes quiet still fails over one budget after its last frame. Keepalive and activity-only frames are not progress. Tests `failover.rs::upstream_progress_before_the_first_delta_keeps_the_attempt_alive`, `::an_upstream_that_stops_progressing_still_times_out`.
- **Stream failures are failover events.** A pre-commit failure on the stream (first-byte timeout, error event, empty stream, `model_substitution`) emits `request.failover` from the router with `code`, `class`, `model` and the failed attempt's stage marks; errors `provider.chat` returns are still reported by the server's provider wrapper only. Test `failover.rs::a_failure_on_the_stream_is_reported_as_a_failover_event`.
- `ob_core::stages` is a task-local stage clock per attempt (`Stages::new/scope/marks/last_progress/record`, `stages::mark`, `stages::progress`). `Routed.stages` carries the serving attempt's marks; the router sets `call_ms`.

## Round 8: latency and listing (2026-12-09)

- **The measured first-byte budget covers the whole attempt.** It ran only from the provider call's return, so an upstream that held its response headers was cut by the provider's fixed 30 s header timeout. Live bbserver 2026-12-08: a FreePi `deepseek-v4.1-flash` attempt waited 30 s for headers, the next account answered in 4 s, and the client waited 34 s while the model's p95 TTFT was 7.6 s (budget 15.2 s). The budget now runs from the start of the attempt (the p95 it comes from is measured from the start of the request), still moves with upstream progress, and the provider call is cancelled when it runs out. A model without a measurement keeps the old behaviour. Live OneBridge overhead on bbserver over the 24 h before this change was 1 ms p50 and 2 ms p95 for FreePi (`route_ms − upstream_ms` from `request.commit` events), so the tail, not the overhead, was the latency to fix.
- **A provider lists its models only while an account can serve it.** `Router::listed_catalog` (`/v1/models`, `/p/<id>/v1/models`) keeps a provider's models only while one of its accounts is active, cooling, degraded or exhausted and not leased to agy; combos and `auto/*` are listed as before. Live bbserver 2026-12-09: Gemini had no account left and still listed two models, so a client that picked one got 502 `no_active_account`. Test `auto.rs::a_provider_without_a_serving_account_lists_no_models`.

## Unstable models (v0.1.20)

- `Router::set_unstable_models` holds the listed models that fail the stable rule (`docs/specs/stable-models.md`). The server pushes an empty set in `all` mode.
- `listed_catalog` (what `/v1/models` publishes) leaves them out. Routing, combos and `auto/*` candidates ignore the set: a client that names an unstable model is still routed, and `auto/*` keeps its own score.
- Test: `stable_only_listing_hides_models_that_fail_health_or_real_traffic` (`crates/ob-server/tests/http.rs`).

## Removed models (v0.1.19)

- `Router::set_removed_models` holds the `(provider, model)` pairs the owner removed (`docs/specs/remove-model.md`). A request that resolves to one answers 404 `model_not_found`, also on a passthrough provider, where an id missing from the catalog would otherwise still go upstream. The server pushes the set with the gone and hidden sets after every catalog change. Test: `crates/ob-server/tests/http.rs::a_removed_model_leaves_lists_and_routing_until_restored`.
- Removed models are left out of `Store::router_models`, so they are not in the catalog, `/v1/models`, or `auto/*` candidates; combo steps naming one are skipped as `gone`.

## Per-account catalogs (v0.1.21)

A provider whose catalogs differ per account should implement `Provider::account_supports_model`, so the router skips accounts that cannot serve a model instead of queueing on them; otherwise a request can wait the full queue time before a cooling answer. Gemini does since v0.1.21 (see `gemini.md`), Command Code since v0.1.8. Tests `tests/cooling_wait.rs::without_catalog_knowledge_the_cooling_answer_waits_for_the_busy_sibling`, `::with_catalog_knowledge_every_account_cooling_answers_at_once`.

## Egress per account (v0.1.21)

The store hands the router each account with its effective `proxy_url` already resolved (account route override, then the account's own proxy, then the provider's assignment; see `server.md`). `direct` is a sentinel that providers read as "no proxy and no provider fallback"; it never reaches an HTTP client as a URL. Route and tunnel changes rebuild the snapshot at once (`Router::account_proxy` exposes the live value for tests). Providers key pooled clients by `(connection epoch, proxy)` and drop clients of older epochs when a tunnel reconnects.
