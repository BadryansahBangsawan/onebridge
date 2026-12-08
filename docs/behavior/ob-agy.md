# ob-agy behaviour (agyp port)

`crates/ob-agy` is a direct port of the owner's `agy-profiler` (agyp, TypeScript) to Rust (PRD §5.7, ADR 0005). `onebridge agy <args>` and an `agyp` symlink call `ob_agy::run_cli`.

Line refs are the old agyp source (`remake-to-one-bridge/agy-profiler`). Every item has a
Rust test in §5.

1. **Vault split.** Metadata in `<vault>/profiles.json`; refresh-token secrets in OS keyring
   service `agy-profiler`, account = email; 0600 file fallback `<vault>/secrets/<hex(email)>`
   when the keyring fails. Reads try the keyring first; a failed keyring write deletes the
   stale entry before writing the fallback; a successful write removes the fallback file.
   `src/vault.ts:107,125` — `vault_secret_storage_fallback_persists_and_removes_secrets`,
   `keyring_backed_secrets_win_over_the_file_fallback`.
2. **Index safety.** 0700 dirs / 0600 files, tmp+rename atomic write with direct-write
   fallback; missing file = empty index; malformed JSON reports the "corrupt; delete it"
   message; profile entries without `email`/`fingerprint` are dropped. `src/vault.ts:73` —
   `profile_metadata_round_trips_through_the_index`.
3. **Identity.** Fingerprint = first 16 hex of SHA-256(refresh token); active profile is the
   saved profile whose fingerprint matches the live slot. `src/vault.ts:57,171` —
   `vault::tests::fingerprint_is_stable_short_and_does_not_leak`.
4. **Targets/labels.** Exact email, 1-based list index, label, or unambiguous email prefix;
   ambiguous prefixes list candidates; unknown targets carry a Levenshtein "did you mean".
   Labels: 1–32 chars `[a-z0-9][a-z0-9._-]*`, not digits-only, not a command/alias,
   not duplicated case-insensitively. `src/vault.ts:203,235` —
   `vault::tests::labels_follow_agyp_rules`, `vault::tests::resolves_exact_email_index_label_and_prefix`.
5. **Install.** Refuses disabled profiles and missing secrets, refuses to install without a
   verifiable read-back, then sets `active` and `lastUsed`. `src/vault.ts:182` —
   `switches_an_active_account_to_a_usable_alternative_and_still_fetches_disabled_usage`.
6. **Live `agy` slot.** Keyring service `gemini`, account `antigravity`; file fallback
   `$GEMINI_CLI_DATA_DIR/antigravity-oauth-token` or `~/.gemini/antigravity-cli/...`;
   `AGY_CLI_FORCE_FILE_TOKEN_STORAGE` truthy (`1`/`true`, not `0`/`false`) skips keyring
   reads. Blob must contain `token.refresh_token`; storage is refused otherwise.
   `src/agy.ts:35,68,88` — `agy::tests::parses_and_refuses_agy_blobs`,
   `honours_agy_cli_force_file_token_storage_values`,
   `file_fallback_handles_live_token_write_read_and_clear`.
7. **go-keyring compatibility.** macOS values may carry `go-keyring-encoded:<hex>` or
   `go-keyring-base64:`; both decode on read, plain values pass through. Windows target name
   is `service:account`. `src/keyring.ts:168` —
   `keyring::tests::decodes_go_keyring_values_and_passes_plain_ones_through`,
   `keyring::tests::windows_target_matches_agy_scheme`.
8. **Process guard.** Running detection uses `ps -Ao args=`, keeps only command lines whose
   executable basename is `agy`, and ignores `--bg-updater` children; `agyUpdating` detects
   only those. Switches refuse while agy runs unless `--force`. `src/agy.ts:126,139,168`,
   `src/index.ts:99` — `agy::tests::detects_the_background_updater`,
   `agy::tests::picks_only_agy_executables_from_ps`,
   `refuses_to_switch_while_agy_runs_unless_forced`.
9. **Sync-back.** Before and after a session, the live credential is written back only when
   its fingerprint matches a saved profile; an unknown live credential is reported and left
   untouched; an unparseable blob is reported and untouched. `src/index.ts:52` —
   `writes_a_refreshed_token_back_to_the_profile_when_the_session_ends`,
   `refuses_auto_switch_when_the_live_credential_is_not_a_saved_profile`,
   `status_reports_an_unrecognised_live_credential_without_touching_it`.
