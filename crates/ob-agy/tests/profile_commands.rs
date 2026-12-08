#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{Harness, json};
use ob_agy::vault::{PENDING_ACCOUNT, ProfileMeta, SWITCH_BACKUP_ACCOUNT, VaultIndex, fingerprint};

fn labeled_index(emails: &[&str], labels: &[&str]) -> VaultIndex {
    VaultIndex {
        version: 1,
        active: None,
        profiles: emails
            .iter()
            .zip(labels)
            .map(|(email, label)| ProfileMeta {
                email: (*email).to_string(),
                label: Some((*label).to_string()),
                disabled: None,
                fingerprint: fingerprint(email),
                added_at: String::new(),
                last_used: None,
            })
            .collect(),
    }
}

#[test]
fn switches_an_active_account_to_a_usable_alternative_and_still_fetches_disabled_usage() {
    let harness = Harness::new();
    let e = harness.seed_three();
    harness.quota(&e[0], 0.0);
    harness.quota(&e[1], 0.5);
    harness.quota(&e[2], 0.0);

    harness.run_ok(&["disable", "3"]);
    harness.run_ok(&["disable", "1"]);
    assert_eq!(harness.usage_calls(), vec![e[1].clone()]);
    assert_eq!(harness.active().as_deref(), Some(e[1].as_str()));

    harness.backend.usage_calls.borrow_mut().clear();
    harness.run_ok(&["use", "best", "--refresh"]);
    assert_eq!(harness.usage_calls(), vec![e[1].clone()]);
    assert!(harness.run_err(&["use", "1"]).contains("disabled"));
    assert!(harness.run_err(&["run", "1"]).contains("disabled"));

    harness.backend.usage_calls.borrow_mut().clear();
    let all = harness.run_ok(&["usage", "--all", "--json"]);
    assert_eq!(
        harness.usage_calls(),
        vec![e[0].clone(), e[1].clone(), e[2].clone()]
    );
    let entries = json(&all);
    let disabled: Vec<bool> = entries
        .as_array()
        .expect("array")
        .iter()
        .map(|entry| entry["disabled"].as_bool().expect("disabled"))
        .collect();
    assert_eq!(disabled, vec![true, false, true]);

    assert!(
        harness
            .run_ok(&["usage", "1"])
            .stdout
            .contains("[disabled]")
    );

    let stats = json(&harness.run_ok(&["stats", "--json"]));
    assert_eq!(stats["stats"]["totalProfiles"], 1);

    assert!(harness.run_err(&["disable", "2"]).contains("enabled"));
    let index = harness.vault().load_index().expect("index");
    assert!(!index.find(&e[1]).expect("b").is_disabled());

    harness.run_ok(&["enable", "3"]);
    harness.run_ok(&["use", "3"]);
    assert_eq!(harness.active().as_deref(), Some(e[2].as_str()));
}

#[test]
fn stays_on_a_cached_healthy_active_account_without_another_quota_call() {
    let harness = Harness::new();
    let e = harness.seed_three();
    harness.quota(&e[0], 0.5);
    harness.run_ok(&["usage", "--json"]);
    harness.backend.usage_calls.borrow_mut().clear();

    harness.run_ok(&["use", "best"]);
    assert!(harness.usage_calls().is_empty());
    assert_eq!(harness.active().as_deref(), Some(e[0].as_str()));
}

#[test]
fn auto_switches_only_inside_the_active_profile_label_group() {
    let harness = Harness::new();
    let e = harness.seed_three();
    harness.set_index(&labeled_index(
        &[&e[0], &e[1], &e[2]],
        &["TRIAL-1", "PRO-1", "TRIAL-2"],
    ));
    harness.write_live(&e[0]);
    harness.quota(&e[0], 0.0);
    harness.quota(&e[1], 1.0);
    harness.quota(&e[2], 0.2);

    harness.run_ok(&["use", "best", "--refresh"]);
    assert_eq!(harness.active().as_deref(), Some(e[2].as_str()));
    assert!(!harness.usage_calls().contains(&e[1]));
}

