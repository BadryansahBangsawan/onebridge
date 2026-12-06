#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::BTreeMap;
use std::path::PathBuf;

use common::{Harness, quota};
use ob_agy::agy::live_token_path;
use ob_agy::browser::browser_shim_dir;
use ob_agy::catalog::{load_catalog, remove_catalog, save_catalog};
use ob_agy::keyring::MemoryKeyring;
use ob_agy::stats::{
    cached_snapshot, calculate_plan_stats, clear_usage_cache, find_healthiest_profile,
    load_usage_cache, rank_profile_health, record_usage_snapshot, record_usage_snapshots,
    remove_usage_snapshot,
};
use ob_agy::usage::{QuotaBucket, QuotaGroup, Snapshot};
use ob_agy::vault::{ProfileMeta, VaultIndex, pick_default};

const H: i64 = 3_600_000;
const DAY: i64 = 24 * H;
const GROUP: &str = "Claude and GPT models";

fn bucket(
    id: &str,
    name: &str,
    window: &str,
    fraction: Option<f64>,
    disabled: bool,
) -> QuotaBucket {
    QuotaBucket {
        bucket_id: id.into(),
        display_name: name.into(),
        window: Some(window.into()),
        remaining_fraction: fraction,
        reset_time: None,
        time_until_reset_ms: None,
        description: None,
        disabled,
    }
}

fn account(
    email: &str,
    weekly: f64,
    five_h: f64,
    gemini: f64,
    reset_ms: Option<i64>,
    five_h_paused: bool,
) -> Snapshot {
    let pool = if five_h_paused {
        weekly
    } else {
        weekly.min(five_h)
    };
    Snapshot {
        email: email.into(),
        default_model_id: Some("claude-sonnet-4-6".into()),
        quota_groups: Some(vec![QuotaGroup {
            display_name: GROUP.into(),
            description: None,
            buckets: vec![
                bucket("3p-weekly", "Weekly", "weekly", Some(weekly), false),
                bucket("3p-5h", "5h", "5h", Some(five_h), five_h_paused),
            ],
        }]),
        models: vec![
            ob_agy::ModelQuota {
                label: "Claude Sonnet 4.6".into(),
                model_ids: vec!["claude-sonnet-4-6".into()],
                remaining_percentage: Some(pool),
                is_exhausted: pool == 0.0,
                reset_time: None,
                time_until_reset_ms: reset_ms,
                group_name: Some(GROUP.into()),
            },
            ob_agy::ModelQuota {
                label: "Gemini 3 Flash".into(),
                model_ids: vec!["gemini-3-flash".into()],
                remaining_percentage: Some(gemini),
                is_exhausted: gemini == 0.0,
                reset_time: None,
                time_until_reset_ms: None,
                group_name: None,
            },
        ],
        ..Snapshot::default()
    }
}

#[test]
fn calculates_plan_statistics_across_accounts() {
    let stats = calculate_plan_stats(
        &[
            Snapshot {
                email: "pro@gmail.com".into(),
                plan_type: Some("Google AI Pro".into()),
                prompt_credits: Some(ob_agy::PromptCredits {
                    available: 80.0,
                    monthly: 100.0,
                    remaining_percentage: 0.8,
                }),
                models: vec![ob_agy::ModelQuota {
                    label: "Gemini 3.1 Pro".into(),
                    model_ids: vec!["gemini-3.1-pro".into()],
                    remaining_percentage: Some(1.0),
                    is_exhausted: false,
                    reset_time: None,
                    time_until_reset_ms: None,
                    group_name: None,
                }],
                ..Snapshot::default()
            },
            Snapshot {
                email: "free@gmail.com".into(),
                plan_type: Some("Free Tier".into()),
                models: vec![ob_agy::ModelQuota {
                    label: "Gemini 3.1 Pro".into(),
                    model_ids: vec!["gemini-3.1-pro".into()],
                    remaining_percentage: Some(0.0),
                    is_exhausted: true,
                    reset_time: None,
                    time_until_reset_ms: None,
                    group_name: None,
                }],
                ..Snapshot::default()
            },
        ],
        None,
    );
    assert_eq!(stats.total_profiles, 2);
    assert_eq!(stats.plans.get("Google AI Pro"), Some(&1));
    assert_eq!(stats.plans.get("Free Tier"), Some(&1));
    assert_eq!(stats.total_available_credits, 80.0);
    assert_eq!(stats.total_monthly_credits, 100.0);
    assert_eq!(
        stats
            .best_profile_for_use
            .as_ref()
            .map(|best| best.email.as_str()),
        Some("pro@gmail.com")
    );
}

