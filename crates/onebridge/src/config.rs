//! Configuration: flag > environment > `$ONEBRIDGE_HOME/config.env` > `settings` table > default
//! (PRD §5.12). Every value keeps the layer it came from so the dashboard can show it locked.

use std::{
    collections::BTreeMap,
    env,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use ob_core::Secret;

use crate::cli::Cli;

/// Where a resolved value came from. CLI, environment and `config.env` lock the value in the
/// dashboard; settings and defaults can be edited there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Cli,
    Env,
    File,
    Settings,
    Default,
}

impl Origin {
    pub fn label(self) -> &'static str {
        match self {
            Origin::Cli => "flag",
            Origin::Env => "environment",
            Origin::File => "config.env",
            Origin::Settings => "settings",
            Origin::Default => "default",
        }
    }

    /// A locked value cannot be changed from the dashboard.
    pub fn locked(self) -> bool {
        matches!(self, Origin::Cli | Origin::Env | Origin::File)
    }
}

#[derive(Clone, Debug)]
pub struct Value<T> {
    pub value: T,
    pub origin: Origin,
}

impl<T> Value<T> {
    fn new(value: T, origin: Origin) -> Self {
        Self { value, origin }
    }
}

/// The `settings` table, as the config layer needs it: JSON values flattened to text.
pub trait SettingsLookup {
    fn get(&self, key: &str) -> Option<String>;
}

impl SettingsLookup for BTreeMap<String, String> {
    fn get(&self, key: &str) -> Option<String> {
        BTreeMap::get(self, key).cloned()
    }
}

/// Stacked layers, already flattened to text.
pub struct Layers<'a> {
    pub cli: BTreeMap<&'static str, String>,
    pub env: BTreeMap<String, String>,
    pub file: BTreeMap<String, String>,
    pub settings: Option<&'a dyn SettingsLookup>,
}

impl Layers<'_> {
    fn pick(&self, key: &str) -> Option<(String, Origin)> {
        if let Some(v) = self.cli.get(key) {
            return Some((v.clone(), Origin::Cli));
        }
        if let Some(v) = self.env.get(key) {
            return Some((v.clone(), Origin::Env));
        }
        if let Some(v) = self.file.get(key) {
            return Some((v.clone(), Origin::File));
        }
        if SETTINGS_NEVER.contains(&key) {
            return None;
        }
        if let Some(v) = self.settings.and_then(|s| s.get(key)) {
            return Some((v, Origin::Settings));
        }
        None
    }

    /// Keys present in any layer, used to discover `ONEBRIDGE_EGRESS_<PROVIDER>`.
    fn keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.cli.keys().map(|k| k.to_string()).collect();
        keys.extend(self.env.keys().cloned());
        keys.extend(self.file.keys().cloned());
        keys
    }
}

pub const DEFAULT_HOST: &str = "127.0.0.1";
pub const DEFAULT_PORT: u16 = 20140;
pub const DEFAULT_TZ: &str = "Asia/Jayapura";
/// Keys the `settings` table may never supply (PRD §5.11/§5.12): the server's identity,
/// secrets and Access policy come from CLI, environment, `config.env` or defaults only, so a
/// dashboard row cannot move the bind address or turn verification off.
const SETTINGS_NEVER: &[&str] = &[
    "ONEBRIDGE_ADMIN_KEY",
    "ONEBRIDGE_MASTER_KEY_FILE",
    "ONEBRIDGE_BROWSER_LOGIN",
    "ONEBRIDGE_PUBLIC_API",
    "ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT",
    "ONEBRIDGE_SELF_UPDATE",
    "ONEBRIDGE_CF_ACCESS_AUD",
    "ONEBRIDGE_CF_ACCESS_TEAM",
    "ONEBRIDGE_HOST",
    "ONEBRIDGE_PORT",
    "ONEBRIDGE_HOME",
];
/// Every built-in provider. Antigravity was opt-in (PRD §5.12) until 2026-12-10, when the
/// owner asked for it to work out of the box like FreePi.
pub const DEFAULT_PROVIDERS: &[&str] = &["gemini", "freepi", "free", "commandcode", "antigravity"];

#[derive(Clone, Debug)]
pub struct R2Config {
    pub account_id: Value<Option<String>>,
    pub bucket: Value<Option<String>>,
    #[expect(dead_code, reason = "used for R2 upload in M5")]
    pub access_key_id: Value<Option<String>>,
    #[expect(dead_code, reason = "used for R2 upload in M5")]
    pub secret_access_key: Value<Option<String>>,
}