10. **Crash recovery.** `_switch` restores a credential saved before a quota check; `_pending`
    restores the outgoing credential after an interrupted login (only when no live
    credential exists). `src/index.ts:85` —
    `restores_a_credential_left_by_an_interrupted_quota_switch`,
    `restores_a_login_left_pending_by_an_interrupted_sign_in`.
11. **Login.** Requires idle (or `--force`), syncs, backs the old credential to `_pending`,
    clears the slot, launches agy with a Chrome-guest PATH shim, and restores the old
    credential if no new sign-in, a malformed token, a label collision or any save error
    occurs. A re-authentication of a disabled profile leaves the previous account active.
    `src/index.ts:189`, `src/browser.ts:78` —
    `restores_the_previous_credential_when_a_new_sign_in_cannot_be_named`,
    `restores_the_previous_credential_when_the_new_token_is_malformed`,
    `restores_the_previous_credential_when_the_new_label_is_invalid`,
    `saves_a_new_sign_in_under_email_without_any_token_lookup`,
    `puts_a_shim_dir_first_on_path_and_points_it_at_chrome_in_guest_mode`.
12. **Quota source.** `agy usage --json` only; output may be wrapped in chatter. Extraction is
    schema-aware: balanced JSON objects are scanned and only a payload with a usage `groups`
    array is accepted (PRD fix, not blind brace scanning). Proto3 reset-only buckets map to 0%;
    past resets have no countdown; no groups is an error; the last non-empty output line is the
    failure reason. `src/usage.ts:88,119,166` — `quota` tests,
    `throws_when_the_command_printed_no_json`, `finds_json_even_when_agy_prints_log_chatter_around_it`.
13. **Quota cache.** 1 minute for the active profile, 5 minutes for others; cached active
    entries must still have a secret and a live bucket > 0%. A 0% entry expires once its
    bucket's reset time has passed (PRD fix). `src/stats.ts:87` —
    `stays_on_a_cached_healthy_active_account_without_another_quota_call`,
    `a_zero_percent_cache_entry_expires_when_its_reset_passed`,
    `cached_snapshot_rejects_entries_older_than_the_ttl`.
14. **Temporary install.** Reading a non-active profile installs it, runs usage, writes the
    refreshed token back to that profile *before* restoring the previous live credential, and
    keeps `_switch` on restore failure. `--all` checks every profile in index order.
    `src/index.ts:391,706` — `switches_an_active_account_to_a_usable_alternative_and_still_fetches_disabled_usage`,
    `refreshes_a_disabled_account_without_switching_to_it_permanently`,
    `restores_the_live_credential_when_refreshing_a_disabled_account_fails`.
15. **Label groups.** A label ending in `-<digits>` groups accounts by the prefix upper-cased
    (`TRIAL-1`/`TRIAL-2` → `TRIAL`); selection never crosses groups. The group comes from the
    currently live profile, even if it was just disabled. `src/index.ts:457,486` —
    `auto_switches_only_inside_the_active_profile_label_group`,
    `keeps_an_exhausted_grouped_account_rather_than_leaving_its_group`,
    `refuses_to_disable_the_last_account_in_a_group_instead_of_crossing_groups`.
16. **Reserve and no-candidate rule.** A profile is usable only while its lowest live bucket is
    **strictly greater** than `min` (default 5%, one decimal, 0–100). If none is usable:
    `auto`/`use best` prints the message and stays; `best`/`autorun`/`run best` appends
    “agy not launched” and exits without launching. The message names the group, reserve and
    earliest reset. `src/index.ts:486,577,665` — `stays_put_when_no_account_in_the_group_is_above_the_reserve`,
    `does_not_launch_agy_when_no_account_is_above_the_reserve`,
    `respects_a_configured_higher_reserve`, `stores_a_global_auto_switch_reserve`.
17. **Ranking.** Primary score is the lowest bucket across all quota groups; a paused bucket is
    ignored. Ties: if every pool is 0, earliest reset wins; then higher average of the other
    groups/models; then the active account; then email order. Sticky keeps the active account
    while its primary score > 0. `src/stats.ts:170,213` — the nine `healthiest` tests.