#[test]
fn excludes_accounts_at_or_below_the_reserve_from_the_recommendation() {
    let stats = calculate_plan_stats(
        &[quota("low@gmail.com", 0.05), quota("high@gmail.com", 0.2)],
        Some(5.0),
    );
    assert_eq!(
        stats
            .best_profile_for_use
            .as_ref()
            .map(|best| best.email.as_str()),
        Some("high@gmail.com")
    );
    let none = calculate_plan_stats(&[quota("low@gmail.com", 0.05)], Some(5.0));
    assert!(none.best_profile_for_use.is_none());
}

#[test]
fn does_not_count_an_unmetered_bucket_as_exhausted() {
    let snapshot = Snapshot {
        email: "unmetered@gmail.com".into(),
        quota_groups: Some(vec![QuotaGroup {
            display_name: "Meterless".into(),
            description: None,
            buckets: vec![bucket("u", "Unmetered", "", None, false)],
        }]),
        ..Snapshot::default()
    };
    let stats = calculate_plan_stats(&[snapshot], None);
    assert!(!stats.model_stats.contains_key("Meterless · Unmetered"));
}

#[test]
fn reports_pooled_models_once_per_pool_window_and_skips_paused_buckets() {
    let pools = |gemini: f64, claude_weekly: f64| {
        vec![
            QuotaGroup {
                display_name: "Gemini Models".into(),
                description: None,
                buckets: vec![
                    bucket("g-w", "Weekly", "weekly", Some(gemini), false),
                    bucket("g-5", "5h", "5h", Some(1.0), false),
                ],
            },
            QuotaGroup {
                display_name: GROUP.into(),
                description: None,
                buckets: vec![
                    bucket("c-w", "Weekly", "weekly", Some(claude_weekly), false),
                    bucket("c-5", "5h", "5h", Some(1.0), claude_weekly == 0.0),
                ],
            },
        ]
    };
    let models = vec![
        ob_agy::ModelQuota {
            label: "Gemini 4 Hydrogen".into(),
            model_ids: vec!["g4".into()],
            remaining_percentage: Some(0.8),
            is_exhausted: false,
            reset_time: None,
            time_until_reset_ms: None,
            group_name: Some("Gemini Models".into()),
        },
        ob_agy::ModelQuota {
            label: "Claude Sonnet 4.6".into(),
            model_ids: vec!["cs".into()],
            remaining_percentage: Some(0.0),
            is_exhausted: true,
            reset_time: None,
            time_until_reset_ms: None,
            group_name: Some(GROUP.into()),
        },
    ];
    let stats = calculate_plan_stats(
        &[
            Snapshot {
                email: "a@gmail.com".into(),
                models: models.clone(),
                quota_groups: Some(pools(0.8, 0.0)),
                ..Snapshot::default()
            },
            Snapshot {
                email: "b@gmail.com".into(),
                models,
                quota_groups: Some(pools(0.2, 1.0)),
                ..Snapshot::default()
            },
        ],
        None,
    );
    let keys: Vec<&str> = stats.model_stats.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        vec![
            "Claude and GPT models · 5h",
            "Claude and GPT models · weekly",
            "Gemini Models · 5h",
            "Gemini Models · weekly",
        ]
    );
    let gemini_weekly = &stats.model_stats["Gemini Models · weekly"];
    assert_eq!(gemini_weekly.total_remaining_frac, 1.0);
    assert_eq!(gemini_weekly.count, 2);
    assert_eq!(gemini_weekly.exhausted_count, 0);
    let claude_weekly = &stats.model_stats["Claude and GPT models · weekly"];
    assert_eq!(claude_weekly.count, 2);
    assert_eq!(claude_weekly.exhausted_count, 1);
    assert_eq!(stats.model_stats["Claude and GPT models · 5h"].count, 1);
}