impl R2Config {
    pub fn is_configured(&self) -> bool {
        self.account_id.value.is_some() && self.bucket.value.is_some()
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub home: Value<PathBuf>,
    pub host: Value<String>,
    pub port: Value<u16>,
    pub admin_key: Value<Option<Secret>>,
    pub master_key_file: Value<Option<PathBuf>>,
    pub providers: Value<Vec<String>>,
    pub tz: Value<String>,
    /// `ONEBRIDGE_EGRESS_<PROVIDER>` → proxy URL.
    pub egress: BTreeMap<String, Value<String>>,
    pub cf_access_aud: Value<Option<String>>,
    pub cf_access_team: Value<Option<String>>,
    pub r2: R2Config,
    #[expect(dead_code, reason = "fixture recording reads this in M2")]
    pub record_dir: Value<Option<PathBuf>>,
    /// Opening a local browser window is a security-relevant boolean: empty or unknown is off.
    pub browser_login: Value<bool>,
    /// `/v1` and `/p/{provider}/v1` through the Cloudflare tunnel (ADR 0008); off unless the
    /// environment, CLI or `config.env` says so, never from a settings row.
    pub public_api: Value<bool>,
    /// Antigravity may use `direct` egress, also off the Mac from a datacenter IP. On by
    /// default since 2026-12-10 (owner: no setup, like FreePi); `false` from the environment,
    /// CLI or `config.env` forbids it, and a settings row cannot change it.
    pub antigravity_allow_direct: Value<bool>,
    /// The dashboard may install a release over this binary (`docs/specs/self-update.md`).
    /// On unless the environment, CLI or `config.env` says `false`; never from a settings row.
    pub self_update: Value<bool>,
}

impl Config {
    /// Reads the real environment and `config.env`.
    pub fn load(cli: &Cli, settings: Option<&dyn SettingsLookup>) -> Result<Self> {
        let env: BTreeMap<String, String> = env::vars().collect();
        Self::load_layers(&cli_layer(cli), env, settings)
    }

    /// Locates the home folder first (CLI > env > default), because it holds `config.env`.
    /// Settings cannot move the home folder: the database that holds settings lives in it.
    pub fn load_layers(
        cli: &BTreeMap<&'static str, String>,
        env: BTreeMap<String, String>,
        settings: Option<&dyn SettingsLookup>,
    ) -> Result<Self> {
        let home = home_from(cli, &env)?;
        let file = read_config_file(&home.join("config.env"))?;
        if file.contains_key("ONEBRIDGE_HOME") {
            bail!(
                "ONEBRIDGE_HOME in {} is ignored: set it in the environment or pass --home so it \
                 can be read before the file",
                home.join("config.env").display()
            );
        }
        let layers = Layers {
            cli: cli.clone(),
            env,
            file,
            settings,
        };
        Self::from_layers(&layers, home)
    }