18. **Disable/enable.** Disabling a non-active profile only flips the flag. Disabling the active
    profile switches inside its group, refuses the last enabled account, and re-checks that the
    live fingerprint did not change before installing the replacement. `src/index.ts:606` —
    `replaces_a_disabled_active_profile_only_from_its_label_group`,
    `keeps_the_current_account_available_when_replacement_quota_cannot_be_read`.
19. **Config.** `<vault>/config.json`, `minRemaining` default 5, invalid/unreadable config keeps
    the default, values round to one decimal. `src/config.ts:26,42` —
    `stores_a_global_auto_switch_reserve`, `config::tests::parses_percentages_and_rounds_to_one_decimal`.
20. **Model catalog.** `agy models` lines `<id>\t<display>`; chatter ignored. Diff classifies
    new ids, gone ids and same-id/new-display renames; first sighting records a baseline.
    `update --check` reports changes without updating. `src/catalog.ts:41,100,128` —
    `catalog::tests::parses_agy_models_and_ignores_chatter`,
    `catalog::tests::separates_additions_removals_and_renames`,
    `detects_model_catalog_additions_removals_and_renames_after_an_update_check`.
21. **CLI surface.** Commands and aliases, `<label> login|adopt` and `login <label>`
    normalization, `--label`/`--email` as value options, `--` passthrough, Chrome-browser
    aliases, help topics, Levenshtein suggestions, spinner demo texts.
    `src/args.ts:28`, `src/suggest.ts:96,118` — `args::tests::*`,
    `suggest::tests::*`, `help::tests::*`, `unit::*`.
22. **Rendering.** Bar width/clamping, duration formatting, hidden reset at 100%, `EXHAUSTED`
    at 0%, model-name truncation, paused bucket lines. `src/render.ts` —
    `quota::formats_durations`, `quota::draws_a_fixed_width_bar_and_clamps_out_of_range_input`,
    `quota::renders_official_quota_groups`, `quota::hides_the_reset_countdown_on_a_full_bucket`.
23. **List/status/remove.** List marker `●/○`, 1-based padded index, label, `[disabled]`,
    `last used YYYY-MM-DD`; status reports signed-in/unknown fingerprint/expiry; remove warns
    when removing the live account and clears its catalog + usage cache. `src/index.ts:270,854,906`
    — `status_reports_an_unrecognised_live_credential_without_touching_it`,
    `switches_an_active_account_to_a_usable_alternative_and_still_fetches_disabled_usage`,
    `removes_catalog_entries_safely`.
24. **PRD fixes added during the port.** Cross-process `flock` on
    `<onebridge_home>/agy-live.lock` around every live/`_switch`/`_pending` read-write; a
    per-account mutex inside `Runtime`; secrets stored as one-line JSON (unknown fields are
    preserved); `agy usage` (30 s), `agy models` (60 s) and `agy update` (600 s) subprocess
    timeouts; schema-aware usage extraction; 0% cache expiry at `reset_at <= now`.
    `creates_the_cross_process_lock_under_the_onebridge_home`,
    `backend::tests::kills_a_subprocess_that_exceeds_its_timeout`,
    `a_zero_percent_cache_entry_expires_when_its_reset_passed`.

## Not verified

- The real OS keychain, `agy` binary, Chrome and `agy usage` were not invoked; tests use `MemoryKeyring` and a fake `Backend`.
- The cross-process `flock` was not exercised by two competing processes.
- Windows branches compile but were not executed.
- The old `doctor` Node-version check is dropped (no Node runtime).

## agyp test mapping

100 Rust tests total (29 lib unit + 26 vault_stats + 27 profile_commands + 11 quota + 3 cli +
4 unit integration). Old agyp had 102 `it` cases because several near-identical parse/label/
resolve cases are one parameterized Rust test; the table below maps every case.

### `test/unit.test.ts`