#[test]
fn caches_and_clears_usage_snapshots() {
    let harness = Harness::new();
    let now = 1_765_000_000_000;
    clear_usage_cache(&harness.vault_dir, now);
    record_usage_snapshot(
        &harness.vault_dir,
        &Snapshot {
            email: "user@gmail.com".into(),
            plan_type: Some("Google AI Pro".into()),
            ..Snapshot::default()
        },
        now,
    );
    let cache = load_usage_cache(&harness.vault_dir, now);
    assert_eq!(
        cache.snapshots["user@gmail.com"].plan_type.as_deref(),
        Some("Google AI Pro")
    );
    clear_usage_cache(&harness.vault_dir, now);
    assert!(
        load_usage_cache(&harness.vault_dir, now)
            .snapshots
            .is_empty()
    );
}

#[test]
fn batches_snapshot_writes_and_removes_individual_snapshots() {
    let harness = Harness::new();
    let now = 1_765_000_000_000;
    clear_usage_cache(&harness.vault_dir, now);
    record_usage_snapshots(
        &harness.vault_dir,
        &[
            Snapshot {
                email: "snap1@gmail.com".into(),
                ..Snapshot::default()
            },
            Snapshot {
                email: "snap2@gmail.com".into(),
                ..Snapshot::default()
            },
        ],
        now,
    );
    let cache = load_usage_cache(&harness.vault_dir, now);
    assert!(cache.snapshots.contains_key("snap1@gmail.com"));
    assert!(cache.snapshots.contains_key("snap2@gmail.com"));
    remove_usage_snapshot(&harness.vault_dir, "snap1@gmail.com", now);
    let cache = load_usage_cache(&harness.vault_dir, now);
    assert!(!cache.snapshots.contains_key("snap1@gmail.com"));
    assert!(cache.snapshots.contains_key("snap2@gmail.com"));
}

#[test]
fn a_zero_percent_cache_entry_expires_when_its_reset_passed() {
    let harness = Harness::new();
    let now = 1_765_000_000_000;
    let mut snapshot = quota("zero@gmail.com", 0.0);
    if let Some(groups) = &mut snapshot.quota_groups {
        groups[0].buckets[0].time_until_reset_ms = Some(10_000);
    }
    snapshot.fetched_at = Some(ob_agy::clock::iso_from_ms(now - 30_000));
    record_usage_snapshot(&harness.vault_dir, &snapshot, now - 30_000);
    // 30s old with a 10s reset left means the bucket should have refilled.
    assert!(cached_snapshot(&harness.vault_dir, "zero@gmail.com", 5 * 60_000, now).is_none());

    if let Some(groups) = &mut snapshot.quota_groups {
        groups[0].buckets[0].time_until_reset_ms = Some(60_000);
    }
    record_usage_snapshot(&harness.vault_dir, &snapshot, now - 30_000);
    assert!(cached_snapshot(&harness.vault_dir, "zero@gmail.com", 5 * 60_000, now).is_some());
}

#[test]
fn cached_snapshot_rejects_entries_older_than_the_ttl() {
    let harness = Harness::new();
    let now = 1_765_000_000_000;
    let snapshot = quota("old@gmail.com", 0.5);
    record_usage_snapshot(&harness.vault_dir, &snapshot, now - 10 * 60_000);
    assert!(cached_snapshot(&harness.vault_dir, "old@gmail.com", 5 * 60_000, now).is_none());
    record_usage_snapshot(&harness.vault_dir, &snapshot, now - 60_000);
    assert!(cached_snapshot(&harness.vault_dir, "old@gmail.com", 5 * 60_000, now).is_some());
}

#[test]
fn live_token_path_resolves_to_antigravity_oauth_token() {
    let home = PathBuf::from("/home/me");
    let default_path = live_token_path(None, &home);
    assert!(default_path.ends_with("antigravity-oauth-token"));
    let custom = live_token_path(Some(std::path::Path::new("/custom/data/dir")), &home);
    assert_eq!(
        custom,
        PathBuf::from("/custom/data/dir/antigravity-oauth-token")
    );
}

#[test]
fn file_fallback_handles_live_token_write_read_and_clear() {
    let harness = Harness::new();
    let sample = Harness::blob("test_refresh");
    let live = harness.live();
    live.write_raw(&*harness.keyring, &sample).expect("write");
    assert_eq!(
        live.read_raw(&*harness.keyring).as_deref(),
        Some(sample.as_str())
    );
    assert!(live.token_path().exists());
    live.clear(&*harness.keyring);
    assert!(!live.token_path().exists());
}