#[test]
fn replaces_a_disabled_active_profile_only_from_its_label_group() {
    let harness = Harness::new();
    let e = harness.seed_three();
    harness.set_index(&labeled_index(
        &[&e[0], &e[1], &e[2]],
        &["TRIAL-1", "PRO-1", "TRIAL-2"],
    ));
    harness.write_live(&e[0]);
    for email in &e {
        harness.quota(email, 0.5);
    }

    harness.run_ok(&["disable", "1"]);
    assert_eq!(harness.active().as_deref(), Some(e[2].as_str()));
    assert!(!harness.usage_calls().contains(&e[1]));
}

#[test]
fn keeps_an_exhausted_grouped_account_rather_than_leaving_its_group() {
    let harness = Harness::new();
    let e = harness.seed_three();
    let two = labeled_index(&[&e[0], &e[1]], &["PRO-1", "TRIAL-1"]);
    let mut index = two;
    index.profiles.truncate(2);
    harness.set_index(&index);
    harness.write_live(&e[0]);
    harness.quota(&e[0], 0.0);
    harness.quota(&e[1], 1.0);

    let outcome = harness.run_ok(&["use", "best", "--refresh"]);
    assert_eq!(harness.active().as_deref(), Some(e[0].as_str()));
    assert!(!harness.usage_calls().contains(&e[1]));
    assert!(outcome.stdout.contains("no PRO account above 5% remaining"));
}

#[test]
fn refuses_to_disable_the_last_account_in_a_group_instead_of_crossing_groups() {
    let harness = Harness::new();
    let e = harness.seed_three();
    let mut index = labeled_index(&[&e[0], &e[1]], &["PRO-1", "TRIAL-1"]);
    index.profiles.truncate(2);
    harness.set_index(&index);
    harness.write_live(&e[0]);
    harness.quota(&e[0], 0.5);
    harness.quota(&e[1], 0.5);

    let error = harness.run_err(&["disable", "1"]);
    assert!(error.contains("group PRO"), "{error}");
    let index = harness.vault().load_index().expect("index");
    assert!(!index.find(&e[0]).expect("a").is_disabled());
    assert_eq!(harness.active().as_deref(), Some(e[0].as_str()));
    assert_eq!(
        harness.live_raw().as_deref(),
        Some(Harness::blob(&e[0]).as_str())
    );
}

#[test]
fn stores_a_global_auto_switch_reserve() {
    let harness = Harness::new();
    harness.seed_three();
    assert!(
        harness
            .run_ok(&["min"])
            .stdout
            .contains("min remaining: 5%")
    );
    assert!(harness.run_ok(&["min", "12.5%"]).stdout.contains("12.5%"));
    assert!(
        harness
            .run_ok(&["min"])
            .stdout
            .contains("min remaining: 12.5%")
    );
    assert!(
        harness
            .run_err(&["min", "150"])
            .contains("between 0 and 100")
    );
}

#[test]
fn stays_put_when_no_account_in_the_group_is_above_the_reserve() {
    let harness = Harness::new();
    let e = harness.seed_three();
    harness.set_index(&labeled_index(
        &[&e[0], &e[1], &e[2]],
        &["TRIAL-1", "TRIAL-2", "PRO-1"],
    ));
    harness.write_live(&e[0]);
    harness.quota(&e[0], 0.02);
    harness.quota(&e[1], 0.05);
    harness.quota(&e[2], 1.0);

    let outcome = harness.run_ok(&["use", "best", "--refresh"]);
    assert_eq!(harness.active().as_deref(), Some(e[0].as_str()));
    assert_eq!(
        harness.live_raw().as_deref(),
        Some(Harness::blob(&e[0]).as_str())
    );
    assert!(!harness.usage_calls().contains(&e[2]));
    assert!(
        outcome
            .stdout
            .contains("no TRIAL account above 5% remaining")
    );
}

