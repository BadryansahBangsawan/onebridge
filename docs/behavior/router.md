# Router behaviour (`ob-router`)

The router resolves a model id to a provider, picks an account, admits the request through the per-account gates, and fails over until the commit point. Each row names where the behaviour came from and the test that pins it.

## Contract for `ob-server`

- `chat` returns only after the **commit point**: the first event that is not `Start` (a delta, reasoning, tool call, usage or done). All failover happens inside `chat`; errors before commit are `Err(ChatError)` and map to the JSON status via `ChatError::http_status()`. Send HTTP headers only after `chat` returns.
- `Routed.stream` replays `Start` then the commit event, then forwards the rest. A post-commit upstream error is forwarded as the last item and ends the stream; no account switch.
- Dropping `Routed.stream` drops the provider stream (cancels the upstream) and releases the account's concurrency permit.
- Local gate rejections are `Kind::RateLimit`, codes `rpm_limit` / `account_busy`, with `retry_after`; they never change account health.
- No candidate: `Kind::Auth` + `no_active_account` (all expired/quarantined/paused/leased); quota → `Kind::Quota` + `quota_exhausted` with retry-after; internal cooldown → `Kind::RateLimit` + `account_cooling` with retry-after; filter mismatch → `Kind::BadRequest` + `scope_denied`; provider not registered → `Kind::Unsupported` + `provider_not_available`.
- Strict mode (`ProviderPolicy::passthrough = false`) rejects with code `model_not_found`; M1 has no store setting, so the default is passthrough and the server must map that code to 404 when it wires strict mode.
- `ob-server` should fill `ChatRequest.conversation_key` for session affinity; without it every request follows the strategy.

## Behaviour