    /// Pure resolution, for tests and for reloading after the settings table is open.
    pub fn from_layers(layers: &Layers<'_>, home: PathBuf) -> Result<Self> {
        let host = text(layers, "ONEBRIDGE_HOST", DEFAULT_HOST);
        let port = parsed(layers, "ONEBRIDGE_PORT", DEFAULT_PORT, |s| {
            s.parse::<u16>()
                .with_context(|| format!("ONEBRIDGE_PORT is not a port: {s}"))
        })?;
        let tz = text(layers, "ONEBRIDGE_TZ", DEFAULT_TZ);
        if let Err(e) = jiff::tz::TimeZone::get(&tz.value) {
            bail!("ONEBRIDGE_TZ is not a known time zone ({}): {e}", tz.value);
        }

        let admin_key = optional(layers, "ONEBRIDGE_ADMIN_KEY", |s| {
            (!s.is_empty()).then(|| Secret::new(s.into_bytes()))
        });
        let master_key_file = optional(layers, "ONEBRIDGE_MASTER_KEY_FILE", |s| {
            (!s.is_empty()).then(|| expand_tilde(&s))
        });
        let providers = parsed(layers, "ONEBRIDGE_PROVIDERS", default_providers(), |s| {
            Ok(parse_list(&s))
        })?;

        let mut egress = BTreeMap::new();
        for key in layers.keys() {
            let Some(provider) = key.strip_prefix("ONEBRIDGE_EGRESS_") else {
                continue;
            };
            if provider.is_empty() {
                continue;
            }
            if let Some((value, origin)) = layers.pick(&key)
                && !value.is_empty()
            {
                egress.insert(provider.to_ascii_lowercase(), Value::new(value, origin));
            }
        }

        let cf_access_aud = optional(layers, "ONEBRIDGE_CF_ACCESS_AUD", non_empty);
        let cf_access_team = optional(layers, "ONEBRIDGE_CF_ACCESS_TEAM", non_empty);
        let record_dir = optional(layers, "ONEBRIDGE_RECORD_DIR", |s| {
            (!s.is_empty()).then(|| expand_tilde(&s))
        });
        // The Mac binary runs where a Chrome window can be opened; a Linux host (bbserver)
        // has no display, so the remote dashboard must offer paste instead (PRD §5.6.3).
        // An explicit ONEBRIDGE_BROWSER_LOGIN still wins, and an unreadable value is false.
        let browser_login = parsed(
            layers,
            "ONEBRIDGE_BROWSER_LOGIN",
            cfg!(target_os = "macos"),
            |s| Ok(parse_bool(&s)),
        )?;
        let public_api = parsed(layers, "ONEBRIDGE_PUBLIC_API", false, |s| {
            Ok(parse_bool(&s))
        })?;
        let antigravity_allow_direct =
            parsed(layers, "ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT", true, |s| {
                Ok(parse_bool(&s))
            })?;
        let self_update = parsed(layers, "ONEBRIDGE_SELF_UPDATE", true, |s| {
            Ok(!matches!(
                s.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "no" | "off"
            ))
        })?;

        let config = Config {
            home: Value::new(home, home_origin(layers)),
            host,
            port,
            admin_key,
            master_key_file,
            providers,
            tz,
            egress,
            cf_access_aud,
            cf_access_team,
            r2: R2Config {
                account_id: optional(layers, "ONEBRIDGE_R2_ACCOUNT_ID", non_empty),
                bucket: optional(layers, "ONEBRIDGE_R2_BUCKET", non_empty),
                access_key_id: optional(layers, "ONEBRIDGE_R2_ACCESS_KEY_ID", non_empty),
                secret_access_key: optional(layers, "ONEBRIDGE_R2_SECRET_ACCESS_KEY", non_empty),
            },
            record_dir,
            browser_login,
            public_api,
            antigravity_allow_direct,
            self_update,
        };
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        let ip: IpAddr = self.host.value.parse().with_context(|| {
            format!("ONEBRIDGE_HOST must be an IP address: {}", self.host.value)
        })?;
        if !ip.is_loopback() && self.admin_key.value.is_none() {
            // Fail closed: a public bind without an admin key cannot be authenticated.
            bail!(
                "refusing to bind {}:{} without ONEBRIDGE_ADMIN_KEY",
                ip,
                self.port.value
            );
        }
        // Fail closed: serve drops Access verification unless both halves are set, so a half
        // pair must stop the start (and doctor) with the variable that is missing.
        match (&self.cf_access_aud.value, &self.cf_access_team.value) {
            (Some(_), None) => bail!(
                "ONEBRIDGE_CF_ACCESS_AUD is set but ONEBRIDGE_CF_ACCESS_TEAM is missing: set both \
                 or neither"
            ),
            (None, Some(_)) => bail!(
                "ONEBRIDGE_CF_ACCESS_TEAM is set but ONEBRIDGE_CF_ACCESS_AUD is missing: set both \
                 or neither"
            ),
            _ => {}
        }
        Ok(())
    }

    pub fn bind_addr(&self) -> Result<SocketAddr> {
        let ip: IpAddr = self.host.value.parse().with_context(|| {
            format!("ONEBRIDGE_HOST must be an IP address: {}", self.host.value)
        })?;
        Ok(SocketAddr::new(ip, self.port.value))
    }

    /// Every value an explicit layer set, with that layer's name, for the dashboard's
    /// "locked" badge (PRD §5.12).
    pub fn locked(&self) -> Vec<(&'static str, &'static str)> {
        let mut out = Vec::new();
        let mut add = |key: &'static str, origin: Origin| {
            if origin.locked() {
                out.push((key, origin.label()));
            }
        };
        add("ONEBRIDGE_HOME", self.home.origin);
        add("ONEBRIDGE_HOST", self.host.origin);
        add("ONEBRIDGE_PORT", self.port.origin);
        add("ONEBRIDGE_ADMIN_KEY", self.admin_key.origin);
        add("ONEBRIDGE_MASTER_KEY_FILE", self.master_key_file.origin);
        add("ONEBRIDGE_PROVIDERS", self.providers.origin);
        add("ONEBRIDGE_TZ", self.tz.origin);
        add("ONEBRIDGE_CF_ACCESS_AUD", self.cf_access_aud.origin);
        add("ONEBRIDGE_CF_ACCESS_TEAM", self.cf_access_team.origin);
        for (provider, value) in &self.egress {
            let _ = provider;
            add("ONEBRIDGE_EGRESS", value.origin);
        }
        out
    }