#[test]
fn respects_a_configured_higher_reserve() {
    let harness = Harness::new();
    let e = harness.seed_three();
    let mut index = labeled_index(&[&e[0], &e[1]], &["TRIAL-1", "TRIAL-2"]);
    index.profiles.truncate(2);
    harness.set_index(&index);
    harness.write_live(&e[0]);
    harness.quota(&e[0], 0.4);
    harness.quota(&e[1], 0.6);

    harness.run_ok(&["min", "50"]);
    harness.run_ok(&["use", "best", "--refresh"]);
    assert_eq!(harness.active().as_deref(), Some(e[1].as_str()));
}

#[test]
fn does_not_launch_agy_when_no_account_is_above_the_reserve() {
    let harness = Harness::new();
    let e = harness.seed_three();
    let mut index = labeled_index(&[&e[0], &e[1]], &["TRIAL-1", "TRIAL-2"]);
    index.profiles.truncate(2);
    harness.set_index(&index);
    harness.write_live(&e[0]);
    harness.quota(&e[0], 0.01);
    harness.quota(&e[1], 0.01);

    let error = harness.run_err(&["run", "best", "--refresh"]);
    assert!(error.contains("agy not launched"), "{error}");
    assert!(harness.backend.launch_calls.borrow().is_empty());
    assert_eq!(
        harness.live_raw().as_deref(),
        Some(Harness::blob(&e[0]).as_str())
    );
}

#[test]
fn adopts_an_unknown_live_credential_with_a_supplied_email_and_no_fetch() {
    let harness = Harness::new();
    harness.seed_three();
    harness.write_live("new@example.com");

    harness.run_ok(&["adopt", "--email", "new@example.com", "--label", "new"]);
    let index = harness.vault().load_index().expect("index");
    assert_eq!(
        index
            .find("new@example.com")
            .and_then(|profile| profile.label.as_deref()),
        Some("new")
    );
    assert_eq!(
        harness.live_raw().as_deref(),
        Some(Harness::blob("new@example.com").as_str())
    );
    assert!(harness.usage_calls().is_empty());
}

#[test]
fn restores_a_credential_left_by_an_interrupted_quota_switch() {
    let harness = Harness::new();
    let e = harness.seed_three();
    harness
        .vault()
        .set_secret(SWITCH_BACKUP_ACCOUNT, &Harness::blob(&e[0]))
        .expect("backup");
    harness.write_live(&e[1]);

    harness.run_ok(&["list"]);
    assert_eq!(
        harness.live_raw().as_deref(),
        Some(Harness::blob(&e[0]).as_str())
    );
    assert_eq!(harness.secret(SWITCH_BACKUP_ACCOUNT), None);
}

#[test]
fn keeps_the_current_account_available_when_replacement_quota_cannot_be_read() {
    let harness = Harness::new();
    let e = harness.seed_three();
    harness.usage_error(&e[0], "offline");
    harness.usage_error(&e[1], "offline");
    harness.usage_error(&e[2], "offline");

    let error = harness.run_err(&["disable", "1"]);
    assert!(error.contains("quota"), "{error}");
    assert_eq!(
        harness.live_raw().as_deref(),
        Some(Harness::blob(&e[0]).as_str())
    );
    let index = harness.vault().load_index().expect("index");
    assert!(!index.find(&e[0]).expect("a").is_disabled());
}

#[test]
fn refuses_auto_switch_when_the_live_credential_is_not_a_saved_profile() {
    let harness = Harness::new();
    harness.seed_three();
    harness.write_live("unknown@example.com");
    let error = harness.run_err(&["use", "best"]);
    assert!(error.contains("not a saved profile"), "{error}");
    assert_eq!(
        harness.live_raw().as_deref(),
        Some(Harness::blob("unknown@example.com").as_str())
    );
}

#[test]
fn restores_the_previous_credential_when_a_new_sign_in_cannot_be_named() {
    let harness = Harness::new();
    let e = harness.seed_three();
    harness.set_launch_live(&Harness::blob("new@example.com"));

    let error = harness.run_err(&["login", "new", "--default-browser"]);
    assert!(error.contains("--email"), "{error}");
    assert_eq!(
        harness.live_raw().as_deref(),
        Some(Harness::blob(&e[0]).as_str())
    );
    assert_eq!(harness.secret(PENDING_ACCOUNT), None);
}

