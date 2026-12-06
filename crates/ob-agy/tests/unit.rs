#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::Harness;
use ob_agy::agy::force_file_storage;
use ob_agy::browser::{ChromeGuest, GuestBrowser, chrome_path};

#[test]
fn honours_agy_cli_force_file_token_storage_values() {
    for (value, expected) in [
        (Some("1"), true),
        (Some("true"), true),
        (Some("0"), false),
        (Some("false"), false),
        (Some(""), false),
        (None, false),
    ] {
        assert_eq!(force_file_storage(value), expected, "value {value:?}");
    }
}

#[test]
fn puts_a_shim_dir_first_on_path_and_points_it_at_chrome_in_guest_mode() {
    let Some(_chrome) = chrome_path() else {
        // No Chrome on this machine: agyp falls back to the default browser.
        return;
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let browser = ChromeGuest::new(dir.path().to_path_buf());
    let path = browser.guest_path("/existing").expect("guest path");
    let first = path.split(':').next().expect("first entry");
    let shim = std::fs::read_to_string(format!("{first}/xdg-open")).expect("shim script");
    assert!(shim.contains("--guest"));
    assert!(path.ends_with("/existing"));
}

#[test]
fn spinner_validates_its_duration_and_runs_a_short_demo() {
    let harness = Harness::new();
    assert!(
        harness
            .run_err(&["spinner", "-5"])
            .contains("positive number")
    );
    assert!(
        harness
            .run_err(&["spinner", "0"])
            .contains("positive number")
    );
    assert!(
        harness
            .run_err(&["spinner", "abc"])
            .contains("positive number")
    );
    let outcome = harness.run_ok(&["spinner", "0.05"]);
    assert!(outcome.stdout.contains("completed spinner demo"));
}

#[test]
fn maps_spin_and_loading_aliases_to_spinner() {
    let harness = Harness::new();
    assert!(
        harness
            .run_ok(&["spin", "0.01"])
            .stdout
            .contains("spinner demo")
    );
    assert!(
        harness
            .run_ok(&["loading", "0.01"])
            .stdout
            .contains("spinner demo")
    );
}
