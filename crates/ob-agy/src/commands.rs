//! agyp's commands, ported as library functions over explicit seams.
//!
//! The caller holds the cross-process live lock (`with_lock`) around every composite
//! operation that reads or writes agy's single credential slot, the `_switch` backup,
//! or the `_pending` login backup.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::Serialize;

use crate::agy::{Live, agy_running, agy_updating, final_frame, live_token_path, parse_blob};
use crate::args::{ParsedArgs, parse_args};
use crate::backend::{Backend, MODELS_TIMEOUT, UPDATE_TIMEOUT, string_args};
use crate::browser::{GuestBrowser, guest_env};
use crate::catalog::{
    describe_diff, load_catalog, parse_agy_models, remove_catalog, track_catalog,
};
use crate::clock::{Clock, iso_from_ms, parse_rfc3339_ms};
use crate::config::{load_config, parse_min_remaining, save_config};
use crate::error::{Error, Result};
use crate::help::{HELP, command_help, get_random_spinner_text};
use crate::keyring::Keyring;
use crate::render::{Style, bar, human_duration, render_snapshot};
use crate::stats::{
    HealthiestProfileResult, cached_snapshot, calculate_plan_stats, clear_usage_cache,
    find_healthiest_profile, load_usage_cache, record_usage_snapshot, remove_usage_snapshot,
};
use crate::suggest::{
    ALL_COMMAND_NAMES, command_aliases_owned, find_best_match, format_suggestion,
};
use crate::usage::{Snapshot, usage_score};
use crate::vault::{
    PENDING_ACCOUNT, ProfileMeta, SWITCH_BACKUP_ACCOUNT, Vault, VaultIndex, active_email,
    pick_default, require_enabled, upsert,
};

const USAGE_TTL_MS: i64 = 5 * 60_000;
const ACTIVE_TTL_MS: i64 = 60_000;

#[derive(Debug, Clone)]
pub struct Paths {
    /// `~/.agy-profiler` (AGYP_HOME), or a tempdir in tests.
    pub vault_dir: PathBuf,
    /// The file agy falls back to when the keyring is unavailable.
    pub live_token_file: PathBuf,
    /// OneBridge home; the cross-process lock lives here (`agy-live.lock`).
    pub onebridge_home: PathBuf,
}

impl Paths {
    pub fn new(
        vault_dir: PathBuf,
        gemini_data_dir: Option<&Path>,
        home: &Path,
        onebridge_home: PathBuf,
    ) -> Self {
        Self {
            vault_dir,
            live_token_file: live_token_path(gemini_data_dir, home),
            onebridge_home,
        }
    }
}

/// Per-account single-flight lock; refreshed tokens must never be refreshed twice
/// in parallel or Google answers `invalid_grant`.
#[derive(Debug, Default)]
pub struct AccountLocks {
    entries: Mutex<BTreeMap<String, Arc<Mutex<()>>>>,
}

impl AccountLocks {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn lock_for(&self, email: &str) -> Arc<Mutex<()>> {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        entries
            .entry(email.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }
}

#[derive(Debug, Clone)]
pub struct RuntimeOptions {
    pub version: String,
    pub stdin_tty: bool,
    pub style: Style,
    pub force_file_storage: bool,
    pub base_path: String,
}

impl Default for RuntimeOptions {
    fn default() -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION").to_string(),
            stdin_tty: false,
            style: Style::plain(),
            force_file_storage: false,
            base_path: String::new(),
        }
    }
}

pub struct Runtime<'a> {
    pub paths: Paths,
    pub keyring: &'a dyn Keyring,
    pub backend: &'a dyn Backend,
    pub browser: &'a dyn GuestBrowser,
    pub clock: &'a dyn Clock,
    pub out: &'a mut dyn Write,
    pub err: &'a mut dyn Write,
    pub stdin: &'a mut dyn BufRead,
    pub options: RuntimeOptions,
    pub account_locks: AccountLocks,
}

impl<'a> Runtime<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        paths: Paths,
        keyring: &'a dyn Keyring,
        backend: &'a dyn Backend,
        browser: &'a dyn GuestBrowser,
        clock: &'a dyn Clock,
        out: &'a mut dyn Write,
        err: &'a mut dyn Write,
        stdin: &'a mut dyn BufRead,
        options: RuntimeOptions,
    ) -> Self {
        Self {
            paths,
            keyring,
            backend,
            browser,
            clock,
            out,
            err,
            stdin,
            options,
            account_locks: AccountLocks::new(),
        }
    }

    pub fn vault(&self) -> Vault<'_> {
        Vault::new(self.paths.vault_dir.clone(), self.keyring)
    }

    pub fn live(&self) -> Live {
        Live::new(
            self.paths.live_token_file.clone(),
            self.options.force_file_storage,
        )
    }

    pub fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    pub fn line(&mut self, text: impl AsRef<str>) -> Result<()> {
        writeln!(self.out, "{}", text.as_ref()).map_err(|err| Error::internal(err.to_string()))
    }

    pub fn warn(&mut self, message: impl AsRef<str>) -> Result<()> {
        writeln!(
            self.err,
            "{} {}",
            self.options.style.yellow("warning"),
            message.as_ref()
        )
        .map_err(|err| Error::internal(err.to_string()))
    }

    pub fn info(&mut self, message: impl AsRef<str>) -> Result<()> {
        writeln!(self.err, "{}", self.options.style.dim(message.as_ref()))
            .map_err(|err| Error::internal(err.to_string()))
    }

    /// Cross-process exclusive lock for the live `agy` slot and its backups.
    pub fn with_lock<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        crate::vault::create_private_dir_public(&self.paths.onebridge_home);
        let path = self.paths.onebridge_home.join("agy-live.lock");
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let file = options
            .open(&path)
            .map_err(|err| Error::internal(format!("cannot open {}: {err}", path.display())))?;
        let mut lock = fd_lock::RwLock::new(file);
        let _guard = lock
            .write()
            .map_err(|err| Error::internal(format!("cannot lock the agy live slot: {err}")))?;
        f(self)
    }
}

// ---------------------------------------------------------------- helpers

fn restore_live(rt: &mut Runtime, raw: &str) -> bool {
    let live = rt.live();
    if live.write_raw(rt.keyring, raw).is_err() {
        return false;
    }
    live.read_raw(rt.keyring).as_deref() == Some(raw)
}

fn restore_pending(rt: &mut Runtime, previous: Option<&str>) -> Result<()> {
    match previous {
        Some(prev) => {
            if restore_live(rt, prev) {
                rt.vault().del_secret(PENDING_ACCOUNT);
            } else {
                rt.warn(
                    "could not restore the previous live credential; backup kept in `_pending`",
                )?;
            }
        }
        None => {
            rt.live().clear(rt.keyring);
            rt.vault().del_secret(PENDING_ACCOUNT);
        }
    }
    Ok(())
}

fn recover_pending(rt: &mut Runtime) -> Result<()> {
    rt.with_lock(|rt| {
        let (switch_backup, pending) = {
            let vault = rt.vault();
            (vault.get_secret(SWITCH_BACKUP_ACCOUNT), vault.get_secret(PENDING_ACCOUNT))
        };
        if let Some(backup) = switch_backup {
            if restore_live(rt, &backup) {
                rt.vault().del_secret(SWITCH_BACKUP_ACCOUNT);
            } else {
                rt.warn(
                    "could not restore the credential saved before an interrupted quota check; backup kept",
                )?;
            }
        }
        let Some(pending) = pending else {
            return Ok(());
        };
        if rt.live().read_raw(rt.keyring).is_some() {
            return Ok(());
        }
        if restore_live(rt, &pending) {
            rt.vault().del_secret(PENDING_ACCOUNT);
        } else {
            rt.warn(
                "could not restore the credential saved before an interrupted `agyp login`; backup kept",
            )?;
        }
        Ok(())
    })
}

fn ps_output(rt: &Runtime) -> String {
    rt.backend.ps_output().unwrap_or_default()
}

fn require_idle(rt: &mut Runtime, force: bool) -> Result<()> {
    if force || !agy_running(&ps_output(rt)) {
        return Ok(());
    }
    Err(Error::user(
        "agy is running. It rewrites its credential when the token refreshes, which would clobber the profile you are switching to.\nClose it first, or pass --force if you are sure.",
    ))
}