| agyp test | Rust test |
|---|---|
| parseArgs: splits command, positional, flags and passthrough | `args::tests::splits_command_positional_flags_and_passthrough` |
| parseArgs: reads `--label` as a value option | `args::tests::reads_label_as_a_value_option` |
| parseArgs: parses `--option=value` | `args::tests::parses_equals_syntax` |
| parseArgs: parses label and rename positional commands | `args::tests::normalizes_case_and_positional_labels` (+ `switches_an_active_account…` dispatch) |
| parseArgs: rejects `--label` with no value | `args::tests::rejects_label_without_a_value` |
| parseArgs: defaults to help | `args::tests::defaults_to_help` |
| parseArgs: normalizes commands case-insensitively | `args::tests::normalizes_case_and_positional_labels` |
| parseArgs: positional label after login | `args::tests::normalizes_case_and_positional_labels` |
| parseArgs: positional label before save/adopt/login | `args::tests::normalizes_case_and_positional_labels` |
| parseArgs: explicit `--label` beats positional | `args::tests::normalizes_case_and_positional_labels` |
| parseArgs: no normalization for a known first command | `args::tests::normalizes_case_and_positional_labels` |
| validateLabel: accepts valid labels and trims | `vault::tests::labels_follow_agyp_rules` |
| validateLabel: rejects numbers only | `vault::tests::labels_follow_agyp_rules` |
| validateLabel: rejects unsafe/overlong/command names | `vault::tests::labels_follow_agyp_rules` |
| validateLabel: rejects duplicate labels | `vault::tests::labels_follow_agyp_rules` |
| resolve: exact email, 1-based index, label | `vault::tests::resolves_exact_email_index_label_and_prefix` |
| resolve: unambiguous prefix / ambiguous refusal | `vault::tests::resolves_exact_email_index_label_and_prefix` |
| resolve: missing target and out-of-range index | `vault::tests::resolves_exact_email_index_label_and_prefix` |
| upsert: replaces by email, keeps sorted | `vault::tests::upsert_replaces_by_email_and_keeps_sorted` |
| fingerprint: stable, 16 chars, no token leak | `vault::tests::fingerprint_is_stable_short_and_does_not_leak` |
| blob: accepts the shape agy writes | `agy::tests::parses_and_refuses_agy_blobs` |
| blob: refuses anything without a refresh token | `agy::tests::parses_and_refuses_agy_blobs` |
| blob: honours `AGY_CLI_FORCE_FILE_TOKEN_STORAGE` | `honours_agy_cli_force_file_token_storage_values` |
| catalog: parses `agy models` and ignores chatter | `catalog::tests::parses_agy_models_and_ignores_chatter` |
| catalog: signed-out output yields nothing | `catalog::tests::signed_out_output_yields_nothing` |
| catalog: additions/removals/renames | `catalog::tests::separates_additions_removals_and_renames` |
| catalog: identical lineup has no changes | `catalog::tests::separates_additions_removals_and_renames` |
| keyring target naming | `keyring::tests::windows_target_matches_agy_scheme` |
| guest browser shim on PATH | `puts_a_shim_dir_first_on_path_and_points_it_at_chrome_in_guest_mode` |
| help includes label command/help | `help::tests::documents_label_stats_and_spinner` |
| command aliases | `suggest::tests::aliases_map_to_primary_commands` |
| Levenshtein | `suggest::tests::computes_levenshtein_distance` |
| best-match candidate | `suggest::tests::finds_the_closest_candidate` |
| resolve suggests closest label | `vault::tests::resolves_exact_email_index_label_and_prefix` |
| spinner texts list | `help::tests::spinner_texts_cover_standard_messages` |
| random spinner text excludes current | `help::tests::spinner_texts_cover_standard_messages` |
| spinner controller has update/stop | `spinner_validates_its_duration_and_runs_a_short_demo` (Rust CLI has no TTY spinner controller) |
| cmdSpinner validates duration | `spinner_validates_its_duration_and_runs_a_short_demo` |
| cmdSpinner runs a short demo | `spinner_validates_its_duration_and_runs_a_short_demo` |
| spin/loading aliases | `maps_spin_and_loading_aliases_to_spinner` |
| spinner documented in help | `help::tests::documents_label_stats_and_spinner` |
| finalFrame keeps last redraw | `agy::tests::final_frame_keeps_only_the_last_redraw` |
| resetLabel hides full bucket | `hides_the_reset_countdown_on_a_full_bucket` |
| bg updater is not running | `agy::tests::detects_the_background_updater` |
| ps output picks only agy | `agy::tests::picks_only_agy_executables_from_ps` |
| decodeGoKeyring | `keyring::tests::decodes_go_keyring_values_and_passes_plain_ones_through` |