#[test]
fn vault_secret_storage_fallback_persists_and_removes_secrets() {
    let harness = Harness::new();
    let email = "fallback-test@example.com";
    harness
        .vault()
        .set_secret(email, "test-secret-payload")
        .expect("set");
    assert_eq!(
        harness.vault().get_secret(email).as_deref(),
        Some("test-secret-payload")
    );
    harness.vault().del_secret(email);
    assert_eq!(harness.vault().get_secret(email), None);
}

#[test]
fn does_not_pick_an_account_whose_weekly_limit_is_nearly_gone() {
    let best = find_healthiest_profile(
        &[
            account("weekly-low@gmail.com", 0.05, 1.0, 1.0, Some(5 * DAY), false),
            account("fresh@gmail.com", 1.0, 1.0, 0.4, None, false),
        ],
        None,
        false,
    )
    .expect("best");
    assert_eq!(best.email, "fresh@gmail.com");
    assert_eq!(
        best.agent_pool.as_ref().map(|pool| pool.fraction),
        Some(1.0)
    );
}

#[test]
fn reports_the_binding_window_of_the_agent_pool() {
    let rank = rank_profile_health(&account(
        "a@gmail.com",
        0.05,
        1.0,
        1.0,
        Some(5 * DAY),
        false,
    ));
    let pool = rank.agent_pool.expect("pool");
    assert_eq!(pool.name, GROUP);
    assert_eq!(pool.fraction, 0.05);
    assert_eq!(pool.window.as_deref(), Some("weekly"));
    assert_eq!(pool.time_until_reset_ms, Some(5 * DAY));
    assert_eq!(rank.other_fraction, 1.0);
}

#[test]
fn ignores_a_paused_5h_bucket_once_weekly_is_spent_and_ranks_last() {
    let best = find_healthiest_profile(
        &[
            account("spent@gmail.com", 0.0, 1.0, 1.0, Some(3 * DAY), true),
            account("half@gmail.com", 0.5, 0.5, 0.0, None, false),
        ],
        None,
        false,
    )
    .expect("best");
    assert_eq!(best.email, "half@gmail.com");
}

#[test]
fn when_every_agent_pool_is_empty_picks_the_one_that_refills_first() {
    let best = find_healthiest_profile(
        &[
            account("days@gmail.com", 0.0, 1.0, 1.0, Some(3 * DAY), true),
            account("soon@gmail.com", 0.8, 0.0, 0.2, Some(H), false),
        ],
        None,
        false,
    )
    .expect("best");
    assert_eq!(best.email, "soon@gmail.com");
}

#[test]
fn breaks_agent_pool_ties_on_other_models_then_keeps_the_active_account() {
    let low_gemini = account("low@gmail.com", 1.0, 1.0, 0.3, None, false);
    let high_gemini = account("high@gmail.com", 1.0, 1.0, 0.9, None, false);
    assert_eq!(
        find_healthiest_profile(&[low_gemini, high_gemini.clone()], None, false)
            .map(|best| best.email),
        Some("high@gmail.com".into())
    );
    let twin = account("twin@gmail.com", 1.0, 1.0, 0.9, None, false);
    assert_eq!(
        find_healthiest_profile(&[high_gemini, twin], Some("twin@gmail.com"), false)
            .map(|best| best.email),
        Some("twin@gmail.com".into())
    );
}

#[test]
fn falls_back_to_the_bucketed_pool_for_snapshots_cached_without_default_model_id() {
    let mut old = account("old@gmail.com", 0.1, 1.0, 1.0, None, false);
    old.default_model_id = None;
    assert_eq!(
        rank_profile_health(&old)
            .agent_pool
            .map(|pool| pool.fraction),
        Some(0.1)
    );
}

#[test]
fn ranks_by_overall_average_when_no_agent_pool_exists() {
    let dry = Snapshot {
        email: "dry@gmail.com".into(),
        models: vec![ob_agy::ModelQuota {
            label: "Gemini".into(),
            model_ids: vec!["g".into()],
            remaining_percentage: Some(0.0),
            is_exhausted: true,
            reset_time: None,
            time_until_reset_ms: None,
            group_name: None,
        }],
        ..Snapshot::default()
    };
    let wet = Snapshot {
        email: "wet@gmail.com".into(),
        models: vec![ob_agy::ModelQuota {
            label: "Gemini".into(),
            model_ids: vec!["g".into()],
            remaining_percentage: Some(0.6),
            is_exhausted: false,
            reset_time: None,
            time_until_reset_ms: None,
            group_name: None,
        }],
        ..Snapshot::default()
    };
    assert_eq!(
        find_healthiest_profile(&[dry, wet], None, false).map(|best| best.email),
        Some("wet@gmail.com".into())
    );
    let empty = rank_profile_health(&Snapshot {
        email: "empty@gmail.com".into(),
        ..Snapshot::default()
    });
    assert_eq!(empty.avg_quota_percentage, 0);
    assert_eq!(empty.exhausted_count, 0);
    assert_eq!(empty.other_fraction, 0.0);
}