fn valid_email(value: &str) -> Result<String> {
    let trimmed = value.trim();
    let Some((local, domain)) = trimmed.split_once('@') else {
        return Err(Error::user(format!(
            "\"{trimmed}\" is not a valid email address"
        )));
    };
    let valid = !local.is_empty()
        && !local.chars().any(char::is_whitespace)
        && !domain.is_empty()
        && !domain.chars().any(char::is_whitespace)
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains('@');
    if !valid {
        return Err(Error::user(format!(
            "\"{trimmed}\" is not a valid email address"
        )));
    }
    Ok(trimmed.to_string())
}

fn prompt_email(rt: &mut Runtime, what: &str) -> Result<String> {
    if !rt.options.stdin_tty {
        return Err(Error::user(format!(
            "{what}: pass --email <address> (agy does not expose the account email)"
        )));
    }
    write!(rt.err, "{what}: ").map_err(|err| Error::internal(err.to_string()))?;
    let mut line = String::new();
    rt.stdin
        .read_line(&mut line)
        .map_err(|err| Error::internal(err.to_string()))?;
    valid_email(&line)
}

fn resolve_email(
    rt: &mut Runtime,
    supplied: Option<&str>,
    print: &str,
    index: &VaultIndex,
    what: &str,
) -> Result<String> {
    if let Some(email) = supplied {
        return valid_email(email);
    }
    if let Some(profile) = index
        .profiles
        .iter()
        .find(|profile| profile.fingerprint == print)
    {
        return Ok(profile.email.clone());
    }
    prompt_email(rt, what)
}

fn sync_back(rt: &mut Runtime, index: VaultIndex) -> Result<VaultIndex> {
    sync_back_after_session(rt, index, None)
}

/// `session_email` is the profile written to the live slot before `agy` launched.
/// Google can rotate the refresh token mid-session, so the live fingerprint then
/// matches no saved profile; that profile is the only place the new token belongs
/// (PRD §5.7: fall back to the last profile written).
fn sync_back_after_session(
    rt: &mut Runtime,
    index: VaultIndex,
    session_email: Option<&str>,
) -> Result<VaultIndex> {
    let Some(raw) = rt.live().read_raw(rt.keyring) else {
        return Ok(index);
    };
    let blob = match parse_blob(&raw) {
        Ok(blob) => blob,
        Err(_) => {
            rt.warn("agy has a credential this tool cannot parse; leaving it alone")?;
            return Ok(index);
        }
    };
    let print = crate::vault::fingerprint(&blob.token.refresh_token);
    let matched = index
        .profiles
        .iter()
        .find(|profile| profile.fingerprint == print)
        .cloned()
        .or_else(|| session_email.and_then(|email| index.find(email).cloned()));
    let Some(profile) = matched else {
        let prefix = &print[..print.len().min(8)];
        rt.warn(format!(
            "agy holds a credential that is not a saved profile (fingerprint {prefix}…); left untouched. Run `agyp adopt --email <address>` to save it."
        ))?;
        return Ok(index);
    };
    rt.vault().set_secret(&profile.email, &raw)?;
    let email = profile.email.clone();
    let mut updated = profile;
    updated.fingerprint = print;
    updated.last_used = Some(iso_from_ms(rt.now_ms()));
    let mut next = upsert(&index, updated);
    next.active = Some(email);
    Ok(next)
}

fn persist_live_for(
    rt: &mut Runtime,
    index: VaultIndex,
    email: &str,
    mark_active: bool,
) -> Result<VaultIndex> {
    let Some(live) = rt.live().read_raw(rt.keyring) else {
        return Ok(index);
    };
    rt.vault().set_secret(email, &live)?;
    let Ok(blob) = parse_blob(&live) else {
        return Ok(index);
    };
    let print = crate::vault::fingerprint(&blob.token.refresh_token);
    let Some(saved) = index.find(email).cloned() else {
        return Ok(index);
    };
    let mut updated = saved;
    updated.fingerprint = print;
    if mark_active {
        updated.last_used = Some(iso_from_ms(rt.now_ms()));
    }
    let mut next = upsert(&index, updated);
    if mark_active {
        next.active = Some(email.to_string());
    }
    Ok(next)
}

#[derive(Debug, Clone, Copy)]
struct CheckUsageOptions {
    force: bool,
    refresh: bool,
    allow_cache: bool,
    max_age_ms: i64,
}

/// Read one profile's quota through `agy usage`. The caller holds the live lock and
/// the per-account mutex is taken here.
fn check_profile_usage(
    rt: &mut Runtime,
    index: &VaultIndex,
    profile: &ProfileMeta,
    options: CheckUsageOptions,
) -> Result<Snapshot> {
    let account_lock = rt.account_locks.lock_for(&profile.email);
    let _guard = account_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let active = active_email(&rt.live(), rt.keyring, index);
    let is_active = active.as_deref() == Some(profile.email.as_str());

    if options.allow_cache
        && !options.refresh
        && let Some(cached) = cached_snapshot(
            &rt.paths.vault_dir,
            &profile.email,
            options.max_age_ms,
            rt.now_ms(),
        )
        && rt.vault().get_secret(&profile.email).is_some()
        && (!is_active || usage_score(&cached).map_or(0.0, |score| score.fraction) > 0.0)
    {
        return Ok(cached);
    }

    require_idle(rt, options.force)?;

    if is_active {
        let snapshot = rt
            .backend
            .fetch_usage(&profile.email, rt.now_ms())
            .map_err(Error::internal)?;
        record_usage_snapshot(&rt.paths.vault_dir, &snapshot, rt.now_ms());
        let next = persist_live_for(rt, rt.vault().load_index()?, &profile.email, true)?;
        rt.vault().save_index(&next)?;
        return Ok(snapshot);
    }

    let raw = rt
        .vault()
        .get_secret(&profile.email)
        .ok_or_else(|| Error::user(format!("no stored credential for {}", profile.email)))?;

    // A previous check may have failed to restore its original credential.
    if let Some(stale_backup) = rt.vault().get_secret(SWITCH_BACKUP_ACCOUNT) {
        if !restore_live(rt, &stale_backup) {
            return Err(Error::user(
                "could not restore the credential saved before a previous quota check; backup kept",
            ));
        }
        rt.vault().del_secret(SWITCH_BACKUP_ACCOUNT);
    }

    let original = rt.live().read_raw(rt.keyring);
    if let Some(original) = &original {
        rt.vault().set_secret(SWITCH_BACKUP_ACCOUNT, original)?;
    }

    if let Err(err) = rt.live().write_raw(rt.keyring, &raw) {
        if let Some(original) = &original
            && (rt.live().read_raw(rt.keyring).as_deref() == Some(original.as_str())
                || restore_live(rt, original))
        {
            rt.vault().del_secret(SWITCH_BACKUP_ACCOUNT);
        }
        return Err(err);
    }
    let fetched = rt
        .backend
        .fetch_usage(&profile.email, rt.now_ms())
        .map_err(Error::internal);
    // The refreshed token lives in the live slot right now; write it back before
    // the cleanup below restores the previous account.
    let persisted = match &fetched {
        Ok(_) => (|| -> Result<()> {
            let next = persist_live_for(rt, rt.vault().load_index()?, &profile.email, false)?;
            rt.vault().save_index(&next)?;
            Ok(())
        })(),
        Err(_) => Ok(()),
    };
    let mut cleanup_error = None;
    if let Some(original) = &original {
        if restore_live(rt, original) {
            rt.vault().del_secret(SWITCH_BACKUP_ACCOUNT);
        } else {
            cleanup_error = Some(Error::user(
                "could not restore the previous live credential; backup kept in `_switch`",
            ));
        }
    } else {
        rt.live().clear(rt.keyring);
    }

    if let Some(err) = cleanup_error {
        return Err(err);
    }
    let snapshot = fetched?;
    persisted?;
    record_usage_snapshot(&rt.paths.vault_dir, &snapshot, rt.now_ms());
    Ok(snapshot)
}

fn saved_profile(index: &VaultIndex, email: &str) -> Result<ProfileMeta> {
    index
        .find(email)
        .cloned()
        .ok_or_else(|| Error::user(format!("{email} is no longer a saved profile")))
}

fn require_known_live(rt: &Runtime, index: &VaultIndex) -> Result<()> {
    if rt.live().read_raw(rt.keyring).is_some()
        && active_email(&rt.live(), rt.keyring, index).is_none()
    {
        return Err(Error::user(
            "agy is signed in with a credential that is not a saved profile. Run `agyp adopt --email <address>` first.",
        ));
    }
    Ok(())
}