    pub fn is_loopback(&self) -> bool {
        self.host
            .value
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
    }
}

fn cli_layer(cli: &Cli) -> BTreeMap<&'static str, String> {
    let mut map = BTreeMap::new();
    if let Some(v) = &cli.host {
        map.insert("ONEBRIDGE_HOST", v.clone());
    }
    if let Some(v) = cli.port {
        map.insert("ONEBRIDGE_PORT", v.to_string());
    }
    if let Some(v) = &cli.home {
        map.insert("ONEBRIDGE_HOME", v.display().to_string());
    }
    if let Some(v) = &cli.admin_key {
        map.insert("ONEBRIDGE_ADMIN_KEY", v.clone());
    }
    if let Some(v) = &cli.tz {
        map.insert("ONEBRIDGE_TZ", v.clone());
    }
    if let Some(v) = &cli.providers {
        map.insert("ONEBRIDGE_PROVIDERS", v.clone());
    }
    map
}

pub(crate) fn home_from(
    cli: &BTreeMap<&'static str, String>,
    env: &BTreeMap<String, String>,
) -> Result<PathBuf> {
    if let Some(v) = cli.get("ONEBRIDGE_HOME") {
        return Ok(expand_tilde(v));
    }
    if let Some(v) = env.get("ONEBRIDGE_HOME") {
        return Ok(expand_tilde(v));
    }
    let home = env
        .get("HOME")
        .filter(|h| !h.is_empty())
        .context("HOME is not set; cannot locate ~/.onebridge")?;
    Ok(PathBuf::from(home).join(".onebridge"))
}

fn home_origin(layers: &Layers<'_>) -> Origin {
    if layers.cli.contains_key("ONEBRIDGE_HOME") {
        Origin::Cli
    } else if layers.env.contains_key("ONEBRIDGE_HOME") {
        Origin::Env
    } else {
        Origin::Default
    }
}

fn text(layers: &Layers<'_>, key: &str, default: &str) -> Value<String> {
    match layers.pick(key) {
        Some((value, origin)) => Value::new(value, origin),
        None => Value::new(default.to_string(), Origin::Default),
    }
}