#[test]
fn keeps_the_active_account_while_it_still_has_capacity() {
    let active = account("active@gmail.com", 0.2, 1.0, 0.1, None, false);
    let better = account("better@gmail.com", 0.9, 1.0, 1.0, None, false);
    assert_eq!(
        find_healthiest_profile(&[active.clone(), better.clone()], None, false)
            .map(|best| best.email),
        Some("better@gmail.com".into())
    );
    assert_eq!(
        find_healthiest_profile(&[active, better], Some("active@gmail.com"), true)
            .map(|best| best.email),
        Some("active@gmail.com".into())
    );
}

#[test]
fn switches_away_when_the_active_account_is_exhausted() {
    let active = account("active@gmail.com", 0.0, 1.0, 0.0, Some(3 * DAY), true);
    let better = account("better@gmail.com", 0.5, 1.0, 0.5, None, false);
    assert_eq!(
        find_healthiest_profile(&[active, better], Some("active@gmail.com"), true)
            .map(|best| best.email),
        Some("better@gmail.com".into())
    );
}

#[test]
fn removes_catalog_entries_safely() {
    let harness = Harness::new();
    let email = "cat-test@example.com";
    let mut models = BTreeMap::new();
    models.insert("gemini-test".to_string(), "Gemini Test".to_string());
    save_catalog(&harness.vault_dir, email, &models);
    assert!(load_catalog(&harness.vault_dir, email).is_some());
    remove_catalog(&harness.vault_dir, email);
    assert!(load_catalog(&harness.vault_dir, email).is_none());
    remove_catalog(&harness.vault_dir, email);
}

#[test]
fn creates_and_returns_persistent_browser_shim_dir() {
    let harness = Harness::new();
    let dir = browser_shim_dir(&harness.vault_dir);
    assert!(dir.exists());
    assert!(dir.to_string_lossy().contains("browser-shim"));
}

#[test]
fn pick_default_falls_back_to_the_first_profile_when_none_is_active() {
    let harness = Harness::new();
    harness.seed_profile("a@example.com", None, false);
    harness.seed_profile("b@example.com", None, false);
    let index = harness.vault().load_index().expect("index");
    let chosen = pick_default(&harness.live(), &*harness.keyring, &index).expect("default");
    assert_eq!(chosen.email, "a@example.com");
}

#[test]
fn pick_default_errors_when_there_are_no_profiles() {
    let harness = Harness::new();
    let index = VaultIndex::default();
    let error = pick_default(&harness.live(), &*harness.keyring, &index).expect_err("no profiles");
    assert!(error.message().contains("no profiles found"));
}

#[test]
fn keyring_backed_secrets_win_over_the_file_fallback() {
    let harness = Harness::with_keyring(MemoryKeyring::new());
    let email = "keyring@example.com";
    let vault = harness.vault();
    vault.set_secret(email, &Harness::blob(email)).expect("set");
    std::fs::create_dir_all(vault.secrets_dir()).expect("secrets dir");
    let file = vault.secrets_dir().join(
        email
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>(),
    );
    std::fs::write(&file, "{\"stale\":true}").expect("stale file");
    assert_eq!(
        vault.get_secret(email).as_deref(),
        Some(Harness::blob(email).as_str())
    );
}

#[test]
fn profile_metadata_round_trips_through_the_index() {
    let harness = Harness::new();
    harness.seed_profile("a@example.com", Some("work"), false);
    let index = harness.vault().load_index().expect("index");
    assert_eq!(index.profiles.len(), 1);
    let profile: &ProfileMeta = &index.profiles[0];
    assert_eq!(profile.label.as_deref(), Some("work"));
    assert_eq!(profile.fingerprint, ob_agy::fingerprint("a@example.com"));
}
