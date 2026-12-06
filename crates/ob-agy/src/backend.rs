//! Subprocess seam for everything `agy` does: usage, models, update, launch, and
//! process discovery. Tests replace the whole crate-facing surface with a fake.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::agy::{final_frame, parse_agy_version};
use crate::error::Error;
use crate::usage::{Snapshot, parse_agy_usage};

pub const USAGE_TIMEOUT: Duration = Duration::from_secs(30);
pub const MODELS_TIMEOUT: Duration = Duration::from_secs(60);
pub const UPDATE_TIMEOUT: Duration = Duration::from_secs(600);
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
pub struct Captured {
    pub code: i32,
    pub output: String,
}

pub trait Backend {
    /// Quota for one profile, read through the official `agy usage --json` command.
    fn fetch_usage(&self, email: &str, now_ms: i64) -> std::result::Result<Snapshot, String> {
        let captured = self.run_captured(&string_args(&["usage", "--json"]), USAGE_TIMEOUT)?;
        if captured.code != 0 {
            return Err(usage_failure(&captured));
        }
        let snapshot = parse_agy_usage(&captured.output, email, now_ms)
            .map_err(|err| err.message().to_string())?;
        if snapshot.quota_groups.as_ref().is_none_or(Vec::is_empty) {
            return Err("agy usage returned no quota groups".to_string());
        }
        Ok(snapshot)
    }

    fn run_captured(
        &self,
        args: &[String],
        timeout: Duration,
    ) -> std::result::Result<Captured, String>;
    fn launch(
        &self,
        args: &[String],
        env: Option<&BTreeMap<String, String>>,
    ) -> std::result::Result<i32, String>;
    /// Full command lines of running processes (`ps -Ao args=` on Unix).
    fn ps_output(&self) -> std::result::Result<String, String>;
    fn agy_path(&self) -> Option<PathBuf>;
    fn agy_version(&self) -> Option<String>;
}

/// Last non-empty line of failed `agy usage` output, which is agy's own message.
fn usage_failure(captured: &Captured) -> String {
    captured
        .output
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(final_frame)
        .unwrap_or_else(|| format!("agy usage exited {}", captured.code))
}

pub fn string_args(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_string()).collect()
}

pub fn captured_error(context: &str, err: impl std::fmt::Display) -> Error {
    Error::internal(format!("{context}: {err}"))
}

/// Spawns the real `agy` binary.
#[derive(Debug, Default, Clone, Copy)]
pub struct CliBackend;

impl CliBackend {
    fn executable(&self) -> PathBuf {
        self.agy_path().unwrap_or_else(|| PathBuf::from("agy"))
    }
}

impl Backend for CliBackend {
    fn run_captured(
        &self,
        args: &[String],
        timeout: Duration,
    ) -> std::result::Result<Captured, String> {
        let mut command = std::process::Command::new(self.executable());
        command.args(args);
        command.stdout(std::process::Stdio::piped());
        command.stderr(std::process::Stdio::piped());
        run_with_timeout(command, timeout)
    }

    fn launch(
        &self,
        args: &[String],
        env: Option<&BTreeMap<String, String>>,
    ) -> std::result::Result<i32, String> {
        let mut command = std::process::Command::new(self.executable());
        command.args(args);
        if let Some(env) = env {
            for (key, value) in env {
                command.env(key, value);
            }
        }
        let status = command
            .status()
            .map_err(|err| format!("could not launch agy: {err}"))?;
        Ok(exit_code(status))
    }

    fn ps_output(&self) -> std::result::Result<String, String> {
        let output = if cfg!(windows) {
            let mut command = std::process::Command::new("powershell.exe");
            command.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-CimInstance Win32_Process | ForEach-Object CommandLine",
            ]);
            command.output()
        } else {
            let mut command = std::process::Command::new("ps");
            command.args(["-Ao", "args="]);
            command.output()
        };
        let output = output.map_err(|err| err.to_string())?;
        if !output.status.success() {
            return Ok(String::new());
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn agy_path(&self) -> Option<PathBuf> {
        let probe = if cfg!(windows) { "where" } else { "which" };
        let output = std::process::Command::new(probe).arg("agy").output().ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let first = text.lines().next()?.trim();
        if first.is_empty() {
            None
        } else {
            Some(PathBuf::from(first))
        }
    }

    fn agy_version(&self) -> Option<String> {
        let captured = self
            .run_captured(&string_args(&["--version"]), VERSION_TIMEOUT)
            .ok()?;
        parse_agy_version(&captured.output)
    }
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    // A signal-terminated child has no exit code. Report it the way a shell does
    // (128 + signal) so a kill is never mistaken for success.
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    1
}

fn run_with_timeout(
    mut command: std::process::Command,
    timeout: Duration,
) -> std::result::Result<Captured, String> {
    let mut child = command
        .spawn()
        .map_err(|err| format!("could not launch agy: {err}"))?;
    let sink = Arc::new(Mutex::new(Vec::<u8>::new()));
    let mut readers = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        readers.push(spawn_reader(stdout, Arc::clone(&sink)));
    }
    if let Some(stderr) = child.stderr.take() {
        readers.push(spawn_reader(stderr, Arc::clone(&sink)));
    }

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err.to_string());
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            for reader in readers.drain(..) {
                let _ = reader.join();
            }
            return Err(format!(
                "agy did not finish within {}s",
                timeout.as_secs().max(1)
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    for reader in readers {
        let _ = reader.join();
    }
    let bytes = sink
        .lock()
        .map_err(|poisoned| poisoned.to_string())?
        .clone();
    Ok(Captured {
        code: exit_code(status),
        output: String::from_utf8_lossy(&bytes).into_owned(),
    })
}

fn spawn_reader(
    mut reader: impl Read + Send + 'static,
    sink: Arc<Mutex<Vec<u8>>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buffer = [0u8; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => {
                    if let Ok(mut sink) = sink.lock() {
                        sink.extend_from_slice(&buffer[..read]);
                    }
                }
                Err(_) => break,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kills_a_subprocess_that_exceeds_its_timeout() {
        #[cfg(unix)]
        {
            let mut command = std::process::Command::new("sh");
            command.args(["-c", "sleep 5"]);
            command.stdout(std::process::Stdio::piped());
            command.stderr(std::process::Stdio::piped());
            let error = run_with_timeout(command, Duration::from_millis(100)).expect_err("timeout");
            assert!(error.contains("did not finish"), "{error}");
        }
    }

    #[test]
    fn reports_a_signal_terminated_child_as_a_failure() {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt as _;
            assert_eq!(exit_code(std::process::ExitStatus::from_raw(0)), 0);
            assert_eq!(exit_code(std::process::ExitStatus::from_raw(9)), 137);
            assert_eq!(exit_code(std::process::ExitStatus::from_raw(15)), 143);
        }
    }

    #[test]
    fn captures_fast_subprocess_output() {
        #[cfg(unix)]
        {
            let mut command = std::process::Command::new("sh");
            command.args(["-c", "printf hello"]);
            command.stdout(std::process::Stdio::piped());
            command.stderr(std::process::Stdio::piped());
            let captured = run_with_timeout(command, Duration::from_secs(5)).expect("run");
            assert_eq!(captured.code, 0);
            assert_eq!(captured.output, "hello");
        }
    }
}