#[test]
fn restores_the_previous_credential_when_the_new_token_is_malformed() {
    let harness = Harness::new();
    let e = harness.seed_three();
    harness.set_launch_live("not-json");

    let error = harness.run_err(&["login", "--email", "new@example.com", "--default-browser"]);
    assert!(error.contains("not JSON"), "{error}");
    assert_eq!(
        harness.live_raw().as_deref(),
        Some(Harness::blob(&e[0]).as_str())
    );
    assert_eq!(harness.secret(PENDING_ACCOUNT), None);
}

#[test]
fn restores_the_previous_credential_when_the_new_label_is_invalid() {
    let harness = Harness::new();
    let e = harness.seed_three();
    harness.set_launch_live(&Harness::blob("new@example.com"));

    let error = harness.run_err(&[
        "login",
        "list",
        "--email",
        "new@example.com",
        "--default-browser",
    ]);
    assert!(error.contains("command name"), "{error}");
    assert_eq!(
        harness.live_raw().as_deref(),
        Some(Harness::blob(&e[0]).as_str())
    );
    assert_eq!(harness.secret(PENDING_ACCOUNT), None);
}

#[test]
fn saves_a_new_sign_in_under_email_without_any_token_lookup() {
    let harness = Harness::new();
    harness.seed_three();
    harness.set_launch_live(&Harness::blob("new@example.com"));

    harness.run_ok(&[
        "login",
        "new",
        "--email",
        "new@example.com",
        "--default-browser",
    ]);
    let index = harness.vault().load_index().expect("index");
    assert!(index.find("new@example.com").is_some());
    assert_eq!(
        harness.live_raw().as_deref(),
        Some(Harness::blob("new@example.com").as_str())
    );
    assert_eq!(harness.secret(PENDING_ACCOUNT), None);
    assert!(harness.usage_calls().is_empty());
}

#[test]
fn refreshes_the_active_account_through_official_usage() {
    let harness = Harness::new();
    let e = harness.seed_three();
    harness.quota(&e[0], 0.5);

    harness.run_ok(&["refresh"]);
    assert_eq!(harness.usage_calls(), vec![e[0].clone()]);
    assert_eq!(harness.active().as_deref(), Some(e[0].as_str()));
    assert_eq!(
        harness.live_raw().as_deref(),
        Some(Harness::blob(&e[0]).as_str())
    );
}

#[test]
fn refreshes_a_disabled_account_without_switching_to_it_permanently() {
    let harness = Harness::new();
    let e = harness.seed_three();
    harness.run_ok(&["disable", "2"]);
    harness.quota(&e[1], 0.4);

    harness.run_ok(&["refresh", "2"]);
    assert_eq!(harness.usage_calls(), vec![e[1].clone()]);
    assert_eq!(
        harness.live_raw().as_deref(),
        Some(Harness::blob(&e[0]).as_str())
    );
    let index = harness.vault().load_index().expect("index");
    assert!(index.find(&e[1]).expect("b").is_disabled());
}

#[test]
fn restores_the_live_credential_when_refreshing_a_disabled_account_fails() {
    let harness = Harness::new();
    let e = harness.seed_three();
    harness.run_ok(&["disable", "2"]);
    harness.usage_error(&e[1], "offline");

    let error = harness.run_err(&["refresh", "2"]);
    assert!(error.contains("offline"), "{error}");
    assert_eq!(
        harness.live_raw().as_deref(),
        Some(Harness::blob(&e[0]).as_str())
    );
    assert_eq!(harness.secret(SWITCH_BACKUP_ACCOUNT), None);
}

#[test]
fn refuses_to_switch_while_agy_runs_unless_forced() {
    let harness = Harness::new();
    let e = harness.seed_three();
    harness.backend.running.set(true);

    let error = harness.run_err(&["use", "2"]);
    assert!(error.contains("agy is running"), "{error}");
    assert_eq!(harness.active().as_deref(), Some(e[0].as_str()));

    harness.run_ok(&["use", "2", "--force"]);
    assert_eq!(harness.active().as_deref(), Some(e[1].as_str()));
}