### `test/vault_stats.test.ts`

| agyp test | Rust test |
|---|---|
| plan statistics across accounts | `calculates_plan_statistics_across_accounts` |
| reserve excludes low accounts | `excludes_accounts_at_or_below_the_reserve_from_the_recommendation` |
| unmetered bucket is not exhausted | `does_not_count_an_unmetered_bucket_as_exhausted` |
| pooled models once per window, paused skipped | `reports_pooled_models_once_per_pool_window_and_skips_paused_buckets` |
| caches and clears snapshots | `caches_and_clears_usage_snapshots` |
| batches writes / removes one snapshot | `batches_snapshot_writes_and_removes_individual_snapshots` |
| live token file path | `live_token_path_resolves_to_antigravity_oauth_token` |
| live token file write/read/clear fallback | `file_fallback_handles_live_token_write_read_and_clear` |
| vault secret fallback persists/removes | `vault_secret_storage_fallback_persists_and_removes_secrets` |
| weekly-low is not picked over fresh | `does_not_pick_an_account_whose_weekly_limit_is_nearly_gone` |
| binding window reported | `reports_the_binding_window_of_the_agent_pool` |
| paused 5h ignored, account ranked last | `ignores_a_paused_5h_bucket_once_weekly_is_spent_and_ranks_last` |
| empty pools pick earliest refill | `when_every_agent_pool_is_empty_picks_the_one_that_refills_first` |
| ties: other models, then active | `breaks_agent_pool_ties_on_other_models_then_keeps_the_active_account` |
| fallback for cached snapshots without defaultModelId | `falls_back_to_the_bucketed_pool_for_snapshots_cached_without_default_model_id` |
| rank by average when no pool | `ranks_by_overall_average_when_no_agent_pool_exists` |
| sticky keeps active with capacity | `keeps_the_active_account_while_it_still_has_capacity` |
| exhausted active switches away | `switches_away_when_the_active_account_is_exhausted` |
| removeCatalog is safe/idempotent | `removes_catalog_entries_safely` |
| browser shim dir is persistent | `creates_and_returns_persistent_browser_shim_dir` |
| pickDefault falls back to first | `pick_default_falls_back_to_the_first_profile_when_none_is_active` |
| pickDefault errors with no profiles | `pick_default_errors_when_there_are_no_profiles` |
| (new) 0% cache expires after reset | `a_zero_percent_cache_entry_expires_when_its_reset_passed` |
| (new) cache TTL | `cached_snapshot_rejects_entries_older_than_the_ttl` |
| (new) keyring beats file fallback | `keyring_backed_secrets_win_over_the_file_fallback` |
| (new) metadata round-trip | `profile_metadata_round_trips_through_the_index` |

### `test/quota.test.ts`

| agyp test | Rust test |
|---|---|
| maps groups, buckets, fractions, resets | `maps_groups_buckets_fractions_and_resets` |
| finds JSON among chatter | `finds_json_even_when_agy_prints_log_chatter_around_it` |
| throws when no JSON | `throws_when_the_command_printed_no_json` |
| lowest live bucket is the score | `reports_the_lowest_live_bucket_as_the_binding_score` |
| group with no fractions is unmetered | `treats_a_group_with_no_fractions_as_unmetered` |
| legacy per-model fallback | `falls_back_to_legacy_per_model_snapshots` |
| fractionOf rules | `parses_fractions_and_treats_reset_only_buckets_as_zero` |
| human durations | `formats_durations` |
| bar width/clamping | `draws_a_fixed_width_bar_and_clamps_out_of_range_input` |
| renders official quota groups | `renders_official_quota_groups` |

### `test/profile_commands.test.ts`