fn parsed<T, F>(layers: &Layers<'_>, key: &str, default: T, parse: F) -> Result<Value<T>>
where
    F: FnOnce(String) -> Result<T>,
{
    match layers.pick(key) {
        Some((value, origin)) => Ok(Value::new(parse(value)?, origin)),
        None => Ok(Value::new(default, Origin::Default)),
    }
}

fn optional<T, F>(layers: &Layers<'_>, key: &str, parse: F) -> Value<Option<T>>
where
    F: FnOnce(String) -> Option<T>,
{
    match layers.pick(key) {
        Some((value, origin)) => Value::new(parse(value), origin),
        None => Value::new(None, Origin::Default),
    }
}

fn non_empty(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

fn parse_list(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    for item in s.split(',') {
        let item = item.trim();
        if !item.is_empty() && !out.iter().any(|x: &String| x == item) {
            out.push(item.to_string());
        }
    }
    out
}

fn default_providers() -> Vec<String> {
    DEFAULT_PROVIDERS.iter().map(|p| (*p).to_string()).collect()
}

/// Security-relevant booleans read fail-closed: only an explicit true enables them.
pub fn parse_bool(s: &str) -> bool {
    matches!(
        s.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/")
        && let Some(home) = env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(path)
}

/// Reads `KEY=VALUE` lines: `#` starts a comment, values may be single or double quoted.
pub fn parse_config_env(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
        let Some((key, value)) = line.split_once('=') else {
            continue; // Not a setting; config.env is shared with shells.
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        out.insert(key.to_string(), parse_config_value(value.trim()));
    }
    out
}

fn parse_config_value(value: &str) -> String {
    if let Some(rest) = value.strip_prefix('"') {
        return unescape_double(rest);
    }
    if let Some(rest) = value.strip_prefix('\'') {
        return rest.split('\'').next().unwrap_or(rest).to_string();
    }
    // Unquoted: a `#` starts a trailing comment.
    value.split('#').next().unwrap_or("").trim_end().to_string()
}

fn unescape_double(value: &str) -> String {
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => break,
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(other) => out.push(other),
                None => break,
            },
            other => out.push(other),
        }
    }
    out
}

fn read_config_file(path: &Path) -> Result<BTreeMap<String, String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(parse_config_env(&text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layers<'a>(
        cli: &[(&'static str, &str)],
        env: &[(&str, &str)],
        file: &[(&str, &str)],
        settings: &'a BTreeMap<String, String>,
    ) -> Layers<'a> {
        Layers {
            cli: cli.iter().map(|(k, v)| (*k, (*v).to_string())).collect(),
            env: env
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
            file: file
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
            settings: Some(settings),
        }
    }

    #[test]
    fn precedence_is_cli_env_file_settings_default() {
        let mut settings = BTreeMap::new();
        settings.insert("ONEBRIDGE_PORT".to_string(), "4000".to_string());
        settings.insert("ONEBRIDGE_HOST".to_string(), "10.0.0.1".to_string());
        settings.insert("ONEBRIDGE_TZ".to_string(), "Asia/Jakarta".to_string());

        let from_settings = Config::from_layers(
            &layers(
                &[("ONEBRIDGE_PORT", "1000")],
                &[
                    ("ONEBRIDGE_HOST", "10.0.0.2"),
                    ("ONEBRIDGE_ADMIN_KEY", "env-key"),
                ],
                &[("ONEBRIDGE_PORT", "2000")],
                &settings,
            ),
            PathBuf::from("/tmp/home"),
        )
        .unwrap();
        assert_eq!(from_settings.port.value, 1000);
        assert_eq!(from_settings.port.origin, Origin::Cli);
        assert_eq!(from_settings.host.value, "10.0.0.2");
        assert_eq!(from_settings.host.origin, Origin::Env);
        assert_eq!(from_settings.admin_key.origin, Origin::Env);

        let from_file = Config::from_layers(
            &layers(&[], &[], &[("ONEBRIDGE_PORT", "2000")], &settings),
            PathBuf::from("/tmp/home"),
        )
        .unwrap();
        assert_eq!(from_file.port.value, 2000);
        assert_eq!(from_file.port.origin, Origin::File);

        let from_settings_only = Config::from_layers(
            &layers(&[], &[], &[], &settings),
            PathBuf::from("/tmp/home"),
        )
        .unwrap();
        assert_eq!(from_settings_only.port.value, DEFAULT_PORT);
        assert_eq!(from_settings_only.port.origin, Origin::Default);
        assert_eq!(from_settings_only.host.value, DEFAULT_HOST);
        assert!(from_settings_only.admin_key.value.is_none());
        assert_eq!(from_settings_only.tz.value, "Asia/Jakarta");
        assert_eq!(from_settings_only.tz.origin, Origin::Settings);

        let defaults = Config::from_layers(
            &layers(&[], &[], &[], &BTreeMap::new()),
            PathBuf::from("/tmp/home"),
        )
        .unwrap();
        assert_eq!(defaults.port.value, DEFAULT_PORT);
        assert_eq!(defaults.port.origin, Origin::Default);
        assert_eq!(defaults.host.value, DEFAULT_HOST);
        assert_eq!(defaults.tz.value, DEFAULT_TZ);
    }

    #[test]
    fn locked_values_are_the_explicit_layers() {
        assert!(Origin::Cli.locked());
        assert!(Origin::Env.locked());
        assert!(Origin::File.locked());
        assert!(!Origin::Settings.locked());
        assert!(!Origin::Default.locked());
    }

    #[test]
    fn config_env_honours_comments_and_quotes() {
        let parsed = parse_config_env(
            r#"
# comment
ONEBRIDGE_PORT=20140
ONEBRIDGE_ADMIN_KEY="s3cret#still-key"
ONEBRIDGE_TZ='Asia/Jayapura'
export ONEBRIDGE_EGRESS_GEMINI=socks5h://127.0.0.1:9050
ONEBRIDGE_HOST=127.0.0.1  # trailing
NOT_A_SETTING
"#,
        );
        assert_eq!(parsed["ONEBRIDGE_PORT"], "20140");
        assert_eq!(parsed["ONEBRIDGE_ADMIN_KEY"], "s3cret#still-key");
        assert_eq!(parsed["ONEBRIDGE_TZ"], "Asia/Jayapura");
        assert_eq!(
            parsed["ONEBRIDGE_EGRESS_GEMINI"],
            "socks5h://127.0.0.1:9050"
        );
        assert_eq!(parsed["ONEBRIDGE_HOST"], "127.0.0.1");
        assert!(!parsed.contains_key("NOT_A_SETTING"));
    }

    #[test]
    fn non_loopback_without_admin_key_is_refused() {
        let err = Config::from_layers(
            &layers(&[], &[("ONEBRIDGE_HOST", "0.0.0.0")], &[], &BTreeMap::new()),
            PathBuf::from("/tmp/home"),
        )
        .unwrap_err();
        assert!(err.to_string().contains("ONEBRIDGE_ADMIN_KEY"));
    }

    #[test]
    fn empty_admin_key_counts_as_missing() {
        let err = Config::from_layers(
            &layers(
                &[],
                &[
                    ("ONEBRIDGE_HOST", "192.168.1.2"),
                    ("ONEBRIDGE_ADMIN_KEY", ""),
                ],
                &[],
                &BTreeMap::new(),
            ),
            PathBuf::from("/tmp/home"),
        )
        .unwrap_err();
        assert!(err.to_string().contains("refusing to bind"));
    }

    #[test]
    fn non_loopback_with_admin_key_is_allowed() {
        let cfg = Config::from_layers(
            &layers(
                &[],
                &[
                    ("ONEBRIDGE_HOST", "192.168.1.2"),
                    ("ONEBRIDGE_ADMIN_KEY", "k"),
                ],
                &[],
                &BTreeMap::new(),
            ),
            PathBuf::from("/tmp/home"),
        )
        .unwrap();
        assert!(!cfg.is_loopback());
    }

    #[test]
    fn half_a_cf_access_pair_is_refused() {
        let err = Config::from_layers(
            &layers(
                &[],
                &[("ONEBRIDGE_CF_ACCESS_AUD", "aud-tag")],
                &[],
                &BTreeMap::new(),
            ),
            PathBuf::from("/tmp/home"),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("ONEBRIDGE_CF_ACCESS_TEAM"),
            "{err}"
        );

        let err = Config::from_layers(
            &layers(
                &[],
                &[("ONEBRIDGE_CF_ACCESS_TEAM", "team")],
                &[],
                &BTreeMap::new(),
            ),
            PathBuf::from("/tmp/home"),
        )
        .unwrap_err();
        assert!(err.to_string().contains("ONEBRIDGE_CF_ACCESS_AUD"), "{err}");
    }

    #[test]
    fn a_complete_cf_access_pair_is_accepted() {
        let cfg = Config::from_layers(
            &layers(
                &[],
                &[
                    ("ONEBRIDGE_CF_ACCESS_AUD", "aud-tag"),
                    ("ONEBRIDGE_CF_ACCESS_TEAM", "team"),
                ],
                &[],
                &BTreeMap::new(),
            ),
            PathBuf::from("/tmp/home"),
        )
        .unwrap();
        assert_eq!(cfg.cf_access_aud.value.as_deref(), Some("aud-tag"));
        assert_eq!(cfg.cf_access_team.value.as_deref(), Some("team"));
    }

    #[test]
    fn settings_cannot_supply_security_or_server_keys() {
        let settings = BTreeMap::from([
            (
                "ONEBRIDGE_ADMIN_KEY".to_string(),
                "from-dashboard".to_string(),
            ),
            (
                "ONEBRIDGE_MASTER_KEY_FILE".to_string(),
                "/tmp/elsewhere/key".to_string(),
            ),
            ("ONEBRIDGE_BROWSER_LOGIN".to_string(), "true".to_string()),
            ("ONEBRIDGE_CF_ACCESS_AUD".to_string(), "aud".to_string()),
            ("ONEBRIDGE_CF_ACCESS_TEAM".to_string(), "team".to_string()),
            ("ONEBRIDGE_HOST".to_string(), "0.0.0.0".to_string()),
            ("ONEBRIDGE_PORT".to_string(), "9999".to_string()),
            ("ONEBRIDGE_HOME".to_string(), "/tmp/elsewhere".to_string()),
            ("ONEBRIDGE_TZ".to_string(), "Asia/Jakarta".to_string()),
        ]);
        let cfg = Config::from_layers(
            &layers(&[], &[], &[], &settings),
            PathBuf::from("/tmp/home"),
        )
        .unwrap();

        assert_eq!(cfg.host.value, DEFAULT_HOST);
        assert_eq!(cfg.host.origin, Origin::Default);
        assert_eq!(cfg.port.value, DEFAULT_PORT);
        assert_eq!(cfg.port.origin, Origin::Default);
        assert!(cfg.admin_key.value.is_none());
        assert!(cfg.master_key_file.value.is_none());
        assert_eq!(cfg.browser_login.value, cfg!(target_os = "macos"));
        assert!(cfg.cf_access_aud.value.is_none());
        assert!(cfg.cf_access_team.value.is_none());
        assert_eq!(cfg.home.value, PathBuf::from("/tmp/home"));

        // A dashboard-editable key still applies.
        assert_eq!(cfg.tz.value, "Asia/Jakarta");
        assert_eq!(cfg.tz.origin, Origin::Settings);
    }

    #[test]
    fn browser_login_defaults_to_the_host_display() {
        let cfg = Config::from_layers(
            &layers(&[], &[], &[], &BTreeMap::new()),
            PathBuf::from("/tmp/home"),
        )
        .unwrap();
        // The Mac can open Chrome; a Linux host (bbserver) has no display.
        assert_eq!(cfg.browser_login.value, cfg!(target_os = "macos"));
        assert_eq!(cfg.browser_login.origin, Origin::Default);

        // An explicit value still wins in both directions.
        let off = Config::from_layers(
            &layers(
                &[],
                &[("ONEBRIDGE_BROWSER_LOGIN", "false")],
                &[],
                &BTreeMap::new(),
            ),
            PathBuf::from("/tmp/home"),
        )
        .unwrap();
        assert!(!off.browser_login.value);
    }

    #[test]
    fn the_public_api_is_off_unless_the_environment_turns_it_on() {
        let home = || PathBuf::from("/tmp/home");
        let off = Config::from_layers(&layers(&[], &[], &[], &BTreeMap::new()), home()).unwrap();
        assert!(!off.public_api.value);
        assert_eq!(off.public_api.origin, Origin::Default);

        let on = Config::from_layers(
            &layers(
                &[],
                &[("ONEBRIDGE_PUBLIC_API", "true")],
                &[],
                &BTreeMap::new(),
            ),
            home(),
        )
        .unwrap();
        assert!(on.public_api.value);
        assert_eq!(on.public_api.origin, Origin::Env);

        // A dashboard settings row cannot open `/v1` to the internet, and an unreadable value
        // keeps it closed.
        let settings = BTreeMap::from([("ONEBRIDGE_PUBLIC_API".to_string(), "true".to_string())]);
        let from_settings = Config::from_layers(&layers(&[], &[], &[], &settings), home()).unwrap();
        assert!(!from_settings.public_api.value);
        let unreadable = Config::from_layers(
            &layers(
                &[],
                &[],
                &[("ONEBRIDGE_PUBLIC_API", "maybe")],
                &BTreeMap::new(),
            ),
            home(),
        )
        .unwrap();
        assert!(!unreadable.public_api.value);
    }

    /// Owner request 2026-12-10: Antigravity needs no setup, so direct egress is allowed by
    /// default on every host. The operator can still forbid it from the environment
    /// (`false`); a dashboard settings row cannot change it either way.
    #[test]
    fn direct_antigravity_egress_is_allowed_unless_the_operator_forbids_it() {
        let home = || PathBuf::from("/tmp/home");
        let default =
            Config::from_layers(&layers(&[], &[], &[], &BTreeMap::new()), home()).unwrap();
        assert!(default.antigravity_allow_direct.value);

        let off = Config::from_layers(
            &layers(
                &[],
                &[],
                &[("ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT", "false")],
                &BTreeMap::new(),
            ),
            home(),
        )
        .unwrap();
        assert!(!off.antigravity_allow_direct.value);

        let settings = BTreeMap::from([(
            "ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT".to_string(),
            "false".to_string(),
        )]);
        let from_settings = Config::from_layers(&layers(&[], &[], &[], &settings), home()).unwrap();
        assert!(from_settings.antigravity_allow_direct.value);
    }

    /// `docs/specs/self-update.md` §5: on unless the environment, CLI or `config.env` says
    /// `false`; a dashboard settings row cannot change it.
    #[test]
    fn self_update_is_on_unless_the_operator_turns_it_off() {
        let home = || PathBuf::from("/tmp/home");
        let default =
            Config::from_layers(&layers(&[], &[], &[], &BTreeMap::new()), home()).unwrap();
        assert!(default.self_update.value);

        for (env, file) in [
            (&[("ONEBRIDGE_SELF_UPDATE", "false")][..], &[][..]),
            (&[][..], &[("ONEBRIDGE_SELF_UPDATE", "false")][..]),
        ] {
            let off =
                Config::from_layers(&layers(&[], env, file, &BTreeMap::new()), home()).unwrap();
            assert!(!off.self_update.value);
        }

        let settings = BTreeMap::from([("ONEBRIDGE_SELF_UPDATE".to_string(), "false".to_string())]);
        let from_settings = Config::from_layers(&layers(&[], &[], &[], &settings), home()).unwrap();
        assert!(from_settings.self_update.value);
    }

    #[test]
    fn security_booleans_are_fail_closed() {
        assert!(!parse_bool(""));
        assert!(!parse_bool("maybe"));
        assert!(!parse_bool("0"));
        assert!(parse_bool("true"));
        assert!(parse_bool("YES"));

        let cfg = Config::from_layers(
            &layers(
                &[],
                &[("ONEBRIDGE_BROWSER_LOGIN", "nonsense")],
                &[],
                &BTreeMap::new(),
            ),
            PathBuf::from("/tmp/home"),
        )
        .unwrap();
        assert!(!cfg.browser_login.value);
    }

    /// Owner request 2026-12-10: Antigravity works out of the box like FreePi, so a fresh
    /// install lists it with no `ONEBRIDGE_PROVIDERS`.
    #[test]
    fn providers_default_includes_antigravity() {
        let cfg = Config::from_layers(
            &layers(&[], &[], &[], &BTreeMap::new()),
            PathBuf::from("/tmp/home"),
        )
        .unwrap();
        assert!(cfg.providers.value.iter().any(|p| p == "antigravity"));
        assert!(cfg.providers.value.iter().any(|p| p == "gemini"));

        let cfg = Config::from_layers(
            &layers(
                &[],
                &[("ONEBRIDGE_PROVIDERS", "gemini, antigravity ,gemini")],
                &[],
                &BTreeMap::new(),
            ),
            PathBuf::from("/tmp/home"),
        )
        .unwrap();
        assert_eq!(cfg.providers.value, ["gemini", "antigravity"]);
    }

    #[test]
    fn egress_is_collected_per_provider() {
        let cfg = Config::from_layers(
            &layers(
                &[],
                &[("ONEBRIDGE_EGRESS_FREEPI", "socks5h://127.0.0.1:1080")],
                &[("ONEBRIDGE_EGRESS_GEMINI", "http://127.0.0.1:8080")],
                &BTreeMap::new(),
            ),
            PathBuf::from("/tmp/home"),
        )
        .unwrap();
        assert_eq!(cfg.egress["freepi"].value, "socks5h://127.0.0.1:1080");
        assert_eq!(cfg.egress["freepi"].origin, Origin::Env);
        assert_eq!(cfg.egress["gemini"].origin, Origin::File);
    }

    #[test]
    fn unknown_time_zone_is_refused() {
        let err = Config::from_layers(
            &layers(
                &[],
                &[("ONEBRIDGE_TZ", "Mars/Olympus")],
                &[],
                &BTreeMap::new(),
            ),
            PathBuf::from("/tmp/home"),
        )
        .unwrap_err();
        assert!(err.to_string().contains("ONEBRIDGE_TZ"));
    }

    #[test]
    fn bad_port_is_named_in_the_error() {
        let err = Config::from_layers(
            &layers(&[], &[("ONEBRIDGE_PORT", "70000")], &[], &BTreeMap::new()),
            PathBuf::from("/tmp/home"),
        )
        .unwrap_err();
        assert!(err.to_string().contains("ONEBRIDGE_PORT"));
    }

    #[test]
    fn home_in_config_env_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("config.env"), "ONEBRIDGE_HOME=/elsewhere\n").unwrap();
        let env = BTreeMap::from([(
            "ONEBRIDGE_HOME".to_string(),
            dir.path().display().to_string(),
        )]);
        let err = Config::load_layers(&BTreeMap::new(), env, None).unwrap_err();
        assert!(err.to_string().contains("ONEBRIDGE_HOME"));
    }

    #[test]
    fn config_env_file_is_read_from_home() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.env"),
            "ONEBRIDGE_PORT=20000\nONEBRIDGE_ADMIN_KEY=from-file\n",
        )
        .unwrap();
        let env = BTreeMap::from([
            ("HOME".to_string(), dir.path().display().to_string()),
            (
                "ONEBRIDGE_HOME".to_string(),
                dir.path().display().to_string(),
            ),
        ]);
        let cfg = Config::load_layers(&BTreeMap::new(), env, None).unwrap();
        assert_eq!(cfg.port.value, 20000);
        assert_eq!(cfg.port.origin, Origin::File);
        assert_eq!(cfg.admin_key.origin, Origin::File);
        assert_eq!(cfg.home.value, dir.path());
    }
}