#[test]
fn writes_a_refreshed_token_back_to_the_profile_when_the_session_ends() {
    let harness = Harness::new();
    let e = harness.seed_three();
    let rotated = format!(
        r#"{{"extra":1,"token":{{"access_token":"new-access","refresh_token":"{}"}}}}"#,
        e[0]
    );
    harness.set_launch_live(&rotated);

    harness.run_ok(&["run", "1"]);
    assert_eq!(harness.secret(&e[0]).as_deref(), Some(rotated.as_str()));
    assert_eq!(harness.live_raw().as_deref(), Some(rotated.as_str()));
}

#[test]
fn falls_back_to_the_last_written_profile_when_the_refresh_token_rotates() {
    let harness = Harness::new();
    let e = harness.seed_three();
    let rotated = format!(
        r#"{{"extra":1,"token":{{"access_token":"new-access","refresh_token":"rotated-{}"}}}}"#,
        e[1]
    );
    harness.set_launch_live(&rotated);

    harness.run_ok(&["run", "2"]);
    assert_eq!(harness.secret(&e[1]).as_deref(), Some(rotated.as_str()));
    let index = harness.vault().load_index().expect("index");
    assert_eq!(
        index.find(&e[1]).expect("b").fingerprint,
        fingerprint(&format!("rotated-{}", e[1]))
    );
    assert_eq!(harness.active().as_deref(), Some(e[1].as_str()));
}

#[test]
fn falls_back_to_the_active_profile_when_a_plain_run_rotates_the_token() {
    let harness = Harness::new();
    let e = harness.seed_three();
    let rotated = format!(
        r#"{{"extra":1,"token":{{"access_token":"new-access","refresh_token":"rotated-{}"}}}}"#,
        e[0]
    );
    harness.set_launch_live(&rotated);

    harness.run_ok(&["run"]);
    assert_eq!(harness.secret(&e[0]).as_deref(), Some(rotated.as_str()));
    assert_eq!(harness.active().as_deref(), Some(e[0].as_str()));
}

#[test]
fn restores_a_login_left_pending_by_an_interrupted_sign_in() {
    let harness = Harness::new();
    let e = harness.seed_three();
    std::fs::remove_file(harness.live().token_path()).expect("no live credential");
    harness
        .vault()
        .set_secret(PENDING_ACCOUNT, &Harness::blob(&e[0]))
        .expect("pending backup");

    harness.run_ok(&["list"]);
    assert_eq!(
        harness.live_raw().as_deref(),
        Some(Harness::blob(&e[0]).as_str())
    );
    assert_eq!(harness.secret(PENDING_ACCOUNT), None);
}

#[test]
fn creates_the_cross_process_lock_under_the_onebridge_home() {
    let harness = Harness::new();
    harness.seed_three();
    harness.run_ok(&["list"]);
    assert!(harness.onebridge_home.join("agy-live.lock").exists());
}

#[test]
fn detects_model_catalog_additions_removals_and_renames_after_an_update_check() {
    let harness = Harness::new();
    let e = harness.seed_three();
    harness.backend.models_output.borrow_mut().clear();
    harness
        .backend
        .models_output
        .borrow_mut()
        .push_str("model-a\tModel A\nmodel-b\tModel B\n");
    let first = harness.run_ok(&["update", "--check"]).stdout;
    assert!(first.contains("baseline recorded"), "{first}");

    *harness.backend.models_output.borrow_mut() =
        "model-b\tModel B Renamed\nmodel-c\tModel C\n".to_string();
    let second = harness.run_ok(&["update", "--check"]).stdout;
    assert!(second.contains("model changes:"), "{second}");
    assert!(second.contains("+ new"), "{second}");
    assert!(second.contains("~ renamed"), "{second}");
    assert!(second.contains("- gone"), "{second}");
    let catalog = ob_agy::catalog::load_catalog(&harness.vault_dir, &e[0]).expect("catalog");
    assert!(catalog.contains_key("model-c"));
}