/// `TRIAL-1` -> `TRIAL`; a label without a numeric suffix is ungrouped.
fn label_group(label: Option<&str>) -> Option<String> {
    let label = label?.trim();
    let (prefix, suffix) = label.rsplit_once('-')?;
    if suffix.is_empty() || !suffix.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    Some(prefix.to_uppercase())
}

struct NoUsableProfile {
    group: Option<String>,
    min_remaining: f64,
    snapshots: Vec<Snapshot>,
}

impl NoUsableProfile {
    fn message(&self) -> String {
        let scope = self
            .group
            .as_deref()
            .map(|group| format!("{group} "))
            .unwrap_or_default();
        let mut earliest: Option<(&str, i64)> = None;
        for snapshot in &self.snapshots {
            let Some(reset) = usage_score(snapshot).and_then(|score| score.reset_ms) else {
                continue;
            };
            if earliest.is_none_or(|(_, ms)| reset < ms) {
                earliest = Some((&snapshot.email, reset));
            }
        }
        let reset = earliest
            .map(|(email, ms)| format!("; earliest reset {email} in {}", human_duration(ms)))
            .unwrap_or_default();
        format!(
            "no {scope}account above {}% remaining{reset}",
            self.min_remaining
        )
    }
}

enum ResolveError {
    NoUsable(String),
    Fatal(Error),
}

impl From<Error> for ResolveError {
    fn from(err: Error) -> Self {
        ResolveError::Fatal(err)
    }
}

fn resolve_healthiest_profile(
    rt: &mut Runtime,
    index: &VaultIndex,
    options: SelectionOptions,
) -> std::result::Result<(ProfileMeta, HealthiestProfileResult), ResolveError> {
    if index.profiles.is_empty() {
        return Err(ResolveError::Fatal(Error::user(
            "no profiles found. Run `agyp adopt` or `agyp login`.",
        )));
    }
    let enabled: Vec<ProfileMeta> = index
        .profiles
        .iter()
        .filter(|profile| !profile.is_disabled())
        .filter(|profile| options.exclude_email.as_deref() != Some(profile.email.as_str()))
        .cloned()
        .collect();
    if enabled.is_empty() {
        return Err(ResolveError::Fatal(Error::user(
            "no enabled profiles available. Run `agyp enable <target>` first.",
        )));
    }

    let active = active_email(&rt.live(), rt.keyring, index);
    let live_profile = active.as_deref().and_then(|email| index.find(email));
    let active_profile = active
        .as_deref()
        .and_then(|email| enabled.iter().find(|profile| profile.email == email));
    let group = label_group(live_profile.and_then(|profile| profile.label.as_deref()));
    let pool: Vec<ProfileMeta> = match &group {
        Some(group) => enabled
            .iter()
            .filter(|profile| {
                label_group(profile.label.as_deref()).as_deref() == Some(group.as_str())
            })
            .cloned()
            .collect(),
        None => enabled.clone(),
    };
    if pool.is_empty() {
        return Err(ResolveError::Fatal(Error::user(format!(
            "no enabled profiles in group {}. Run `agyp enable <target>` first.",
            group.unwrap_or_default()
        ))));
    }

    let min_remaining = load_config(&rt.paths.vault_dir).min_remaining;
    let min_fraction = min_remaining / 100.0;
    let mut snapshots: Vec<Snapshot> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    fn add_snapshot(
        snapshots: &mut Vec<Snapshot>,
        seen: &mut BTreeSet<String>,
        snapshot: Snapshot,
    ) {
        if seen.insert(snapshot.email.clone()) {
            snapshots.push(snapshot);
        }
    }

    if let Some(active_profile) = active_profile {
        match check_profile_usage(
            rt,
            index,
            active_profile,
            CheckUsageOptions {
                force: options.force,
                refresh: options.refresh,
                allow_cache: !options.refresh,
                max_age_ms: ACTIVE_TTL_MS,
            },
        ) {
            Ok(snapshot) => {
                add_snapshot(&mut snapshots, &mut seen, snapshot.clone());
                if options.sticky
                    && usage_score(&snapshot).map_or(0.0, |score| score.fraction) > min_fraction
                    && let Some(healthiest) =
                        find_healthiest_profile(&snapshots, active.as_deref(), true)
                {
                    return Ok((active_profile.clone(), healthiest));
                }
            }
            Err(err) => {
                rt.warn(format!(
                    "could not read quota for {}: {err}",
                    active_profile.email
                ))?;
            }
        }
    }

    for profile in &pool {
        if active_profile.is_some_and(|active| active.email == profile.email) {
            continue;
        }
        match check_profile_usage(
            rt,
            index,
            profile,
            CheckUsageOptions {
                force: options.force,
                refresh: options.refresh,
                allow_cache: !options.refresh,
                max_age_ms: USAGE_TTL_MS,
            },
        ) {
            Ok(snapshot) => add_snapshot(&mut snapshots, &mut seen, snapshot),
            Err(err) => {
                rt.warn(format!("could not read quota for {}: {err}", profile.email))?;
            }
        }
    }

    if snapshots.is_empty() {
        return Err(ResolveError::Fatal(Error::user(
            "failed to fetch quota for any profile. Check that `agy usage` works and try again.",
        )));
    }
    if rt.vault().get_secret(SWITCH_BACKUP_ACCOUNT).is_some() {
        return Err(ResolveError::Fatal(Error::user(
            "could not restore the previous live credential; backup kept in `_switch`. Run `agyp doctor` or try again.",
        )));
    }

    let usable: Vec<Snapshot> = snapshots
        .iter()
        .filter(|snapshot| usage_score(snapshot).map_or(0.0, |score| score.fraction) > min_fraction)
        .cloned()
        .collect();
    if usable.is_empty() {
        return Err(ResolveError::NoUsable(
            NoUsableProfile {
                group,
                min_remaining,
                snapshots,
            }
            .message(),
        ));
    }
    let healthiest = find_healthiest_profile(&usable, active.as_deref(), options.sticky)
        .ok_or_else(|| ResolveError::Fatal(Error::user("no healthy profile found")))?;
    let profile = saved_profile(index, &healthiest.email)?;
    Ok((profile, healthiest))
}

#[derive(Debug, Clone)]
struct SelectionOptions {
    force: bool,
    sticky: bool,
    refresh: bool,
    exclude_email: Option<String>,
}

fn print_active_profile(
    rt: &mut Runtime,
    profile: &ProfileMeta,
    healthiest: &HealthiestProfileResult,
) -> Result<()> {
    let style = rt.options.style;
    let label = profile
        .label
        .as_deref()
        .map(|label| style.cyan(format!(" ({label})")))
        .unwrap_or_default();
    let percent = |fraction: f64| format!("{}%", (fraction * 100.0).round() as i64);
    let pool_str = match &healthiest.agent_pool {
        Some(pool) => {
            let mut text = format!("{} {}", pool.name, percent(pool.fraction));
            if pool.fraction < 1.0
                && let Some(window) = &pool.window
            {
                text.push(' ');
                text.push_str(window);
            }
            if pool.fraction < 1.0
                && let Some(reset) = pool.time_until_reset_ms
            {
                text.push_str(&format!(", resets in {}", human_duration(reset)));
            }
            text
        }
        None => format!("{}% capacity", healthiest.avg_quota_percentage),
    };
    let metrics = style.dim(format!(
        "[{pool_str} · others {}]",
        percent(healthiest.other_fraction)
    ));
    rt.line(format!(
        "{} {}{} {}",
        style.green("active"),
        style.bold(&profile.email),
        label,
        metrics
    ))
}

// ---------------------------------------------------------------- commands

fn cmd_adopt(rt: &mut Runtime, label: Option<&str>, email_arg: Option<&str>) -> Result<i32> {
    rt.with_lock(|rt| {
        let index = rt.vault().load_index()?;
        let raw = rt
            .live()
            .read_raw(rt.keyring)
            .ok_or_else(|| Error::user("agy is not signed in to an account. Run `agyp login` instead."))?;
        let blob = parse_blob(&raw)?;
        let print = crate::vault::fingerprint(&blob.token.refresh_token);
        let email = resolve_email(rt, email_arg, &print, &index, "Email for this profile")?;
        if let Some(existing) = index.profiles.iter().find(|profile| profile.fingerprint == print)
            && existing.email != email
        {
            return Err(Error::user(format!(
                "this credential is already saved as {}; use that email or remove that profile first",
                existing.email
            )));
        }
        let valid_label = match label {
            Some(label) => Some(rt.vault().validate_label(label, Some(&email), Some(&index))?),
            None => None,
        };
        let existing = index.find(&email).cloned();
        rt.vault().set_secret(&email, &raw)?;
        let meta = ProfileMeta {
            email: email.clone(),
            label: valid_label.clone().or_else(|| existing.as_ref().and_then(|p| p.label.clone())),
            disabled: existing.as_ref().and_then(|p| p.disabled),
            fingerprint: print,
            added_at: existing
                .as_ref()
                .map(|p| p.added_at.clone())
                .unwrap_or_else(|| iso_from_ms(rt.now_ms())),
            last_used: Some(iso_from_ms(rt.now_ms())),
        };
        let mut next = upsert(&index, meta);
        next.active = Some(email.clone());
        rt.vault().save_index(&next)?;
        let suffix = valid_label
            .map(|label| rt.options.style.dim(format!(" ({label})")))
            .unwrap_or_default();
        rt.line(format!("{} {}{}", rt.options.style.green("saved"), rt.options.style.bold(&email), suffix))?;
        Ok(0)
    })
}