| Quirk implemented | Origin | Test |
|---|---|---|
| `/v1` accepts `<provider>/<model>`, splits at the first `/` (model may contain `/` and `:`), and maps legacy prefixes `gsb/→gemini`, `fpi/`+`fp/→freepi`, `ofm/→free`, `cmc/→commandcode`; prefix table is configurable | PRD §5.9, §6.1; 9router-go `resolveModelEntry`/`wireModelForNode` behaviour described in PRD | `resolve.rs::canonical_ids_and_legacy_prefixes_resolve`, `prefixes_can_be_configured` |
| `/p/<provider>` keeps the bare upstream id (9router strips the node prefix); gsb aliases at `/p/gemini` remain raw for M2 | PRD §5.9 last paragraph | `resolve.rs::compatibility_route_keeps_the_bare_upstream_id` |
| `combo:` returns Unsupported (`combo_not_available`) until M3 | PRD §5.9, M3 scope | `resolve.rs::combo_is_not_available_in_m1` |
| Malformed ids: `model_required`, `model_prefix_required`, `unknown_provider` | PRD §6 error envelope; new routing input | `resolve.rs::malformed_and_unknown_ids_fail_loudly` |
| `rotate` default, round-robin cursor per provider; admission advances the cursor | gsb `internal/server/accounts.go:1402` (`rotate`), `:1408` (`rotateIndex`) | `selection.rs::rotate_is_the_default_and_alternates` |
| `lru` orders by last served time | gsb `config.go:278` (`BRIDGE_ACCOUNT_STRATEGY` accepts `lru`) | `selection.rs::lru_picks_the_account_used_longest_ago` |
| `fill-first`: configured account order, recent failure demoted, idle account ahead of a busy one (borrow); a success clears the demotion and the cooldown ladder step | gsb `accounts.go:1048` (`isAccountBusy`), `:1126` (`rankedReadyAccount`), `:1363` (`fillFirstFailCooldown`), `:1381` (`accountRanks`) | `selection.rs::fill_first_sticks_to_the_primary_while_it_is_idle`, `fill_first_borrows_an_idle_account_when_the_primary_is_busy`; `failover.rs::a_success_clears_the_fill_first_demotion` |
| FreePi default `fill-first` with borrow | PRD §5.9 owner decision 2026-12-07; `ProviderPolicy::for_provider("freepi")` | same fill-first tests (policy flow pinned by `gates`/`selection` helpers) |
| `priority`: highest `Account.priority` first, round-robin inside the tier (`Go 7 … Provider 1` is store data) | CommandCode `auth.go:31` (`planPriorities`), `:58`; PRD §5.9 | `selection.rs::priority_serves_the_highest_priority_tier_and_round_robins_inside_it` |
| Session affinity: conversation sticks to the account that served it, 30m TTL | gsb `accounts.go:1058` (`hasSessionCacheHit`), `cache.go:20` (`sessionCacheTTL`) | `selection.rs::a_conversation_sticks_to_the_account_that_served_it` |
| RPM token bucket per account, consumed atomically with the concurrency permit | PRD §5.9 gate row; gsb account rate limit | `gates.rs::rpm_bucket_limits_per_account_and_refills`, `concurrent_admissions_never_overspend_the_rpm_bucket` |
| Concurrency semaphore with bounded queue (max waiters, one shared deadline); 429 + retry-after on timeout/full queue | PRD §5.9; FreePi `freepi-bridge/src/bridge.rs:645` (`timeout(state.queue_wait, gate.acquire_owned())`), `:852` (`FREEPI_MAX_INFLIGHT`) | `gates.rs::a_queued_request_runs_when_the_slot_frees`, `queue_wait_timeout_is_a_429_with_retry_after`; `selection.rs::retry_after_of_a_full_queue_is_reported` |
| `min_interval` between request starts per account; request waits inside the queue budget, then 429 | PRD §5.9 antigravity 1.5s; gsb pacing equivalents | `gates.rs::min_interval_blocks_a_second_start_until_it_elapses` |
| Concurrency-1 providers try idle accounts before queueing | PRD §5.9 | `selection.rs::fill_first_borrows_an_idle_account_when_the_primary_is_busy` |
| Commit point = first non-`Start` event (content, reasoning, tool call); pre-commit failure fails over, post-commit failure is forwarded once | PRD §5.8 step 8 | `failover.rs::reasoning_or_tool_calls_count_as_the_commit_point`, `post_commit_failures_are_forwarded_without_switching_accounts`, `usage_after_the_commit_point_still_reaches_the_client` |
| Cooldown per account+model: ladder 1m→5m→15m→1h→6h→24h; upstream `retry_after` wins; RateLimit clamped 30m; quota reset not clamped; success resets the step | PRD §5.9 cooldown row; gsb `accounts.go:851` (`quotaExhaustionBackoff`), `:1189` (`quotaResetHeaders`) | `failover.rs::a_failure_before_the_first_delta_moves_to_the_next_account`, `the_cooldown_ladder_escalates_per_account_and_model`, `a_success_resets_the_ladder_step`, `rate_limit_resets_are_clamped_to_thirty_minutes`, `quota_resets_are_not_clamped` |
| Auth → account `expired` (account-wide); Banned → `quarantined`; both emitted as `account.status` events, no automatic clear | PRD §5.5 Kind table, §5.9 status row | `failover.rs::auth_and_banned_change_account_status_and_emit_events` |
| Capacity/BadRequest/Unsupported stop immediately; max 3 attempts total; never leaves the filter | PRD §5.5 Kind table, §5.9 failover row | `failover.rs::client_and_capacity_errors_do_not_switch_accounts`, `max_three_attempts_total`; `selection.rs::filter_limits_to_group_or_account_and_denies_scope` |
| Stall tracker: two distinct accounts failing with `Kind::Upstream` in one request → roll back their cooldowns and `last_fail`, return the failure, do not try a third | gsb `accounts.go:1297` (`requestStallTracker`), `:1303` (`recordError`) | `failover.rs::the_stall_tracker_stops_after_two_accounts_and_rolls_back_cooldowns` |
| Dropping the client stream cancels the upstream and frees the slot | PRD §5.5, §5.8 step 8 | `failover.rs::dropping_the_stream_cancels_the_upstream_and_frees_the_slot` |
| Empty upstream stream is `Kind::Upstream` (`upstream_empty_stream`) and fails over | new: provider contract says the stream must answer | `failover.rs::an_empty_stream_is_an_upstream_failure_and_fails_over` |
| Quota: `sub:<model>` blocks only that model; account-wide empty bucket blocks unless the catalog model has `caps.flags.free_unlimited = true` | PRD §5.6.1 FreePi `daily_cap` rule (free models keep working) | `selection.rs::quota_buckets_block_only_what_they_cover` |
| Provider `shared_account()` is routable without account rows (free lane) | PRD §5.5 `shared_account` | `selection.rs::a_provider_without_account_rows_uses_its_shared_account` |
| Catalog public ids are `<provider>/<model>`; unknown models route in passthrough (default), strict rejects | PRD §5.6.2, §6 | `selection.rs::catalog_publishes_canonical_ids_and_passthrough_routes_unknown_models` |
| Runtime gates survive an account snapshot refresh (status/fields come from the store) | PRD §5.9 snapshot row | `failover.rs::account_cooldowns_survive_an_account_snapshot_refresh` |
| Local rejections are not upstream failures: no cooldown, no status event, token spent only when admitted | PRD §5.8 steps 6–8 | structurally separated in `Router::chat`/`admission`; concurrency test proves no over-admission |

## Not in the router yet

- TTFT-EWMA tie-break (PRD §5.9.1): deferred to M6; it conflicts with round-robin inside a priority tier.
- `sticky` strategy (M4) and combo chains (M3; `combo:` answers `combo_not_available`).
- Internal cooldowns live in memory only; the dashboard does not show them until the store exposes them.
- Default legacy prefixes are `gsb`, `fpi`, `fp`, `ofm`, `cmc`; `ag`/`agcpy` are added when the antigravity provider lands.
- Session affinity map: at most 4096 entries, TTL-cleaned, not persisted.
