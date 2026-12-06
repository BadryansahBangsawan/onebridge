//! Sends agy's OAuth page to a throwaway Chrome guest window instead of the
//! normal browser. agy opens links through `open`/`xdg-open` resolved on PATH, so
//! we put a shim with those names first on PATH for the child process.
//!
//! Guest mode matters because agy's sign-in is a normal Google web session: in the
//! default browser it picks up whichever account is already signed in and leaves the
//! new one behind. A guest window shares no cookies with the user's profile either way.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub trait GuestBrowser {
    /// PATH value for a child agy, or None when Chrome is not installed.
    fn guest_path(&self, base_path: &str) -> Option<String>;
}

/// Chrome-family browser adapter that keeps shims under the agy vault.
#[derive(Debug, Clone)]
pub struct ChromeGuest {
    vault_dir: PathBuf,
}

impl ChromeGuest {
    pub fn new(vault_dir: PathBuf) -> Self {
        Self { vault_dir }
    }
}

impl GuestBrowser for ChromeGuest {
    fn guest_path(&self, base_path: &str) -> Option<String> {
        let chrome = chrome_path()?;
        let dir = browser_shim_dir(&self.vault_dir);
        std::fs::create_dir_all(&dir).ok()?;
        set_dir_mode(&dir);

        let marker = dir.join(".chrome-path");
        let chrome_text = chrome.to_string_lossy().into_owned();
        let needs_setup = std::fs::read_to_string(&marker)
            .map(|seen| seen != chrome_text)
            .unwrap_or(true)
            || !shim_exists(&dir);

        if needs_setup {
            write_shims(&dir, &chrome_text)?;
            let _ = std::fs::write(&marker, &chrome_text);
        }

        let separator = if cfg!(windows) { ';' } else { ':' };
        Some(format!("{}{separator}{base_path}", dir.display()))
    }
}

/// Absolute path to a Chrome-family browser, or None if none is installed.
#[allow(clippy::needless_return)]
pub fn chrome_path() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let candidates = [
            PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
            home.join("Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
            PathBuf::from("/Applications/Chromium.app/Contents/MacOS/Chromium"),
        ];
        return candidates.into_iter().find(|path| path.exists());
    }
    #[cfg(windows)]
    {
        let mut candidates = Vec::new();
        for key in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
            if let Some(root) = std::env::var_os(key) {
                candidates.push(PathBuf::from(root).join("Google/Chrome/Application/chrome.exe"));
            }
        }
        return candidates.into_iter().find(|path| path.exists());
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for name in [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
        ] {
            if let Ok(output) = std::process::Command::new("which").arg(name).output() {
                if output.status.success() {
                    let text = String::from_utf8_lossy(&output.stdout);
                    if let Some(first) = text.lines().next() {
                        if !first.trim().is_empty() {
                            return Some(PathBuf::from(first.trim()));
                        }
                    }
                }
            }
        }
        None
    }
}

pub fn browser_shim_dir(vault_dir: &Path) -> PathBuf {
    let dir = vault_dir.join("browser-shim");
    let _ = std::fs::create_dir_all(&dir);
    set_dir_mode(&dir);
    dir
}

fn shim_exists(dir: &Path) -> bool {
    let name = if cfg!(windows) {
        "rundll32.cmd"
    } else {
        "xdg-open"
    };
    dir.join(name).exists()
}

fn write_shims(dir: &Path, chrome: &str) -> Option<()> {
    #[cfg(windows)]
    {
        let script = format!(
            "@echo off\r\nfor /f \"tokens=1,*\" %%a in (\"%*\") do start \"\" \"{chrome}\" --guest \"%%b\"\r\n"
        );
        std::fs::write(dir.join("rundll32.cmd"), script).ok()?;
    }
    #[cfg(unix)]
    {
        let script = format!("#!/bin/sh\nexec \"{chrome}\" --guest \"$1\" >/dev/null 2>&1 &\n");
        use std::os::unix::fs::PermissionsExt as _;
        for name in ["xdg-open", "open", "x-www-browser", "www-browser"] {
            let file = dir.join(name);
            std::fs::write(&file, &script).ok()?;
            let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755));
        }
    }
    Some(())
}

fn set_dir_mode(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// Environment map for a child agy that opens links in a Chrome guest window.
pub fn guest_env(browser: &dyn GuestBrowser, base_path: &str) -> Option<BTreeMap<String, String>> {
    let path = browser.guest_path(base_path)?;
    let mut env = BTreeMap::new();
    env.insert("PATH".to_string(), path);
    Some(env)
}
