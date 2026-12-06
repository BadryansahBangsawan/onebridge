#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::Harness;

#[test]
fn prints_its_version() {
    let harness = Harness::new();
    assert_eq!(harness.run_ok(&["--version"]).stdout.trim(), "agyp 1.2.3");
    assert_eq!(harness.run_ok(&["version"]).stdout.trim(), "agyp 1.2.3");
}

#[test]
fn passes_doctor_without_touching_real_state() {
    let harness = Harness::new();
    let doctor = harness.run_ok(&["doctor"]).stdout;
    assert!(doctor.contains("keyring:") || doctor.contains("storage:"));
    assert!(doctor.contains("agy binary:"));
    assert!(doctor.contains("vault:"));
    assert!(doctor.contains("min remaining:"));
    assert!(doctor.contains("secrets stored"));
}

#[test]
fn run_cli_with_returns_the_process_exit_code() {
    use ob_agy::cli::{CliEnv, run_cli_with};
    let harness = Harness::new();
    let env = CliEnv {
        home: harness.home.clone(),
        vault_dir: harness.vault_dir.clone(),
        gemini_data_dir: Some(harness.home.clone()),
        onebridge_home: harness.onebridge_home.clone(),
        version: "9.9.9".to_string(),
        stdin_tty: false,
        stdout_tty: false,
        no_color: true,
        force_file_storage: true,
        base_path: "/usr/bin".to_string(),
    };
    assert_eq!(
        run_cli_with(
            &["version".to_string()],
            &env,
            &*harness.keyring,
            &*harness.backend,
            &common::NoBrowser,
            &*harness.clock,
        ),
        0
    );
    assert_eq!(
        run_cli_with(
            &["use".to_string()],
            &env,
            &*harness.keyring,
            &*harness.backend,
            &common::NoBrowser,
            &*harness.clock,
        ),
        1
    );
}