fn cmd_login(
    rt: &mut Runtime,
    label: Option<&str>,
    email_arg: Option<&str>,
    force: bool,
    default_browser: bool,
    agy_args: &[String],
) -> Result<i32> {
    let previous = rt.with_lock(|rt| {
        require_idle(rt, force)?;
        let before = rt.vault().load_index()?;
        let synced = sync_back(rt, before.clone())?;
        if synced != before {
            rt.vault().save_index(&synced)?;
        }
        let previous = rt.live().read_raw(rt.keyring);
        if let Some(previous) = &previous {
            rt.vault().set_secret(PENDING_ACCOUNT, previous)?;
            rt.live().clear(rt.keyring);
        }
        Ok(previous)
    })?;

    rt.info(
        "Starting agy with no credential. Sign in, then exit agy to finish adding the profile.",
    )?;
    let env = if default_browser {
        None
    } else {
        match guest_env(rt.browser, &rt.options.base_path) {
            Some(env) => {
                rt.info(
                    "Sign-in opens in a Chrome guest window (isolated from your normal profile).",
                )?;
                Some(env)
            }
            None => {
                rt.warn("Chrome was not found; sign-in will open in your default browser.")?;
                None
            }
        }
    };

    if let Err(err) = rt.backend.launch(agy_args, env.as_ref()) {
        if let Some(previous) = &previous {
            rt.with_lock(|rt| restore_pending(rt, Some(previous)))?;
        }
        return Err(Error::internal(err));
    }

    rt.with_lock(|rt| {
        let index = rt.vault().load_index()?;
        let fresh = rt.live().read_raw(rt.keyring);
        if fresh.is_none() || fresh == previous {
            if let Some(previous) = &previous {
                restore_pending(rt, Some(previous))?;
                return Err(Error::user(
                    "no new sign-in detected; your previous account is still active",
                ));
            }
            return Err(Error::user("no sign-in detected"));
        }
        let fresh = fresh.unwrap_or_default();
        let outcome = (|| -> Result<()> {
            let print = crate::vault::fingerprint(&parse_blob(&fresh)?.token.refresh_token);
            let email = resolve_email(rt, email_arg, &print, &index, "Email for the new account")?;
            if let Some(existing) = index.profiles.iter().find(|profile| profile.fingerprint == print)
                && existing.email != email
            {
                return Err(Error::user(format!(
                    "this credential is already saved as {}; use that email or remove that profile first",
                    existing.email
                )));
            }
            let valid_label = match label {
                Some(label) => Some(rt.vault().validate_label(label, Some(&email), Some(&index))?),
                None => None,
            };
            let existing = index.find(&email).cloned();
            rt.vault().set_secret(&email, &fresh)?;
            let final_label = valid_label
                .clone()
                .or_else(|| existing.as_ref().and_then(|p| p.label.clone()));
            let mut next = upsert(
                &index,
                ProfileMeta {
                    email: email.clone(),
                    label: final_label.clone(),
                    disabled: existing.as_ref().and_then(|p| p.disabled),
                    fingerprint: print,
                    added_at: existing
                        .as_ref()
                        .map(|p| p.added_at.clone())
                        .unwrap_or_else(|| iso_from_ms(rt.now_ms())),
                    last_used: Some(iso_from_ms(rt.now_ms())),
                },
            );
            let was_disabled = existing.as_ref().is_some_and(ProfileMeta::is_disabled);
            if was_disabled {
                restore_pending(rt, previous.as_deref())?;
                next.active = active_email(&rt.live(), rt.keyring, &next);
            } else {
                next.active = Some(email.clone());
                rt.vault().del_secret(PENDING_ACCOUNT);
            }
            rt.vault().save_index(&next)?;
            let word = if existing.is_some() { "re-authenticated" } else { "added" };
            let suffix = final_label
                .map(|label| rt.options.style.dim(format!(" ({label})")))
                .unwrap_or_default();
            rt.line(format!("{} {}{}", rt.options.style.green(word), rt.options.style.bold(&email), suffix))?;
            Ok(())
        })();
        if outcome.is_err() {
            restore_pending(rt, previous.as_deref())?;
        }
        outcome?;
        Ok(())
    })?;
    Ok(0)
}

fn cmd_list(rt: &mut Runtime, json: bool) -> Result<i32> {
    let (index, active) = rt.with_lock(|rt| {
        let index = rt.vault().load_index()?;
        let active = active_email(&rt.live(), rt.keyring, &index);
        Ok((index, active))
    })?;
    if json {
        let value = serde_json::json!({ "active": active, "profiles": index.profiles });
        rt.line(
            serde_json::to_string_pretty(&value).map_err(|err| Error::internal(err.to_string()))?,
        )?;
        return Ok(0);
    }
    if index.profiles.is_empty() {
        rt.line(rt.options.style.dim(
            "no profiles configured yet. Run `agyp adopt` to save your current account, or `agyp login` to add one.",
        ))?;
        return Ok(0);
    }
    let style = rt.options.style;
    for (position, profile) in index.profiles.iter().enumerate() {
        let marker = if Some(&profile.email) == active.as_ref() {
            style.green("●")
        } else {
            style.dim("○")
        };
        let label = profile
            .label
            .as_deref()
            .map(|label| style.cyan(format!(" {label}")))
            .unwrap_or_default();
        let used = profile
            .last_used
            .as_deref()
            .map(|stamp| {
                style.dim(format!(
                    "  last used {}",
                    stamp.chars().take(10).collect::<String>()
                ))
            })
            .unwrap_or_default();
        let disabled = if profile.is_disabled() {
            style.dim(" [disabled]")
        } else {
            String::new()
        };
        rt.line(format!(
            "{marker} {:>2}. {:<30}{label}{disabled}{used}",
            position + 1,
            profile.email
        ))?;
    }
    if active.is_none() {
        rt.warn(
            "agy is not signed in as any saved profile. Run `agyp use <target>` or `agyp adopt`.",
        )?;
    }
    Ok(0)
}

fn cmd_use(rt: &mut Runtime, target: &str, force: bool) -> Result<i32> {
    require_idle(rt, force)?;
    rt.with_lock(|rt| {
        let index = sync_back(rt, rt.vault().load_index()?)?;
        let profile = rt.vault().resolve(&index, target)?.clone();
        let next = rt
            .vault()
            .install(&rt.live(), &index, &profile, rt.now_ms())?;
        rt.vault().save_index(&next)?;
        rt.line(format!(
            "{} {}",
            rt.options.style.green("active"),
            rt.options.style.bold(&profile.email)
        ))?;
        Ok(0)
    })
}

fn cmd_run(
    rt: &mut Runtime,
    target: Option<&str>,
    force: bool,
    default_browser: bool,
    agy_args: &[String],
) -> Result<i32> {
    let session = rt.with_lock(|rt| {
        let index = sync_back(rt, rt.vault().load_index()?)?;
        if let Some(target) = target {
            require_idle(rt, force)?;
            let profile = rt.vault().resolve(&index, target)?.clone();
            let next = rt
                .vault()
                .install(&rt.live(), &index, &profile, rt.now_ms())?;
            rt.vault().save_index(&next)?;
            rt.info(format!("running as {}", profile.email))?;
            Ok(Some(profile.email))
        } else {
            let active = active_email(&rt.live(), rt.keyring, &index);
            if let Some(active) = active.as_deref() {
                let profile = rt.vault().resolve(&index, active)?.clone();
                require_enabled(&profile)?;
            }
            rt.vault().save_index(&index)?;
            Ok(active)
        }
    })?;

    let env = if default_browser {
        None
    } else {
        guest_env(rt.browser, &rt.options.base_path)
    };
    let code = rt
        .backend
        .launch(agy_args, env.as_ref())
        .map_err(Error::internal)?;
    rt.with_lock(|rt| {
        let index = sync_back_after_session(rt, rt.vault().load_index()?, session.as_deref())?;
        rt.vault().save_index(&index)?;
        Ok(())
    })?;
    Ok(code)
}

