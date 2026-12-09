# Telegram alerts

Module: `crates/onebridge/src/notify.rs` (tests in `notify/tests.rs`). The worker starts in `serve.rs` next to the scheduler and stops on the shutdown watch.

No old bridge sent notifications; the rules come from PRD §5.10.

| Behaviour | Source | Test |
|---|---|---|
| `acct:cooldown24h:<id>` on a cooling status, `acct:tos_ban:<id>` on quarantine/banned, `acct:review:<id>` on a review reason | PRD §5.10 | `cooldown_event_sends_once_per_window`, `tos_and_review_use_their_own_keys` |
| `catalog:diff:<provider>` one summary per sync, skipped when 0/0 | PRD §5.10 | `catalog_diff_is_one_summary_per_sync` |
| `quota:low:<id>:<bucket>` at or under `telegram.quota_low_percent` (default 10 %), checked every 60 s | PRD §5.10 | `quota_below_threshold_sends_once`, `quota_above_threshold_sends_nothing` |
| Dedupe one message per event key per hour | PRD §5.10 | `dedupe_window_is_one_hour`, `cooldown_event_sends_once_per_window` |
| `telegram.enabled`/`chat_id` in setting `telegram`; token from sealed `telegram_bot_token` | PRD §5.10, web settings contract | `disabled_setting_sends_nothing`, `missing_token_sends_nothing` |
| 5 s timeout, HTML, 429 `retry_after` honoured once (capped 30 s), other failures logged and not retried | PRD §5.10 | `rate_limit_is_retried_once`, `a_failure_is_not_retried_in_a_loop` |
| Token never appears in a log/error; account names HTML-escaped; long messages truncated without a dangling tag | PRD §5.10 | `telegram_errors_never_show_the_url_or_token`, `html_special_characters_are_escaped`, `truncation_never_leaves_an_unclosed_tag` |
| `lane:paused:<provider>` when the Antigravity lane breaker trips (`provider.lane_paused`, round 6), once per hour | PRD §5.10, `docs/behavior/antigravity.md` | `an_antigravity_lane_pause_alerts_once` |
| Worker reads the live event bus and stops on the shutdown watch | PRD §5.10 | `worker_reads_the_event_bus` |

## Notes

- Dedupe uses `Store::notification_claim` on the `notification_state` table: one UPSERT, one send per key per hour, safe with two workers.
- The worker and `POST /api/admin/settings/telegram/test` share one `Notifier`. The token is read from the sealed `telegram.bot_token`, which the dashboard writes.
- `quota:low` comes from a scan of `Store::quotas()` every 60 s, since nothing emits quota events.
- Any transition to `cooling` uses the `acct:cooldown24h` key, because `account.status` events do not carry the cooldown length.
- The threshold is `quota_low_percent` inside the `telegram` setting (1–50, default 10; the legacy flat `telegram.quota_low_percent` is still read), editable in Settings.
- `provider:down:<provider>` fires on a `provider.health` event to `down`; `pool:eta:<provider>` fires once per transition when a 60 s job forecasts every active account of the provider to run dry within 1 h (`provider.pool_eta`); `backup:failed` fires on `job.failed` with `job: "backup"`. All use the `notification_claim` dedupe (2026-12-07).
- `provider:down:<provider>` also fires when every ready account of a provider is failing (`account.failing`, 2026-12-08, v0.1.13), since that publishes `provider.health` `down`.

## Per-event switches (v0.1.21)

The `telegram` setting has `events`, a map of five flags the Notifications tab writes: `quota_low` (the `quota:low` scan), `provider_down` (`provider.health` to `down`), `pool_eta` (`provider.pool_eta`), `new_models` (`catalog.changed`), and `backup_failed` (`job.failed`). A missing flag counts as on, so a setting saved before v0.1.21 keeps sending everything. Account status alerts (24-hour cooldown, terms-of-service flag, review) and the Antigravity lane pause have no flag and always send. The provider health state is still tracked while `provider_down` is off, so turning it back on does not alert for a provider that was already down. An unknown flag name in `PUT /api/admin/settings/telegram` is 400. Test `notify/tests.rs::each_trigger_obeys_its_event_flag_and_a_missing_flag_stays_on`.
