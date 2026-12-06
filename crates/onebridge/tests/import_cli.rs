//! End-to-end `onebridge import`: the subcommand is wired and a dry run leaves no database.

use std::path::Path;
use std::process::{Command, Output};

fn run(state_home: &Path, cli_home: &Path, key: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_onebridge"))
        .args(args)
        .env("ONEBRIDGE_HOME", cli_home)
        .env("ONEBRIDGE_MASTER_KEY_FILE", key)
        .env("HOME", state_home)
        .env_remove("FREEPI_TOKEN")
        .env_remove("FREEPI_CREDENTIALS")
        .env_remove("FREEPI_BRIDGE_DIR")
        .env_remove("FREECODE_BRIDGE_HOME")
        .env_remove("BRIDGE_HOME")
        .env_remove("WEB_CRED_FILE")
        .env_remove("AGYP_HOME")
        .env_remove("CPA_AUTH_DIR")
        .output()
        .expect("run onebridge")
}

fn fixture() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let cli_home = dir.path().join("onebridge-home");
    let state = dir.path().join("state");
    let accounts = state.join(".gemini-stealth-bridge/accounts");
    std::fs::create_dir_all(&accounts).expect("accounts dir");
    std::fs::write(
        accounts.join("workbook.json"),
        r#"{"email":"workbook@example.com","cookies":"SID=e2e-cookie-marker"}"#,
    )
    .expect("fixture");
    let key = dir.path().join("master.key");
    (dir, cli_home, key)
}

#[test]
fn dry_run_creates_no_database_and_writes_nothing() {
    let (_dir, cli_home, key) = fixture();
    let state = cli_home.parent().expect("home parent").join("state");
    let output = run(
        &state,
        &cli_home,
        &key,
        &["import", "--from", "gsb", "--dry-run"],
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("would add"), "stdout: {stdout}");
    assert!(stdout.contains("nothing written"));
    assert!(!stdout.contains("e2e-cookie-marker"));
    assert!(!cli_home.join("onebridge.db").exists());
}

#[test]
fn import_writes_accounts_and_a_second_run_updates_them() {
    let (_dir, cli_home, key) = fixture();
    let state = cli_home.parent().expect("home parent").join("state");
    let first = run(&state, &cli_home, &key, &["import", "--from", "gsb"]);
    assert!(
        first.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let stdout = String::from_utf8_lossy(&first.stdout);
    assert!(stdout.contains("added"), "stdout: {stdout}");
    assert!(cli_home.join("onebridge.db").exists());

    let second = run(&state, &cli_home, &key, &["import", "--from", "gsb"]);
    assert!(second.status.success());
    let stdout = String::from_utf8_lossy(&second.stdout);
    assert!(stdout.contains("updated"), "stdout: {stdout}");
    assert!(stdout.contains("0 added"));
}

#[test]
fn an_unknown_source_is_a_usage_error() {
    let (_dir, cli_home, key) = fixture();
    let state = cli_home.parent().expect("home parent").join("state");
    let output = run(&state, &cli_home, &key, &["import", "--from", "nope"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unknown source"));
}
