//! The binary-facing entry point. `onebridge agy ...` and an `agyp` symlink both
//! call [`run_cli`]; the lead wires this crate into `crates/onebridge`.

use std::io::{IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};

use crate::agy::force_file_storage;
use crate::backend::{Backend, CliBackend};
use crate::browser::{ChromeGuest, GuestBrowser};
use crate::clock::{Clock, SystemClock};
use crate::commands::{Paths, Runtime, RuntimeOptions, run_with};
use crate::error::Error;
use crate::keyring::{Keyring, SystemKeyring};
use crate::render::Style;

#[derive(Debug, Clone)]
pub struct CliEnv {
    pub home: PathBuf,
    pub vault_dir: PathBuf,
    pub gemini_data_dir: Option<PathBuf>,
    pub onebridge_home: PathBuf,
    pub version: String,
    pub stdin_tty: bool,
    pub stdout_tty: bool,
    pub no_color: bool,
    pub force_file_storage: bool,
    pub base_path: String,
}

impl CliEnv {
    /// Reads the same variables agyp and OneBridge use.
    pub fn from_process() -> Self {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let vault_dir = std::env::var_os("AGYP_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".agy-profiler"));
        let gemini_data_dir = std::env::var_os("GEMINI_CLI_DATA_DIR").map(PathBuf::from);
        let onebridge_home = std::env::var_os("ONEBRIDGE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".onebridge"));
        let version = std::env::var("AGYP_VERSION")
            .ok()
            .filter(|version| !version.is_empty())
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
        Self {
            home,
            vault_dir,
            gemini_data_dir,
            onebridge_home,
            version,
            stdin_tty: std::io::stdin().is_terminal(),
            stdout_tty: std::io::stdout().is_terminal(),
            no_color: std::env::var_os("NO_COLOR").is_some(),
            force_file_storage: force_file_storage(
                std::env::var("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
                    .ok()
                    .as_deref(),
            ),
            base_path: std::env::var("PATH").unwrap_or_default(),
        }
    }

    pub fn paths(&self) -> Paths {
        Paths::new(
            self.vault_dir.clone(),
            self.gemini_data_dir.as_deref(),
            &self.home,
            self.onebridge_home.clone(),
        )
    }
}

/// Real process entry point: OS keyring, real `agy`, real Chrome adapter.
pub fn run_cli(args: Vec<String>, env: CliEnv) -> i32 {
    let keyring = SystemKeyring;
    let backend = CliBackend;
    let browser = ChromeGuest::new(env.vault_dir.clone());
    let clock = SystemClock;
    run_cli_with(&args, &env, &keyring, &backend, &browser, &clock)
}

/// Same dispatch with injectable seams. Tests use this; the binary uses [`run_cli`].
pub fn run_cli_with(
    args: &[String],
    env: &CliEnv,
    keyring: &dyn Keyring,
    backend: &dyn Backend,
    browser: &dyn GuestBrowser,
    clock: &dyn Clock,
) -> i32 {
    let style = Style {
        color: env.stdout_tty && !env.no_color,
    };
    let options = RuntimeOptions {
        version: env.version.clone(),
        stdin_tty: env.stdin_tty,
        style,
        force_file_storage: env.force_file_storage,
        base_path: env.base_path.clone(),
    };
    let mut out = std::io::stdout();
    let mut err = std::io::stderr();
    let mut stdin = std::io::stdin().lock();
    let mut runtime = Runtime::new(
        env.paths(),
        keyring,
        backend,
        browser,
        clock,
        &mut out,
        &mut err,
        &mut stdin,
        options,
    );
    let result = run_with(&mut runtime, args);
    let _ = out.flush();
    let _ = err.flush();
    match result {
        Ok(code) => code,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "error {}", error.message());
            1
        }
    }
}

/// Helper for the `onebridge` CLI: the vault path the binary should display.
pub fn vault_dir(home: &Path) -> PathBuf {
    std::env::var_os("AGYP_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".agy-profiler"))
}

/// Re-export for callers that only need the error type.
pub type CliResult = std::result::Result<i32, Error>;