fn cmd_auto(rt: &mut Runtime, force: bool, refresh: bool) -> Result<i32> {
    require_idle(rt, force)?;
    let outcome = rt.with_lock(|rt| {
        let index = sync_back(rt, rt.vault().load_index()?)?;
        rt.vault().save_index(&index)?;
        require_known_live(rt, &index)?;
        let selected = match resolve_healthiest_profile(
            rt,
            &index,
            SelectionOptions {
                force,
                sticky: true,
                refresh,
                exclude_email: None,
            },
        ) {
            Ok(selected) => selected,
            Err(ResolveError::NoUsable(message)) => return Ok(Err(message)),
            Err(ResolveError::Fatal(err)) => return Err(err),
        };
        let latest = rt.vault().load_index()?;
        require_idle(rt, force)?;
        let profile = saved_profile(&latest, &selected.0.email)?;
        let next = rt
            .vault()
            .install(&rt.live(), &latest, &profile, rt.now_ms())?;
        rt.vault().save_index(&next)?;
        print_active_profile(rt, &profile, &selected.1)?;
        Ok(Ok(()))
    })?;
    match outcome {
        Ok(()) => Ok(0),
        Err(message) => {
            rt.line(message)?;
            Ok(0)
        }
    }
}

fn cmd_autorun(
    rt: &mut Runtime,
    force: bool,
    refresh: bool,
    default_browser: bool,
    agy_args: &[String],
) -> Result<i32> {
    let session = rt.with_lock(|rt| {
        let index = sync_back(rt, rt.vault().load_index()?)?;
        rt.vault().save_index(&index)?;
        require_known_live(rt, &index)?;
        require_idle(rt, force)?;
        let selected = match resolve_healthiest_profile(
            rt,
            &index,
            SelectionOptions {
                force,
                sticky: true,
                refresh,
                exclude_email: None,
            },
        ) {
            Ok(selected) => selected,
            Err(ResolveError::NoUsable(message)) => {
                return Err(Error::user(format!("{message}; agy not launched")));
            }
            Err(ResolveError::Fatal(err)) => return Err(err),
        };
        let latest = rt.vault().load_index()?;
        require_idle(rt, force)?;
        let profile = saved_profile(&latest, &selected.0.email)?;
        let next = rt
            .vault()
            .install(&rt.live(), &latest, &profile, rt.now_ms())?;
        rt.vault().save_index(&next)?;
        print_active_profile(rt, &profile, &selected.1)?;
        Ok(profile.email)
    })?;

    let env = if default_browser {
        None
    } else {
        guest_env(rt.browser, &rt.options.base_path)
    };
    let code = rt
        .backend
        .launch(agy_args, env.as_ref())
        .map_err(Error::internal)?;
    rt.with_lock(|rt| {
        let index = sync_back_after_session(rt, rt.vault().load_index()?, Some(&session))?;
        rt.vault().save_index(&index)?;
        Ok(())
    })?;
    Ok(code)
}

fn cmd_availability(rt: &mut Runtime, target: &str, disabled: bool, force: bool) -> Result<i32> {
    rt.with_lock(|rt| {
        let mut index = rt.vault().load_index()?;
        let email = rt.vault().resolve(&index, target)?.email.clone();
        if disabled {
            let synced = sync_back(rt, index.clone())?;
            if synced != index {
                rt.vault().save_index(&synced)?;
            }
            index = synced;
        }
        let mut next = upsert(
            &index,
            ProfileMeta {
                disabled: Some(disabled),
                ..saved_profile(&index, &email)?
            },
        );
        let mut activated = None;
        if disabled
            && active_email(&rt.live(), rt.keyring, &index).as_deref() == Some(email.as_str())
        {
            require_idle(rt, force)?;
            if !next.profiles.iter().any(|profile| !profile.is_disabled()) {
                return Err(Error::user(
                    "this is the last enabled account. Enable another account before disabling it.",
                ));
            }
            let expected = saved_profile(&index, &email)?.fingerprint;
            let replacement = resolve_healthiest_profile(
                rt,
                &next,
                SelectionOptions {
                    force,
                    sticky: false,
                    refresh: false,
                    exclude_email: Some(email.clone()),
                },
            )
            .map_err(|err| match err {
                ResolveError::NoUsable(message) => Error::user(message),
                ResolveError::Fatal(err) => err,
            })?;
            require_idle(rt, force)?;
            let live_print = rt
                .live()
                .read_raw(rt.keyring)
                .and_then(|raw| parse_blob(&raw).ok())
                .map(|blob| crate::vault::fingerprint(&blob.token.refresh_token));
            if live_print.as_deref() != Some(expected.as_str()) {
                return Err(Error::user("active account changed. Run disable again."));
            }
            index = rt.vault().load_index()?;
            next = upsert(
                &index,
                ProfileMeta {
                    disabled: Some(true),
                    ..saved_profile(&index, &email)?
                },
            );
            let profile = saved_profile(&next, &replacement.0.email)?;
            next = rt
                .vault()
                .install(&rt.live(), &next, &profile, rt.now_ms())?;
            activated = Some(replacement.0.email);
        }
        rt.vault().save_index(&next)?;
        rt.line(format!(
            "{} {}",
            if disabled { "disabled" } else { "enabled" },
            email
        ))?;
        if let Some(activated) = activated {
            rt.line(format!("active {activated}"))?;
        }
        Ok(0)
    })
}