| agyp test | Rust test |
|---|---|
| switches active account, still fetches disabled usage | `switches_an_active_account_to_a_usable_alternative_and_still_fetches_disabled_usage` |
| cached healthy active stays without quota call | `stays_on_a_cached_healthy_active_account_without_another_quota_call` |
| auto-switch only inside label group | `auto_switches_only_inside_the_active_profile_label_group` |
| disabled active replaced only from its group | `replaces_a_disabled_active_profile_only_from_its_label_group` |
| exhausted grouped account stays | `keeps_an_exhausted_grouped_account_rather_than_leaving_its_group` |
| refuses disabling last in group | `refuses_to_disable_the_last_account_in_a_group_instead_of_crossing_groups` |
| global reserve stored | `stores_a_global_auto_switch_reserve` |
| stays put when none above reserve | `stays_put_when_no_account_in_the_group_is_above_the_reserve` |
| higher reserve respected | `respects_a_configured_higher_reserve` |
| no launch when none above reserve | `does_not_launch_agy_when_no_account_is_above_the_reserve` |
| adopts unknown live with email, no fetch | `adopts_an_unknown_live_credential_with_a_supplied_email_and_no_fetch` |
| restores interrupted quota-switch credential | `restores_a_credential_left_by_an_interrupted_quota_switch` |
| replacement quota unreadable keeps current | `keeps_the_current_account_available_when_replacement_quota_cannot_be_read` |
| refuses auto-switch for unknown live | `refuses_auto_switch_when_the_live_credential_is_not_a_saved_profile` |
| restores previous when sign-in unnamed | `restores_the_previous_credential_when_a_new_sign_in_cannot_be_named` |
| restores previous when token malformed | `restores_the_previous_credential_when_the_new_token_is_malformed` |
| restores previous when label invalid | `restores_the_previous_credential_when_the_new_label_is_invalid` |
| saves new sign-in under `--email`, no lookup | `saves_a_new_sign_in_under_email_without_any_token_lookup` |
| refreshes active through official usage | `refreshes_the_active_account_through_official_usage` |
| refreshes disabled without permanent switch | `refreshes_a_disabled_account_without_switching_to_it_permanently` |
| restores live when disabled refresh fails | `restores_the_live_credential_when_refreshing_a_disabled_account_fails` |
| (new) `--force` bypasses the process guard | `refuses_to_switch_while_agy_runs_unless_forced` |
| (new) token write-back after session | `writes_a_refreshed_token_back_to_the_profile_when_the_session_ends` |
| (new) `_pending` recovery | `restores_a_login_left_pending_by_an_interrupted_sign_in` |
| (new) flock file under OneBridge home | `creates_the_cross_process_lock_under_the_onebridge_home` |
| (new) model drift after `update --check` | `detects_model_catalog_additions_removals_and_renames_after_an_update_check` |
| (new) status unknown fingerprint | `status_reports_an_unrecognised_live_credential_without_touching_it` |

### `test/cli.integration.test.ts`

| agyp test | Rust test |
|---|---|
| built CLI prints version | `prints_its_version`, `run_cli_with_returns_the_process_exit_code` |
| built CLI passes doctor | `passes_doctor_without_touching_real_state`, `run_cli_with_returns_the_process_exit_code` |
| compiled macOS binary | `run_cli_with_returns_the_process_exit_code` (binary/symlink packaging is the lead's wiring; the library entry is tested) |

## Review fixes (2026-12-07)

- Item 6: the live slot is now installed by temp file + atomic rename (0600), never truncating in place; a symlink at the token path is replaced, not followed. Test: `agy::tests::installs_the_live_credential_without_following_a_symlink`.
- Item 9: after `agy` exits, if the live fingerprint matches no saved profile, the token goes back to the profile written before launch (rotation fallback, PRD §5.7), and its fingerprint is refreshed. Tests: the two `falls_back_…` tests above.
- Item 8/CLI: a signal-terminated `agy` now exits `128+signal`. Test: `backend::tests::reports_a_signal_terminated_child_as_a_failure`.

## Latency and stability pass (round 5, 2026-12-08, v0.1.10)

- Login: the `_pending` backup is deleted only after the previous credential is restored and verified (it is kept when the restore fails), and `cmd_login` reloads `profiles.json` after agy exits, so edits made meanwhile survive. Test `cmd_login_keeps_pending_backup_when_restore_fails_and_preserves_concurrent_index_edits`.
- Quota check: a failed live write restores the original and drops `_switch`; `_switch` is kept only when that restore itself fails. Test `check_profile_usage_cleans_up_switch_backup_when_live_write_fails`.