#[test]
fn status_reports_an_unrecognised_live_credential_without_touching_it() {
    let harness = Harness::new();
    harness.seed_three();
    harness.write_live("unknown@example.com");
    let status = harness.run_ok(&["status", "--json"]).stdout;
    let value: serde_json::Value = serde_json::from_str(status.trim()).expect("json");
    assert_eq!(value["signedIn"], true);
    assert_eq!(value["activeProfile"], serde_json::Value::Null);
    assert!(value["unknownFingerprint"].as_str().is_some());
    assert_eq!(
        harness.live_raw().as_deref(),
        Some(Harness::blob("unknown@example.com").as_str())
    );
}

#[test]
fn check_profile_usage_cleans_up_switch_backup_when_live_write_fails() {
    let harness = Harness::new();
    let e = harness.seed_three();
    harness.quota(&e[0], 0.0);
    harness.quota(&e[1], 0.5);
    // Corrupt the last profile's stored secret so live.write_raw fails after saving _switch.
    harness
        .vault()
        .set_secret(&e[2], "not-valid-agy-json")
        .expect("store corrupt secret");

    harness.run_ok(&["use", "best", "--refresh"]);
    assert_eq!(
        harness.secret(SWITCH_BACKUP_ACCOUNT),
        None,
        "_switch backup must be cleaned up when write_raw fails"
    );
    assert_eq!(
        harness.active().as_deref(),
        Some(e[1].as_str()),
        "healthy sibling b must still be selected"
    );
}

#[test]
fn cmd_login_keeps_pending_backup_when_restore_fails_and_preserves_concurrent_index_edits() {
    // Part A: when restore_live fails during a cancelled login, _pending must NOT be deleted.
    let harness = Harness::new();
    let e = harness.seed_three();
    let token_path = harness.live().token_path().to_path_buf();
    *harness.backend.launch_hook.borrow_mut() = Some(Box::new(move || {
        // Plant a directory at the token path so rename/write_raw fails during restore_live.
        let _ = std::fs::remove_file(&token_path);
        std::fs::create_dir_all(&token_path).expect("block token path with dir");
    }));

    let err = harness.run_err(&["login", "--default-browser"]);
    assert!(err.contains("no new sign-in"), "{err}");
    assert_eq!(
        harness.secret(PENDING_ACCOUNT).as_deref(),
        Some(Harness::blob(&e[0]).as_str()),
        "_pending backup must be kept when restore_live fails"
    );

    // Once the path is cleared, crash recovery restores the previous credential cleanly.
    std::fs::remove_dir_all(harness.live().token_path()).expect("unblock token path");
    harness.run_ok(&["list"]);
    assert_eq!(
        harness.live_raw().as_deref(),
        Some(Harness::blob(&e[0]).as_str())
    );
    assert_eq!(harness.secret(PENDING_ACCOUNT), None);

    // Part B: edits to profiles.json made while agy is running must survive cmd_login.
    let harness2 = Harness::new();
    let e2 = harness2.seed_three();
    let token_path2 = harness2.live().token_path().to_path_buf();
    let vault_dir2 = harness2.vault_dir.clone();
    let target_email = e2[1].clone();
    *harness2.backend.launch_hook.borrow_mut() = Some(Box::new(move || {
        // Concurrent process labels profile 2 while agy login is running.
        let keyring = ob_agy::keyring::MemoryKeyring::failing();
        let vault = ob_agy::Vault::new(vault_dir2.clone(), &keyring);
        let idx = vault.load_index().expect("load index");
        let mut p = idx.find(&target_email).expect("p2").clone();
        p.label = Some("concurrent".to_string());
        let updated = ob_agy::vault::upsert(&idx, p);
        vault.save_index(&updated).expect("save concurrent label");
        // And user completes login as new@example.com.
        std::fs::write(&token_path2, Harness::blob("new@example.com")).expect("write new login");
    }));

    harness2.run_ok(&["login", "--email", "new@example.com", "--default-browser"]);
    let index = harness2.vault().load_index().expect("index");
    assert_eq!(
        index.find(&e2[1]).and_then(|p| p.label.as_deref()),
        Some("concurrent"),
        "cmd_login must reload profiles.json after launch instead of clobbering concurrent edits"
    );
}