fn cmd_refresh(rt: &mut Runtime, target: Option<&str>, force: bool) -> Result<i32> {
    rt.with_lock(|rt| {
        let before = rt.vault().load_index()?;
        let index = sync_back(rt, before.clone())?;
        if index != before {
            rt.vault().save_index(&index)?;
        }
        let active = active_email(&rt.live(), rt.keyring, &index);
        let selected = target.map(str::to_string).or(active);
        let Some(selected) = selected else {
            return Err(Error::user(
                "no active saved account. Run `agyp refresh <target>`.",
            ));
        };
        let profile = rt.vault().resolve(&index, &selected)?.clone();
        check_profile_usage(
            rt,
            &index,
            &profile,
            CheckUsageOptions {
                force,
                refresh: true,
                allow_cache: false,
                max_age_ms: 0,
            },
        )?;
        rt.line(format!("refreshed {}", profile.email))?;
        Ok(0)
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UsageEntry {
    #[serde(flatten)]
    snapshot: Snapshot,
    disabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    cached: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

fn cmd_usage(
    rt: &mut Runtime,
    target: Option<&str>,
    json: bool,
    show_models: bool,
    force: bool,
    refresh: bool,
    all: bool,
) -> Result<i32> {
    rt.with_lock(|rt| {
        let index = rt.vault().load_index()?;
        if index.profiles.is_empty() {
            return Err(Error::user("no profiles found. Run `agyp adopt` or `agyp login`."));
        }
        let active = active_email(&rt.live(), rt.keyring, &index);
        let target_profile = match target {
            Some(target) => Some(rt.vault().resolve(&index, target)?.clone()),
            None => None,
        };
        let targets: Vec<ProfileMeta> = match &target_profile {
            Some(profile) => vec![profile.clone()],
            None => index.profiles.clone(),
        };
        let live_for = |profile: &ProfileMeta| {
            target_profile.is_some()
                || all
                || refresh
                || active.as_deref() == Some(profile.email.as_str())
        };
        let running = agy_running(&ps_output(rt));
        let force_live = target_profile.is_some() || all || refresh;
        let mut entries: Vec<UsageEntry> = Vec::new();

        for profile in &targets {
            let disabled = profile.is_disabled();
            let live = live_for(profile);
            let cache_only = live && running && !force && !refresh;
            if cache_only {
                match cached_snapshot(&rt.paths.vault_dir, &profile.email, USAGE_TTL_MS, rt.now_ms()) {
                    Some(snapshot) => entries.push(UsageEntry {
                        snapshot,
                        disabled,
                        cached: Some(true),
                        error: None,
                    }),
                    None => {
                        let reason = "agy is running and there is no recent cached usage; close it or pass --force";
                        if !json {
                            rt.line(format!(
                                "{}{}\n  {}",
                                rt.options.style.bold(&profile.email),
                                if disabled { rt.options.style.dim(" [disabled]") } else { String::new() },
                                rt.options.style.red(reason)
                            ))?;
                        }
                        entries.push(error_entry(&profile.email, disabled, reason));
                        continue;
                    }
                }
                continue;
            }

            let snapshot = if live {
                check_profile_usage(
                    rt,
                    &index,
                    profile,
                    CheckUsageOptions {
                        force,
                        refresh: force_live,
                        allow_cache: !force_live,
                        max_age_ms: ACTIVE_TTL_MS,
                    },
                )
            } else {
                match cached_snapshot(&rt.paths.vault_dir, &profile.email, USAGE_TTL_MS, rt.now_ms()) {
                    Some(snapshot) => Ok(snapshot),
                    None => Err(Error::user(
                        "no recent cached usage; run `agyp usage <email>`",
                    )),
                }
            };

            match snapshot {
                Ok(snapshot) => {
                    let mut cached = !live;
                    if !cached
                        && let Some(fetched) =
                            snapshot.fetched_at.as_deref().and_then(parse_rfc3339_ms)
                        && rt.now_ms() - fetched > 5_000
                    {
                        cached = true;
                    }
                    if !json {
                        if cached {
                            rt.line(rt.options.style.dim(format!("{} (cached)", profile.email)))?;
                        }
                        let rendered = render_snapshot(&snapshot, show_models, disabled, rt.options.style);
                        rt.line(format!("{rendered}\n"))?;
                    }
                    entries.push(UsageEntry {
                        snapshot,
                        disabled,
                        cached: cached.then_some(true),
                        error: None,
                    });
                }
                Err(err) => {
                    if !json {
                        rt.line(format!(
                            "{}{}\n  {}",
                            rt.options.style.bold(&profile.email),
                            if disabled { rt.options.style.dim(" [disabled]") } else { String::new() },
                            rt.options.style.red(err.message())
                        ))?;
                    }
                    entries.push(error_entry(&profile.email, disabled, err.message()));
                }
            }
        }

        if json {
            let value = if let Some(profile) = &target_profile {
                entries
                    .into_iter()
                    .find(|entry| entry.snapshot.email == profile.email)
                    .map_or(serde_json::Value::Null, |entry| serde_json::to_value(entry).unwrap_or_default())
            } else {
                serde_json::to_value(entries).map_err(|err| Error::internal(err.to_string()))?
            };
            rt.line(serde_json::to_string_pretty(&value).map_err(|err| Error::internal(err.to_string()))?)?;
        }
        Ok(0)
    })
}

fn error_entry(email: &str, disabled: bool, reason: &str) -> UsageEntry {
    UsageEntry {
        snapshot: Snapshot {
            email: email.to_string(),
            models: Vec::new(),
            ..Snapshot::default()
        },
        disabled,
        cached: None,
        error: Some(reason.to_string()),
    }
}

fn cmd_update(rt: &mut Runtime, check_only: bool, force: bool) -> Result<i32> {
    rt.with_lock(|rt| {
        let index = rt.vault().load_index()?;
        let profile = pick_default(&rt.live(), rt.keyring, &index)?.clone();

        if !check_only {
            if agy_running(&ps_output(rt)) && !force {
                return Err(Error::user(
                    "agy is running. Close it before updating, or pass --force.",
                ));
            }
            let before = rt.backend.agy_version();
            if agy_updating(&ps_output(rt)) {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
                loop {
                    if !agy_updating(&ps_output(rt)) {
                        break;
                    }
                    if std::time::Instant::now() > deadline {
                        return Err(Error::user(
                            "agy background update is still running after 5 minutes. Please try again later.",
                        ));
                    }
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            }
            let captured = rt
                .backend
                .run_captured(&string_args(&["update"]), UPDATE_TIMEOUT)
                .map_err(Error::internal)?;
            if captured.code != 0 {
                return Err(Error::user(format!(
                    "agy update exited {}\n{}",
                    captured.code,
                    captured.output.trim()
                )));
            }
            let after = rt.backend.agy_version();
            let message = match (&before, &after) {
                (Some(before), Some(after)) if before != after => {
                    format!("{} agy {before} -> {after}", rt.options.style.green("updated"))
                }
                _ => format!(
                    "agy {} {}",
                    after.as_deref().unwrap_or("unknown"),
                    rt.options.style.dim("(already current)")
                ),
            };
            rt.line(message)?;
        }

        let captured = rt
            .backend
            .run_captured(&string_args(&["models"]), MODELS_TIMEOUT)
            .map_err(Error::internal)?;
        let lineup = parse_agy_models(&captured.output);
        let count = lineup.len();
        if count == 0 {
            let reason = captured
                .output
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty())
                .map(final_frame)
                .unwrap_or_else(|| format!("agy models exited {}", captured.code));
            return Err(Error::user(format!(
                "could not read the model lineup from agy: {reason}"
            )));
        }
        let owner = active_email(&rt.live(), rt.keyring, &index)
            .unwrap_or_else(|| profile.email.clone());
        let first_sighting = load_catalog(&rt.paths.vault_dir, &owner).is_none();
        let changed = track_catalog(&rt.paths.vault_dir, &owner, &lineup);
        let Some(changed) = changed else {
            let what = if first_sighting { "baseline recorded" } else { "no changes" };
            rt.line(rt.options.style.dim(format!(
                "models: {what} for {owner} ({count} available)"
            )))?;
            return Ok(0);
        };
        rt.line(rt.options.style.bold("\nmodel changes:"))?;
        for line in describe_diff(&changed) {
            let tinted = if line.starts_with('+') {
                rt.options.style.green(&line)
            } else if line.starts_with('-') {
                rt.options.style.red(&line)
            } else {
                rt.options.style.yellow(&line)
            };
            rt.line(format!("  {tinted}"))?;
        }
        rt.line(rt.options.style.dim(
            "\nNo action needed; quota tracks whatever `agy usage` reports.",
        ))?;
        Ok(0)
    })
}

fn cmd_status(rt: &mut Runtime, json: bool) -> Result<i32> {
    rt.with_lock(|rt| {
        let index = rt.vault().load_index()?;
        let raw = rt.live().read_raw(rt.keyring);
        let active = active_email(&rt.live(), rt.keyring, &index);
        let mut expiry = None;
        let mut print_prefix = None;
        if let Some(raw) = &raw
            && let Ok(blob) = parse_blob(raw)
        {
            expiry = blob.token.expiry.clone();
            let print = crate::vault::fingerprint(&blob.token.refresh_token);
            print_prefix = Some(print.chars().take(8).collect::<String>());
        }
        if json {
            let mut map = serde_json::Map::new();
            map.insert("signedIn".into(), serde_json::Value::Bool(raw.is_some()));
            map.insert("activeProfile".into(), serde_json::json!(active));
            if active.is_none()
                && let Some(prefix) = &print_prefix
            {
                map.insert("unknownFingerprint".into(), serde_json::json!(prefix));
            }
            if let Some(expiry) = &expiry {
                map.insert("accessTokenExpiry".into(), serde_json::json!(expiry));
            }
            map.insert("profiles".into(), serde_json::json!(index.profiles.len()));
            rt.line(
                serde_json::to_string_pretty(&serde_json::Value::Object(map))
                    .map_err(|err| Error::internal(err.to_string()))?,
            )?;
            return Ok(0);
        }
        let style = rt.options.style;
        if raw.is_none() {
            rt.line(format!("agy: {}", style.red("not signed in")))?;
        } else if let Some(active) = &active {
            rt.line(format!(
                "agy: {} as {}",
                style.green("signed in"),
                style.bold(active)
            ))?;
        } else {
            let print = print_prefix
                .as_deref()
                .map(|prefix| style.dim(format!(" (fingerprint {prefix}…)")))
                .unwrap_or_default();
            rt.line(format!(
                "agy: {} as an unrecognised credential{} {}",
                style.yellow("signed in"),
                print,
                style.dim("(not a saved profile; run `agyp adopt --email <address>`)")
            ))?;
        }
        if let Some(expiry) = expiry {
            let remaining = parse_rfc3339_ms(&expiry).map_or(0, |expiry| expiry - rt.now_ms());
            let state = if remaining > 0 { "valid" } else { "expired" };
            rt.line(style.dim(format!(
                "  access token {state}; agy refreshes it automatically"
            )))?;
        }
        rt.line(style.dim(format!(
            "  {} profile(s), index at {}",
            index.profiles.len(),
            rt.vault().index_path().display()
        )))?;
        Ok(0)
    })
}

fn cmd_remove(rt: &mut Runtime, target: &str) -> Result<i32> {
    rt.with_lock(|rt| {
        let index = rt.vault().load_index()?;
        let profile = rt.vault().resolve(&index, target)?.clone();
        if active_email(&rt.live(), rt.keyring, &index).as_deref() == Some(profile.email.as_str()) {
            rt.warn(format!(
                "{} is the account agy is currently using; it stays signed in until you switch or log out",
                profile.email
            ))?;
        }
        rt.vault().del_secret(&profile.email);
        remove_catalog(&rt.paths.vault_dir, &profile.email);
        remove_usage_snapshot(&rt.paths.vault_dir, &profile.email, rt.now_ms());
        let mut next = index.clone();
        next.profiles.retain(|entry| entry.email != profile.email);
        if next.active.as_deref() == Some(profile.email.as_str()) {
            next.active = None;
        }
        rt.vault().save_index(&next)?;
        rt.line(format!("{} {}", rt.options.style.green("removed"), profile.email))?;
        Ok(0)
    })
}

fn cmd_label(rt: &mut Runtime, target: &str, new_label: Option<&str>, clear: bool) -> Result<i32> {
    let index = rt.vault().load_index()?;
    let profile = rt.vault().resolve(&index, target)?.clone();
    if clear {
        if profile.label.is_none() {
            rt.line(
                rt.options
                    .style
                    .dim(format!("{} has no label to clear", profile.email)),
            )?;
            return Ok(0);
        }
        let updated = ProfileMeta {
            label: None,
            ..profile.clone()
        };
        rt.vault().save_index(&upsert(&index, updated))?;
        rt.line(format!(
            "{} for {}",
            rt.options.style.green("cleared label"),
            rt.options.style.bold(&profile.email)
        ))?;
        return Ok(0);
    }
    match new_label.filter(|label| !label.is_empty()) {
        Some(label) => {
            let valid = rt
                .vault()
                .validate_label(label, Some(&profile.email), Some(&index))?;
            let updated = ProfileMeta {
                label: Some(valid.clone()),
                ..profile.clone()
            };
            rt.vault().save_index(&upsert(&index, updated))?;
            rt.line(format!(
                "{} {} as {}",
                rt.options.style.green("labeled"),
                rt.options.style.bold(&profile.email),
                rt.options.style.cyan(&valid)
            ))?;
        }
        None => match &profile.label {
            Some(label) => rt.line(format!(
                "{} is labeled {}",
                rt.options.style.bold(&profile.email),
                rt.options.style.cyan(label)
            ))?,
            None => rt.line(format!(
                "{} has no label",
                rt.options.style.bold(&profile.email)
            ))?,
        },
    }
    Ok(0)
}

fn cmd_min(rt: &mut Runtime, value: Option<&str>) -> Result<i32> {
    match value {
        None => {
            let config = load_config(&rt.paths.vault_dir);
            rt.line(format!("min remaining: {}%", config.min_remaining))?;
            rt.line(rt.options.style.dim(format!(
                "  config: {}",
                rt.paths.vault_dir.join("config.json").display()
            )))?;
        }
        Some(value) => {
            let min_remaining = parse_min_remaining(value)?;
            save_config(&rt.paths.vault_dir, crate::config::Config { min_remaining })?;
            rt.line(format!("min remaining set to {min_remaining}%"))?;
        }
    }
    Ok(0)
}

fn cmd_doctor(rt: &mut Runtime) -> Result<i32> {
    rt.with_lock(|rt| {
        let style = rt.options.style;
        let backend = rt.keyring.available();
        match backend {
            Ok(()) => rt.line(format!("{} keyring: {}", style.green("ok  "), rt.keyring.backend_name()))?,
            Err(detail) => rt.line(format!(
                "{} storage: file storage fallback ({detail})",
                style.green("ok  ")
            ))?,
        }
        let path = rt.backend.agy_path();
        rt.line(format!(
            "{} agy binary: {}",
            if path.is_some() { style.green("ok  ") } else { style.red("fail") },
            path.as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "not found on PATH".to_string())
        ))?;
        match rt.vault().load_index() {
            Ok(index) => {
                rt.line(format!(
                    "{} vault: {} profile(s) at {}",
                    style.green("ok  "),
                    index.profiles.len(),
                    rt.vault().index_path().display()
                ))?;
                let orphans: Vec<String> = index
                    .profiles
                    .iter()
                    .filter(|profile| rt.vault().get_secret(&profile.email).is_none())
                    .map(|profile| profile.email.clone())
                    .collect();
                if !orphans.is_empty() {
                    rt.line(format!(
                        "{} keyring entries missing for: {}. Run `agyp login --email <address>` to re-add.",
                        style.red("fail"),
                        orphans.join(", ")
                    ))?;
                }
            }
            Err(err) => rt.line(format!("{} {err}", style.red("fail")))?,
        }
        let config = load_config(&rt.paths.vault_dir);
        rt.line(format!(
            "{} min remaining: {}% at {}",
            style.green("ok  "),
            config.min_remaining,
            rt.paths.vault_dir.join("config.json").display()
        ))?;
        let running = agy_running(&ps_output(rt));
        rt.line(format!(
            "{} {}",
            if running { style.red("fail") } else { style.green("ok  ") },
            if running { "agy is running: switching is blocked" } else { "agy is not running" }
        ))?;
        let stale_switch = rt.vault().get_secret(SWITCH_BACKUP_ACCOUNT).is_some();
        rt.line(format!(
            "{} {}",
            if stale_switch { style.red("fail") } else { style.green("ok  ") },
            if stale_switch {
                "stale quota-switch backup present; the next command restores it"
            } else {
                "no stale quota-switch backup"
            }
        ))?;
        match rt.keyring.available() {
            Ok(()) => rt.line(style.dim(format!(
                "  secrets stored under keyring service \"{}\"",
                crate::vault::VAULT_SERVICE
            )))?,
            Err(_) => rt.line(style.dim(format!(
                "  secrets stored in {}",
                rt.vault().secrets_dir().display()
            )))?,
        }
        Ok(0)
    })
}

fn cmd_stats(rt: &mut Runtime, json: bool, reset: bool) -> Result<i32> {
    if reset {
        clear_usage_cache(&rt.paths.vault_dir, rt.now_ms());
        rt.line(format!(
            "{} cached usage statistics",
            rt.options.style.green("cleared")
        ))?;
        return Ok(0);
    }
    let index = rt.vault().load_index()?;
    let cache = load_usage_cache(&rt.paths.vault_dir, rt.now_ms());
    let known: BTreeSet<String> = index
        .profiles
        .iter()
        .filter(|profile| !profile.is_disabled() && rt.vault().get_secret(&profile.email).is_some())
        .map(|profile| profile.email.clone())
        .collect();
    let snapshots: Vec<Snapshot> = cache
        .snapshots
        .values()
        .filter(|snapshot| known.contains(&snapshot.email))
        .cloned()
        .collect();

    if json {
        let stats = calculate_plan_stats(
            &snapshots,
            Some(load_config(&rt.paths.vault_dir).min_remaining),
        );
        let value = serde_json::json!({
            "lastUpdated": cache.last_updated,
            "stats": stats,
            "cachedSnapshots": snapshots,
        });
        rt.line(
            serde_json::to_string_pretty(&value).map_err(|err| Error::internal(err.to_string()))?,
        )?;
        return Ok(0);
    }
    if snapshots.is_empty() {
        rt.line(rt.options.style.dim(
            "no usage statistics cached yet. Run `agyp usage` to fetch model & plan data across accounts.",
        ))?;
        return Ok(0);
    }
    let stats = calculate_plan_stats(
        &snapshots,
        Some(load_config(&rt.paths.vault_dir).min_remaining),
    );
    let style = rt.options.style;
    rt.line(style.bold("agyp usage & plan statistics"))?;
    rt.line(style.dim(format!(
        "  based on data for {} account(s), updated {}\n",
        snapshots.len(),
        cache.last_updated.chars().take(10).collect::<String>()
    )))?;
    rt.line(style.bold("Subscription Plans"))?;
    for (plan, count) in &stats.plans {
        rt.line(format!(
            "  {} {} profile(s)",
            style.cyan(format!("{plan:<20}")),
            style.yellow(format!("{count:>2}"))
        ))?;
    }
    if stats.total_monthly_credits > 0.0 {
        let fraction = stats.total_available_credits / stats.total_monthly_credits;
        rt.line(style.bold("\nPrompt Credits (Combined)"))?;
        rt.line(format!(
            "  {:<34} {} {:>4}% ({} / {} available)",
            "Prompt credits",
            bar(fraction, 15, style),
            (fraction * 100.0).round() as i64,
            stats.total_available_credits,
            stats.total_monthly_credits
        ))?;
    }
    rt.line(style.bold("\nQuota Pools (Average Across Accounts)"))?;
    for (model, entry) in &stats.model_stats {
        let average = if entry.count > 0 {
            entry.total_remaining_frac / entry.count as f64
        } else {
            0.0
        };
        let exhausted = if entry.exhausted_count > 0 {
            style.red(format!(" ({} exhausted)", entry.exhausted_count))
        } else {
            String::new()
        };
        let name = if model.chars().count() > 32 {
            format!("{}…", model.chars().take(31).collect::<String>())
        } else {
            model.clone()
        };
        rt.line(format!(
            "  {:<34} {} {:>4}% avg{}",
            name,
            bar(average, 15, style),
            (average * 100.0).round() as i64,
            exhausted
        ))?;
    }
    if let Some(best) = &stats.best_profile_for_use {
        rt.line(style.bold("\nRecommended Profile"))?;
        let why = match &best.agent_pool {
            Some(pool) => {
                let mut text = format!("{} {}%", pool.name, (pool.fraction * 100.0).round() as i64);
                if pool.fraction < 1.0
                    && let Some(window) = &pool.window
                {
                    text.push(' ');
                    text.push_str(window);
                }
                text.push_str(", the pool agy uses");
                text
            }
            None => format!("{}% average capacity", best.avg_quota_percentage),
        };
        rt.line(format!(
            "  {} {} {}",
            style.green("●"),
            style.bold(&best.email),
            style.dim(format!("({why})"))
        ))?;
    }
    Ok(0)
}

fn cmd_spinner(rt: &mut Runtime, seconds_arg: Option<&str>) -> Result<i32> {
    let seconds: f64 = match seconds_arg {
        Some(value) => value.parse().map_err(|_| spinner_error())?,
        None => 10.0,
    };
    if !seconds.is_finite() || seconds <= 0.0 {
        return Err(spinner_error());
    }
    let _current = get_random_spinner_text(None);
    std::thread::sleep(std::time::Duration::from_millis((seconds * 1000.0) as u64));
    rt.line(format!(
        "{} spinner demo ({}s)",
        rt.options.style.green("completed"),
        seconds
    ))?;
    Ok(0)
}

fn spinner_error() -> Error {
    Error::user("spinner duration must be a positive number of seconds (e.g. `agyp spinner 5`)")
}

/// A read-only "who should agy run as" answer for `agy_status` / the dashboard.
/// It checks quota in the same order as `auto`, but never installs or switches.
#[derive(Debug, Clone)]
pub struct Recommendation {
    pub profile: ProfileMeta,
    pub healthiest: HealthiestProfileResult,
}

pub fn recommend(rt: &mut Runtime<'_>, force: bool, refresh: bool) -> Result<Recommendation> {
    rt.with_lock(|rt| {
        let index = sync_back(rt, rt.vault().load_index()?)?;
        rt.vault().save_index(&index)?;
        require_known_live(rt, &index)?;
        match resolve_healthiest_profile(
            rt,
            &index,
            SelectionOptions {
                force,
                sticky: true,
                refresh,
                exclude_email: None,
            },
        ) {
            Ok((profile, healthiest)) => Ok(Recommendation {
                profile,
                healthiest,
            }),
            Err(ResolveError::NoUsable(message)) => Err(Error::user(message)),
            Err(ResolveError::Fatal(err)) => Err(err),
        }
    })
}

// ---------------------------------------------------------------- dispatch

pub fn run_with(rt: &mut Runtime<'_>, argv: &[String]) -> Result<i32> {
    let parsed = parse_args(argv)?;
    run_parsed(rt, parsed)
}

fn run_parsed(rt: &mut Runtime<'_>, parsed: ParsedArgs) -> Result<i32> {
    let aliases = command_aliases_owned();
    let primary = aliases
        .get(&parsed.command)
        .cloned()
        .unwrap_or_else(|| parsed.command.clone());

    if parsed.has_flag("version") || parsed.command == "-v" || parsed.command == "version" {
        rt.line(format!("agyp {}", rt.options.version))?;
        return Ok(0);
    }
    if parsed.has_flag("help") || parsed.command == "help" {
        let topic = if parsed.command == "help" {
            parsed.positional.first().cloned()
        } else {
            Some(parsed.command.clone())
        };
        let resolved = topic.as_deref().map(|topic| {
            aliases
                .get(topic)
                .cloned()
                .unwrap_or_else(|| topic.to_string())
        });
        let help = command_help();
        if let Some(topic) = resolved.as_deref().and_then(|topic| help.get(topic)) {
            rt.line(*topic)?;
        } else {
            rt.line(HELP)?;
        }
        return Ok(0);
    }

    let default_browser = parsed.has_flag("default-browser");
    let force = parsed.has_flag("force");
    let json = parsed.has_flag("json");
    let refresh = parsed.has_flag("refresh");
    let label = parsed.option("label").map(str::to_string);
    let email = parsed.option("email").map(str::to_string);
    let target = parsed.positional.first().cloned();
    let passthrough = parsed.passthrough.clone();

    if primary != "doctor" {
        recover_pending(rt)?;
    }

    match primary.as_str() {
        "adopt" => cmd_adopt(rt, label.as_deref(), email.as_deref()),
        "login" => cmd_login(
            rt,
            label.as_deref(),
            email.as_deref(),
            force,
            default_browser,
            &passthrough,
        ),
        "list" => cmd_list(rt, json),
        "enable" | "disable" => {
            let Some(target) = target else {
                return Err(Error::user(format!(
                    "{primary}: which profile? `agyp list` to see them"
                )));
            };
            cmd_availability(rt, &target, primary == "disable", force)
        }
        "refresh" => cmd_refresh(rt, target.as_deref(), force),
        "use" => {
            if parsed.has_flag("auto")
                || parsed.has_flag("best")
                || target.as_deref() == Some("auto")
                || target.as_deref() == Some("best")
            {
                return cmd_auto(rt, force, refresh);
            }
            let Some(target) = target else {
                return Err(Error::user("use: which profile? `agyp list` to see them"));
            };
            cmd_use(rt, &target, force)
        }
        "run" => {
            if parsed.has_flag("auto")
                || parsed.has_flag("best")
                || target.as_deref() == Some("auto")
                || target.as_deref() == Some("best")
            {
                return cmd_autorun(rt, force, refresh, default_browser, &passthrough);
            }
            cmd_run(rt, target.as_deref(), force, default_browser, &passthrough)
        }
        "auto" => {
            if target.as_deref() == Some("run") {
                return cmd_autorun(rt, force, refresh, default_browser, &passthrough);
            }
            cmd_auto(rt, force, refresh)
        }
        "autorun" => cmd_autorun(rt, force, refresh, default_browser, &passthrough),
        "usage" => cmd_usage(
            rt,
            if parsed.has_flag("all") {
                None
            } else {
                target.as_deref()
            },
            json,
            parsed.has_flag("models"),
            force,
            refresh,
            parsed.has_flag("all"),
        ),
        "update" => cmd_update(rt, parsed.has_flag("check"), force),
        "status" => cmd_status(rt, json),
        "label" => {
            let Some(target) = target else {
                return Err(Error::user("label: which profile? `agyp list` to see them"));
            };
            cmd_label(
                rt,
                &target,
                parsed.positional.get(1).map(String::as_str),
                parsed.has_flag("clear"),
            )
        }
        "min" => cmd_min(rt, target.as_deref()),
        "remove" => {
            let Some(target) = target else {
                return Err(Error::user("remove: which profile?"));
            };
            cmd_remove(rt, &target)
        }
        "doctor" => cmd_doctor(rt),
        "stats" => cmd_stats(
            rt,
            json,
            parsed.has_flag("reset") || parsed.has_flag("clear"),
        ),
        "spinner" => cmd_spinner(rt, target.as_deref()),
        _ => {
            let best = find_best_match(&parsed.command, ALL_COMMAND_NAMES, 3);
            let suggestion = format_suggestion(&parsed.command, best.as_deref());
            Err(Error::user(format!(
                "unknown command \"{}\"{suggestion}. Run `agyp help` to view commands.",
                parsed.command
            )))
        }
    }
}
