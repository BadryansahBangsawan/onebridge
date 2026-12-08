//! `onebridge import`: reads the old bridges' state and writes their accounts into the
//! store (PRD §9 step 1).
//!
//! Every source is read-only: the old files are never edited, moved or deleted. The import
//! is idempotent because accounts upsert on their store identity (or provider + name), and
//! a dry run classifies the same way but writes nothing.

mod agy;
mod commandcode;
mod freecode;
mod freepi;
mod gsb;
mod util;

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context, Result};
use ob_core::AccountStatus;
use ob_store::{AccountPatch, AccountRow, NewAccount, Store};

use crate::cli::Cli;
use crate::config::Config;

pub use util::{Options, Source};

/// Why a freshly imported gsb account is paused. The cookie jar is still being rotated by
/// gemini-stealth-bridge; two rotators logging the same account out is the failure this
/// prevents (owner hard rule).
pub const GSB_PAUSED_REASON: &str =
    "imported from gsb: resume after gemini-stealth-bridge is stopped";

/// One account the import would write, plus the owner-facing flags the store keeps outside
/// `NewAccount`.
pub struct PlannedAccount {
    pub source: Source,
    pub new: NewAccount,
    pub disabled: bool,
    pub priority: Option<i32>,
    pub quarantine: Option<String>,
}

pub enum Planned {
    Account(Box<PlannedAccount>),
    Skip {
        source: Source,
        name: String,
        reason: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Added,
    Updated,
    Skipped,
}

pub struct Entry {
    pub source: Source,
    pub provider: String,
    pub name: String,
    pub outcome: Outcome,
    pub reason: Option<String>,
}

#[derive(Default)]
pub struct Report {
    pub entries: Vec<Entry>,
}

impl Report {
    pub fn counts(&self) -> (usize, usize, usize) {
        let mut added = 0;
        let mut updated = 0;
        let mut skipped = 0;
        for entry in &self.entries {
            match entry.outcome {
                Outcome::Added => added += 1,
                Outcome::Updated => updated += 1,
                Outcome::Skipped => skipped += 1,
            }
        }
        (added, updated, skipped)
    }

    /// Every line names a source, an account and a result. Secrets never enter this text:
    /// sources only put file paths and identities into `reason`.
    pub fn render(&self, dry_run: bool) -> String {
        let mut out = String::new();
        for entry in &self.entries {
            let state = match (entry.outcome, dry_run) {
                (Outcome::Added, false) => "added",
                (Outcome::Added, true) => "would add",
                (Outcome::Updated, false) => "updated",
                (Outcome::Updated, true) => "would update",
                (Outcome::Skipped, _) => "skipped",
            };
            let name = if entry.name.is_empty() {
                "-"
            } else {
                entry.name.as_str()
            };
            let reason = entry.reason.as_deref().unwrap_or("");
            if reason.is_empty() {
                out.push_str(&format!(
                    "{:<12} {:<14} {:<26} {state}\n",
                    entry.source.id(),
                    entry.provider,
                    name
                ));
            } else {
                out.push_str(&format!(
                    "{:<12} {:<14} {:<26} {state} ({reason})\n",
                    entry.source.id(),
                    entry.provider,
                    name
                ));
            }
        }
        let (added, updated, skipped) = self.counts();
        if dry_run {
            out.push_str(&format!(
                "dry run: {added} would be added, {updated} would be updated, {skipped} skipped; nothing written\n"
            ));
        } else {
            out.push_str(&format!(
                "import: {added} added, {updated} updated, {skipped} skipped\n"
            ));
        }
        out
    }
}

/// One source as the dashboard's import page lists it.
pub struct SourceSurvey {
    pub id: &'static str,
    pub path: PathBuf,
    pub found: bool,
    pub accounts: usize,
}

/// What exists on this host, without writing anything. Reuses each source's own planner, so
/// the count matches what an import would actually write.
pub fn survey(options: &Options) -> Vec<SourceSurvey> {
    Source::ALL
        .into_iter()
        .map(|source| {
            let planned = plan_source(source, options);
            let accounts = planned
                .iter()
                .filter(|plan| matches!(plan, Planned::Account(_)))
                .count();
            let path = match source {
                Source::Gsb => gsb::survey_path(options),
                Source::Freecode => freecode::survey_path(options),
                Source::Freepi => freepi::survey_path(options),
                Source::Commandcode => commandcode::survey_path(options),
                Source::Agy => agy::survey_path(options),
            };
            SourceSurvey {
                id: source.id(),
                found: path.exists() || accounts > 0,
                path,
                accounts,
            }
        })
        .collect()
}

/// HTTP adapter for the dashboard: the same `run`/`survey` as `onebridge import`, reading
/// this host's home only. The process environment is passed in as the CLI does.
pub struct HttpImporter {
    store: Store,
    home: PathBuf,
    env: BTreeMap<String, String>,
}

impl HttpImporter {
    /// Reads the old bridges' state from the user's home, as `onebridge import` does.
    pub fn for_user(store: Store, env: BTreeMap<String, String>) -> Self {
        let home = user_home(&env);
        Self { store, home, env }
    }

    fn options(&self) -> Options {
        Options {
            only: None,
            dry_run: false,
            activate: false,
            path: None,
            home: self.home.clone(),
            env: self.env.clone(),
        }
    }
}

#[async_trait::async_trait]
impl ob_server::surface::ImportRunner for HttpImporter {
    async fn sources(&self) -> Result<serde_json::Value, String> {
        let options = self.options();
        let surveys = tokio::task::spawn_blocking(move || survey(&options))
            .await
            .map_err(|error| error.to_string())?;
        Ok(serde_json::json!({
            "sources": surveys
                .iter()
                .map(|source| serde_json::json!({
                    "id": source.id,
                    "path": source.path.display().to_string(),
                    "found": source.found,
                    "accounts": source.accounts,
                }))
                .collect::<Vec<_>>(),
        }))
    }

    async fn run(
        &self,
        sources: Option<Vec<String>>,
        activate: bool,
    ) -> Result<serde_json::Value, String> {
        let store = self.store.clone();
        let options = self.options();
        tokio::task::spawn_blocking(move || {
            let mut requested = Vec::new();
            let mut skipped = Vec::new();
            match sources {
                None => requested.extend(Source::ALL),
                Some(list) => {
                    for id in list {
                        match id.parse::<Source>() {
                            Ok(source) => requested.push(source),
                            Err(_) => skipped.push(serde_json::json!({
                                "source": id,
                                "reason": "unknown source",
                            })),
                        }
                    }
                }
            }
            let mut imported = Vec::new();
            for source in requested {
                let mut run_options = options.clone();
                run_options.only = Some(source);
                run_options.activate = activate;
                let report = run(Some(&store), &run_options).map_err(|error| error.to_string())?;
                for entry in report.entries {
                    match entry.outcome {
                        Outcome::Added | Outcome::Updated => imported.push(serde_json::json!({
                            "provider": entry.provider,
                            "name": entry.name,
                            "updated": entry.outcome == Outcome::Updated,
                        })),
                        Outcome::Skipped => skipped.push(serde_json::json!({
                            "source": entry.source.id(),
                            "reason": entry.reason.unwrap_or_default(),
                        })),
                    }
                }
            }
            Ok::<_, String>(serde_json::json!({
                "imported": imported,
                "skipped": skipped,
            }))
        })
        .await
        .map_err(|error| error.to_string())?
    }
}

/// Runs the import. `store` is `None` only for a dry run in a home that has no database yet;
/// in that case every planned account is reported as a would-be addition.
pub fn run(store: Option<&Store>, options: &Options) -> Result<Report> {
    if !options.dry_run && store.is_none() {
        anyhow::bail!("import needs an open store unless it is a dry run");
    }
    let existing = match store {
        Some(store) => store.list_accounts().context("reading existing accounts")?,
        None => Vec::new(),
    };
    let sources = match options.only {
        Some(source) => vec![source],
        None => Source::ALL.to_vec(),
    };
    let mut report = Report::default();
    for source in sources {
        for planned in plan_source(source, options) {
            apply(store, options, &existing, planned, &mut report)?;
        }
    }
    Ok(report)
}

fn plan_source(source: Source, options: &Options) -> Vec<Planned> {
    match source {
        Source::Gsb => gsb::plan(options),
        Source::Freecode => freecode::plan(options),
        Source::Freepi => freepi::plan(options),
        Source::Commandcode => commandcode::plan(options),
        Source::Agy => agy::plan(options),
    }
}

fn apply(
    store: Option<&Store>,
    options: &Options,
    existing: &[AccountRow],
    planned: Planned,
    report: &mut Report,
) -> Result<()> {
    match planned {
        Planned::Skip {
            source,
            name,
            reason,
        } => {
            report.entries.push(Entry {
                source,
                provider: "-".into(),
                name,
                outcome: Outcome::Skipped,
                reason: Some(reason),
            });
        }
        Planned::Account(account) => {
            let outcome = classify(existing, &account.new);
            // A gsb row that already exists keeps whatever status it has; only a new row is
            // paused by the safety default below.
            let previous = existing.iter().find(|row| {
                row.provider == account.new.provider
                    && (row.name == account.new.name
                        || identity_matches(row, account.new.identity.as_deref()))
            });
            report.entries.push(Entry {
                source: account.source,
                provider: account.new.provider.clone(),
                name: account.new.name.clone(),
                outcome,
                reason: None,
            });
            if options.dry_run {
                return Ok(());
            }
            let Some(store) = store else {
                return Ok(());
            };
            let name = account.new.name.clone();
            let id = store
                .upsert_account(account.new)
                .with_context(|| format!("saving {name}"))?;
            let mut patch = AccountPatch::default();
            let mut has_flags = false;
            if account.disabled {
                patch.disabled = Some(true);
                has_flags = true;
            }
            // Re-import keeps an existing gsb account's status even though upsert_account
            // clears health failures; disabled/quarantined from gsb still apply below.
            if account.source == Source::Gsb
                && let Some(previous) = previous
                && !account.disabled
                && account.quarantine.is_none()
            {
                patch.status = Some((previous.status, previous.status_reason.clone()));
                has_flags = true;
            }
            if let Some(reason) = account.quarantine {
                patch.status = Some((AccountStatus::Quarantined, Some(reason)));
                has_flags = true;
            } else if account.source == Source::Gsb
                && outcome == Outcome::Added
                && !options.activate
                && !account.disabled
            {
                patch.status = Some((AccountStatus::Paused, Some(GSB_PAUSED_REASON.into())));
                has_flags = true;
            }
            if let Some(priority) = account.priority {
                patch.priority = Some(priority);
                has_flags = true;
            }
            if has_flags {
                store
                    .update_account(&id, patch)
                    .with_context(|| format!("applying flags to {name}"))?;
            }
        }
    }
    Ok(())
}

/// A re-import updates the row it created before. Matching by name covers rows the user
/// renamed in the dashboard only if the name still matches; identity (stored in `meta`)
/// catches the rest, including a second FreePi config for the same `user_id`.
fn classify(existing: &[AccountRow], new: &NewAccount) -> Outcome {
    let hit = existing.iter().any(|row| {
        row.provider == new.provider
            && (row.name == new.name || identity_matches(row, new.identity.as_deref()))
    });
    if hit {
        Outcome::Updated
    } else {
        Outcome::Added
    }
}

fn identity_matches(row: &AccountRow, identity: Option<&str>) -> bool {
    let Some(identity) = identity else {
        return false;
    };
    ["identity", "user_id", "email", "fingerprint"]
        .iter()
        .any(|key| row.meta.get(*key).and_then(|value| value.as_str()) == Some(identity))
}

/// The user's home, where the old bridges kept their state. Never `ONEBRIDGE_HOME`: that is
/// OneBridge's own folder. Shared by the CLI and the dashboard so the two cannot drift.
fn user_home(env: &BTreeMap<String, String>) -> PathBuf {
    env.get("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// The CLI entry point: resolves config, opens the store, prints the report.
pub fn run_cli(
    cli: &Cli,
    from: &str,
    dry_run: bool,
    path: Option<PathBuf>,
    activate: bool,
) -> Result<()> {
    let only = if from.eq_ignore_ascii_case("all") {
        None
    } else {
        Some(from.parse::<Source>().map_err(anyhow::Error::msg)?)
    };
    let config = Config::load(cli, None).context("import: config")?;
    let env = std::env::vars().collect::<BTreeMap<_, _>>();
    let options = Options {
        only,
        dry_run,
        activate,
        path,
        home: user_home(&env),
        env,
    };

    // A dry run in a home that has no database yet must not create one.
    let db = config.home.value.join("onebridge.db");
    let store = if dry_run && !db.exists() {
        None
    } else {
        Some(crate::serve::open_store(&config)?)
    };
    let report = run(store.as_ref(), &options)?;
    print!("{}", report.render(dry_run));
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use ob_core::AccountStatus;
    use ob_store::{MasterKey, MasterKeySource, Store};

    use super::*;

    struct Fixture {
        _dir: tempfile::TempDir,
        home: PathBuf,
        store: Store,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("home");
            std::fs::create_dir_all(&home).unwrap();
            let key =
                MasterKey::load_or_create(MasterKeySource::File(&dir.path().join("master.key")))
                    .unwrap();
            let store = Store::open(&dir.path().join("onebridge.db"), key).unwrap();
            Self {
                _dir: dir,
                home,
                store,
            }
        }

        fn options(&self, only: Option<Source>) -> Options {
            Options {
                only,
                dry_run: false,
                activate: false,
                path: None,
                home: self.home.clone(),
                env: BTreeMap::new(),
            }
        }

        fn write(&self, relative: &str, content: &str) -> PathBuf {
            write_file(&self.home, relative, content)
        }

        fn accounts(&self) -> Vec<ob_store::AccountRow> {
            self.store.list_accounts().unwrap()
        }
    }

    fn write_file(root: &Path, relative: &str, content: &str) -> PathBuf {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        path
    }

    fn jwt(claims: serde_json::Value) -> String {
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"none"}"#);
        let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
        format!("{header}.{payload}.signature")
    }

    fn name(row: &ob_store::AccountRow) -> &str {
        &row.name
    }

    #[test]
    fn gsb_accounts_and_web_credentials_become_gemini_rows() {
        let fixture = Fixture::new();
        fixture.write(
            ".gemini-stealth-bridge/accounts/alpha.json",
            r#"{
                "kind": "gsb-account",
                "name": "Alpha",
                "email": "alpha@example.com",
                "cookies": "SID=super-secret-alpha",
                "at": "at-value",
                "bl": "bl-value",
                "fSid": "fsid-value",
                "authUser": 2,
                "capturedAt": "2026-12-01T00:00:00Z",
                "accountGroup": "team",
                "proxyUrl": "socks5://127.0.0.1:1080"
            }"#,
        );
        fixture.write(
            ".gemini-stealth-bridge/accounts/older.json",
            r#"{
                "email": "alpha@example.com",
                "cookies": "SID=older-copy",
                "capturedAt": "2026-11-01T00:00:00Z"
            }"#,
        );
        fixture.write(
            ".gemini-stealth-bridge/web-credentials.json",
            r#"{
                "email": "default@example.com",
                "cookies": "SID=super-secret-default",
                "capturedAt": "2026-12-02T00:00:00Z"
            }"#,
        );

        let report = run(Some(&fixture.store), &fixture.options(Some(Source::Gsb))).unwrap();
        let rows = fixture.accounts();
        let names: Vec<&str> = rows.iter().map(name).collect();
        assert!(names.contains(&"alpha"));
        assert!(names.contains(&"default"));
        assert_eq!(names.len(), 2, "older duplicate is skipped, not added");
        assert_eq!(report.counts(), (2, 0, 1));

        let alpha = rows.iter().find(|row| row.name == "alpha").unwrap();
        assert_eq!(alpha.provider, "gemini");
        assert_eq!(alpha.label.as_deref(), Some("Alpha"));
        assert_eq!(alpha.group.as_deref(), Some("team"));
        assert_eq!(alpha.meta["email"], "alpha@example.com");
        assert_eq!(alpha.meta["auth_user"], 2);
        let secret = fixture
            .store
            .load_accounts()
            .unwrap()
            .into_iter()
            .find(|account| account.name == "alpha")
            .unwrap()
            .secret;
        assert!(secret.expose_str().unwrap().contains("super-secret-alpha"));
        // The Gemini provider parses this document as-is; the import must not rewrite it.
        let document: serde_json::Value = serde_json::from_slice(secret.expose()).unwrap();
        assert_eq!(document["at"], "at-value");
        assert_eq!(document["fSid"], "fsid-value");
        assert_eq!(document["email"], "alpha@example.com");
    }

    #[test]
    fn gsb_accounts_are_paused_until_the_bridge_is_stopped() {
        let fixture = Fixture::new();
        fixture.write(
            ".gemini-stealth-bridge/accounts/alpha.json",
            r#"{"email":"alpha@example.com","cookies":"SID=paused-cookie"}"#,
        );
        let options = fixture.options(Some(Source::Gsb));
        run(Some(&fixture.store), &options).unwrap();
        let row = fixture.accounts().pop().unwrap();
        assert_eq!(row.status, AccountStatus::Paused);
        assert_eq!(
            row.status_reason.as_deref(),
            Some("imported from gsb: resume after gemini-stealth-bridge is stopped")
        );

        // The owner resumes it, then re-imports: the current status stays.
        fixture
            .store
            .update_account(
                &row.id,
                ob_store::AccountPatch {
                    status: Some((AccountStatus::Active, None)),
                    ..Default::default()
                },
            )
            .unwrap();
        run(Some(&fixture.store), &options).unwrap();
        let row = fixture.accounts().pop().unwrap();
        assert_eq!(row.status, AccountStatus::Active);
        assert_eq!(row.status_reason, None);

        // --activate is for the cut-over: a fresh import lands active.
        let fixture = Fixture::new();
        fixture.write(
            ".gemini-stealth-bridge/accounts/alpha.json",
            r#"{"email":"alpha@example.com","cookies":"SID=active-cookie"}"#,
        );
        let mut options = fixture.options(Some(Source::Gsb));
        options.activate = true;
        run(Some(&fixture.store), &options).unwrap();
        assert_eq!(
            fixture.accounts().pop().unwrap().status,
            AccountStatus::Active
        );
    }

    #[test]
    fn gsb_keeps_disabled_and_quarantined_state() {
        let fixture = Fixture::new();
        fixture.write(
            ".gemini-stealth-bridge/accounts/blocked.json",
            r#"{
                "email": "blocked@example.com",
                "cookies": "SID=blocked-cookie",
                "disabled": true,
                "quarantined": true,
                "quarantineReason": "TOS_VIOLATION"
            }"#,
        );
        run(Some(&fixture.store), &fixture.options(Some(Source::Gsb))).unwrap();
        let row = fixture.accounts().pop().unwrap();
        assert!(row.disabled);
        assert_eq!(row.status, AccountStatus::Quarantined);
        assert_eq!(row.status_reason.as_deref(), Some("TOS_VIOLATION"));
    }

    #[test]
    fn re_import_updates_without_duplicating() {
        let fixture = Fixture::new();
        fixture.write(
            ".gemini-stealth-bridge/accounts/alpha.json",
            r#"{"email":"alpha@example.com","cookies":"SID=one"}"#,
        );
        fixture.write(
            ".gemini-stealth-bridge/web-credentials.json",
            r#"{"email":"default@example.com","cookies":"SID=two"}"#,
        );
        let options = fixture.options(Some(Source::Gsb));
        let first = run(Some(&fixture.store), &options).unwrap();
        assert_eq!(first.counts(), (2, 0, 0));
        let second = run(Some(&fixture.store), &options).unwrap();
        assert_eq!(second.counts(), (0, 2, 0));
        assert_eq!(fixture.accounts().len(), 2);
    }

    #[test]
    fn other_sources_still_import_active() {
        let fixture = Fixture::new();
        fixture.write(
            ".commandcode/auth.json",
            r#"{"api_key":"user_test","models":["cmd-model"]}"#,
        );
        let mut options = fixture.options(Some(Source::Commandcode));
        options.activate = false;
        run(Some(&fixture.store), &options).unwrap();
        assert_eq!(
            fixture.accounts().pop().unwrap().status,
            AccountStatus::Active
        );
    }

    #[test]
    fn dry_run_writes_nothing() {
        let fixture = Fixture::new();
        fixture.write(
            ".gemini-stealth-bridge/accounts/alpha.json",
            r#"{"email":"alpha@example.com","cookies":"SID=dry-secret"}"#,
        );
        let mut options = fixture.options(Some(Source::Gsb));
        options.dry_run = true;
        let report = run(Some(&fixture.store), &options).unwrap();
        assert!(fixture.accounts().is_empty());
        assert_eq!(report.counts(), (1, 0, 0));
        let text = report.render(true);
        assert!(text.contains("would add"));
        assert!(text.contains("nothing written"));
    }

    #[test]
    fn dry_run_without_a_store_still_reports() {
        let fixture = Fixture::new();
        fixture.write(
            ".gemini-stealth-bridge/accounts/alpha.json",
            r#"{"email":"alpha@example.com","cookies":"SID=x"}"#,
        );
        let mut options = fixture.options(Some(Source::Gsb));
        options.dry_run = true;
        let report = run(None, &options).unwrap();
        assert_eq!(report.counts(), (1, 0, 0));
    }

    #[test]
    fn secrets_never_reach_the_report() {
        let fixture = Fixture::new();
        fixture.write(
            ".gemini-stealth-bridge/accounts/alpha.json",
            r#"{"email":"alpha@example.com","cookies":"SID=COOKIE_MARKER_7731"}"#,
        );
        let token = jwt(serde_json::json!({"sub":"user_marker_9911"}));
        fixture.write(
            ".free-pi/agent/credentials.json",
            &format!(r#"{{"token":"{token}","issuer":"freepi"}}"#),
        );
        let report = run(Some(&fixture.store), &fixture.options(None)).unwrap();
        let text = report.render(false);
        assert!(!text.contains("COOKIE_MARKER_7731"));
        assert!(!text.contains(&token));
    }

    #[test]
    fn freepi_configs_dedupe_on_user_id() {
        let fixture = Fixture::new();
        let first = jwt(serde_json::json!({"sub":"user_1","exp":1767225600}));
        let second = jwt(serde_json::json!({"sub":"user_2","exp":1767225600}));
        fixture.write(
            ".freepi-bridge/config.env",
            &format!("# old unit\nFREEPI_TOKEN={first}\n"),
        );
        fixture.write(
            ".freepi-bridge/config2.env",
            &format!("FREEPI_TOKEN={first}\n"),
        );
        fixture.write(
            ".free-pi/agent/credentials.json",
            &format!(r#"{{"token":"{second}","issuer":"https://api.freepi.ai"}}"#),
        );

        let report = run(Some(&fixture.store), &fixture.options(Some(Source::Freepi))).unwrap();
        let mut rows = fixture.accounts();
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(rows.len(), 2, "same user_id in two configs is one account");
        assert_eq!(rows[0].name, "config");
        assert_eq!(rows[0].meta["user_id"], "user_1");
        assert_eq!(rows[1].name, "default");
        assert_eq!(rows[1].meta["user_id"], "user_2");
        assert_eq!(report.counts(), (2, 0, 1));
        let secrets: Vec<String> = fixture
            .store
            .load_accounts()
            .unwrap()
            .into_iter()
            .filter_map(|account| account.secret.expose_str().map(str::to_string))
            .collect();
        assert!(secrets.contains(&first));
    }

    #[test]
    fn freecode_credentials_and_installation_are_imported() {
        let fixture = Fixture::new();
        fixture.write(
            ".freecode-bridge/credentials.json",
            r#"{
                "clientID": "freecode-cli",
                "dpopPrivJWK": "{\"kty\":\"EC\",\"crv\":\"P-256\"}",
                "accessToken": "access",
                "refreshToken": "refresh-marker",
                "expiresAt": "2027-01-01T00:00:00Z"
            }"#,
        );
        let installation = format!("h1_{}", "a".repeat(64));
        fixture.write(
            ".freecode-bridge/installation.json",
            &format!(r#"{{"id":"{installation}"}}"#),
        );

        run(
            Some(&fixture.store),
            &fixture.options(Some(Source::Freecode)),
        )
        .unwrap();
        let accounts = fixture.store.load_accounts().unwrap();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].provider, "freecode");
        assert_eq!(accounts[0].name, "default");
        let credential = ob_freecode::FreecodeCredential::parse(&accounts[0].secret).unwrap();
        assert_eq!(credential.refresh_token, "refresh-marker");
        let row = fixture.accounts().pop().unwrap();
        assert_eq!(row.meta["installation"], installation);
    }

    #[test]
    fn commandcode_imports_auth_and_cpa_files_once() {
        let fixture = Fixture::new();
        let key = "user_key_ONE";
        fixture.write(
            ".commandcode/auth.json",
            &format!(r#"{{"COMMANDCODE_API_KEY":"{key}"}}"#),
        );
        fixture.write(
            ".cli-proxy-api/commandcode-bridge-0123456789ab.json",
            &format!(r#"{{"type":"commandcode-bridge","api_key":"{key}"}}"#),
        );
        fixture.write(
            ".cli-proxy-api/commandcode-bridge-aaaaaaaaaaaa.json",
            r#"{"type":"commandcode-bridge","api_key":"user_key_TWO","label":"Second","plan":"pro"}"#,
        );
        fixture.write(
            ".cli-proxy-api/commandcode-bridge-bbbbbbbbbbbb.json",
            r#"{"type":"commandcode-bridge","api_key":"not-a-commandcode-key"}"#,
        );

        let report = run(
            Some(&fixture.store),
            &fixture.options(Some(Source::Commandcode)),
        )
        .unwrap();
        let mut rows = fixture.accounts();
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(rows.len(), 2, "the same key in two files is one account");
        assert_eq!(rows[0].name, "commandcode-bridge-aaaaaaaaaaaa");
        assert_eq!(rows[0].plan.as_deref(), Some("pro"));
        assert_eq!(rows[0].priority, 5);
        assert_eq!(rows[1].name, "default");
        assert_eq!(report.counts(), (2, 0, 2));

        let account = fixture
            .store
            .load_accounts()
            .unwrap()
            .into_iter()
            .find(|account| account.name == "default")
            .unwrap();
        let credential =
            ob_commandcode::Credential::parse(account.secret.expose(), None, 0, None).unwrap();
        assert_eq!(credential.api_key(), key.as_bytes());
    }

    #[test]
    fn commandcode_import_keeps_the_old_bridge_credential_format() {
        let fixture = Fixture::new();
        // The exact document `CommandCode-Bridge` stores for an account
        // (`credentialAuthData`: normalized credential + derived priority).
        fixture.write(
            ".cli-proxy-api/commandcode-bridge-0123456789ab.json",
            r#"{"type":"commandcode-bridge","api_key":"user_old_bridge_key","label":"Go plan","plan":"go","priority_override":8,"priority":8,"models":[{"name":"deepseek/deepseek-v4-pro","alias":"cc-pro"},{"name":"claude-sonnet-5"}]}"#,
        );
        // `normalizeCredential` lowercases and trims `type`, so a hand-written file with
        // another case is still a Command Code credential.
        fixture.write(
            ".cli-proxy-api/commandcode-bridge-bbbbbbbbbbbb.json",
            r#"{"type":" CommandCode-Bridge ","api_key":"user_case_key","plan":"pro"}"#,
        );

        run(
            Some(&fixture.store),
            &fixture.options(Some(Source::Commandcode)),
        )
        .unwrap();
        let mut rows = fixture.accounts();
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(rows.len(), 2, "{rows:?}");
        let old = &rows[0];
        assert_eq!(old.plan.as_deref(), Some("go"));
        assert_eq!(old.priority, 8, "priority_override is the stored priority");
        assert_eq!(old.label.as_deref(), Some("Go plan"));
        let account = fixture.store.load_account(&old.id).unwrap();
        let credential =
            ob_commandcode::Credential::parse(account.secret.expose(), None, 0, None).unwrap();
        assert_eq!(credential.api_key(), b"user_old_bridge_key");
        assert_eq!(
            credential.resolve_model("cc-pro").as_deref(),
            Some("deepseek/deepseek-v4-pro")
        );
        assert_eq!(
            credential.resolve_model("claude-sonnet-5").as_deref(),
            Some("claude-sonnet-5")
        );
        assert_eq!(rows[1].plan.as_deref(), Some("pro"));
        assert_eq!(rows[1].priority, 5);
    }

    #[test]
    fn commandcode_import_keeps_legacy_priority_without_plan_or_override() {
        let fixture = Fixture::new();
        // Legacy CPA file with `priority` (1-10), no `plan`, and no `priority_override`.
        fixture.write(
            ".cli-proxy-api/commandcode-bridge-111111111111.json",
            r#"{"type":"commandcode-bridge","api_key":"user_legacy_prio","priority":9}"#,
        );
        // When `plan` is present without `priority_override`, `priority` is only the old
        // bridge's derived value and must NOT become an override.
        fixture.write(
            ".cli-proxy-api/commandcode-bridge-222222222222.json",
            r#"{"type":"commandcode-bridge","api_key":"user_plan_derived","plan":"pro","priority":9}"#,
        );
        // Legacy `priority: 0` means unset, not an override.
        fixture.write(
            ".cli-proxy-api/commandcode-bridge-333333333333.json",
            r#"{"type":"commandcode-bridge","api_key":"user_zero_prio","priority":0}"#,
        );

        run(
            Some(&fixture.store),
            &fixture.options(Some(Source::Commandcode)),
        )
        .unwrap();
        let mut rows = fixture.accounts();
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(rows.len(), 3, "{rows:?}");

        assert_eq!(rows[0].plan, None);
        assert_eq!(rows[0].priority, 9, "legacy priority becomes the override");
        let legacy_account = fixture.store.load_account(&rows[0].id).unwrap();
        let legacy_cred =
            ob_commandcode::Credential::parse(legacy_account.secret.expose(), None, 0, None)
                .unwrap();
        assert_eq!(legacy_cred.priority, 9);
        assert_eq!(legacy_cred.priority_override, Some(9));

        assert_eq!(rows[1].plan.as_deref(), Some("pro"));
        assert_eq!(rows[1].priority, 5, "plan preset beats legacy priority");
        let plan_account = fixture.store.load_account(&rows[1].id).unwrap();
        let plan_cred =
            ob_commandcode::Credential::parse(plan_account.secret.expose(), None, 0, None).unwrap();
        assert_eq!(plan_cred.priority, 5);
        assert_eq!(plan_cred.priority_override, None);

        assert_eq!(rows[2].plan, None);
        assert_eq!(rows[2].priority, 0);
        let zero_account = fixture.store.load_account(&rows[2].id).unwrap();
        let zero_cred =
            ob_commandcode::Credential::parse(zero_account.secret.expose(), None, 0, None).unwrap();
        assert_eq!(zero_cred.priority_override, None);
    }

    #[test]
    fn agy_profiles_become_secretless_linked_accounts() {
        let fixture = Fixture::new();
        fixture.write(
            ".agy-profiler/profiles.json",
            r#"{
                "version": 1,
                "active": "one@example.com",
                "profiles": [
                    {
                        "email": "one@example.com",
                        "label": "Backup",
                        "fingerprint": "0123456789abcdef",
                        "addedAt": "2026-12-01T00:00:00Z",
                        "lastUsed": "2026-12-05T00:00:00Z"
                    },
                    {
                        "email": "two@example.com",
                        "disabled": true,
                        "fingerprint": "fedcba9876543210",
                        "addedAt": "2026-12-02T00:00:00Z"
                    }
                ]
            }"#,
        );
        run(Some(&fixture.store), &fixture.options(Some(Source::Agy))).unwrap();
        let rows = fixture.accounts();
        assert_eq!(rows.len(), 2);
        for row in &rows {
            assert_eq!(row.provider, "agy");
            assert_eq!(row.meta["linked_to_agy"], true);
        }
        let enabled = fixture.store.load_accounts().unwrap();
        assert_eq!(enabled.len(), 1);
        assert!(enabled[0].secret.expose().is_empty());
        let disabled = rows
            .iter()
            .find(|row| row.name == "two@example.com")
            .unwrap();
        assert!(disabled.disabled);
        let active = rows
            .iter()
            .find(|row| row.name == "one@example.com")
            .unwrap();
        assert_eq!(active.label.as_deref(), Some("Backup"));
        assert_eq!(active.meta["active"], true);
    }

    #[test]
    fn from_selection_reads_only_the_named_source() {
        let fixture = Fixture::new();
        fixture.write(
            ".gemini-stealth-bridge/accounts/alpha.json",
            r#"{"email":"alpha@example.com","cookies":"SID=one"}"#,
        );
        fixture.write(
            ".freecode-bridge/credentials.json",
            r#"{"dpopPrivJWK":"jwk","refreshToken":"refresh"}"#,
        );
        run(
            Some(&fixture.store),
            &fixture.options(Some(Source::Freecode)),
        )
        .unwrap();
        let rows = fixture.accounts();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].provider, "freecode");
    }

    #[test]
    fn a_missing_source_is_reported_not_an_error() {
        let fixture = Fixture::new();
        let report = run(Some(&fixture.store), &fixture.options(Some(Source::Agy))).unwrap();
        assert_eq!(report.counts(), (0, 0, 1));
        assert!(report.render(false).contains("no agy profiles"));
    }

    #[test]
    fn old_files_are_never_changed() {
        let fixture = Fixture::new();
        let path = fixture.write(
            ".gemini-stealth-bridge/accounts/alpha.json",
            r#"{"email":"alpha@example.com","cookies":"SID=one"}"#,
        );
        let before = std::fs::read(&path).unwrap();
        run(Some(&fixture.store), &fixture.options(Some(Source::Gsb))).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(path.exists());
    }

    #[test]
    fn path_overrides_the_single_source_root() {
        let fixture = Fixture::new();
        let root = fixture.home.join("copied-state");
        write_file(
            &root,
            "accounts/alpha.json",
            r#"{"email":"alpha@example.com","cookies":"SID=one"}"#,
        );
        let mut options = fixture.options(Some(Source::Gsb));
        options.path = Some(root);
        run(Some(&fixture.store), &options).unwrap();
        assert_eq!(fixture.accounts().len(), 1);
    }
}

#[cfg(test)]
mod http_tests {
    use super::*;
    use ob_server::surface::ImportRunner;
    use std::collections::BTreeMap;

    fn options(home: &std::path::Path) -> Options {
        Options {
            only: None,
            dry_run: false,
            activate: false,
            path: None,
            home: home.to_path_buf(),
            env: BTreeMap::new(),
        }
    }

    fn store(dir: &std::path::Path) -> Store {
        let key = ob_store::MasterKey::load_or_create(ob_store::MasterKeySource::File(
            &dir.join("master.key"),
        ))
        .expect("master key");
        Store::open(&dir.join("onebridge.db"), key).expect("store")
    }

    #[test]
    fn survey_reads_a_temp_home_and_never_the_owner_files() {
        let home = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(home.path().join(".commandcode")).expect("dir");
        std::fs::write(
            home.path().join(".commandcode/auth.json"),
            r#"{"api_key":"user_test","models":["cmd-model"]}"#,
        )
        .expect("auth");
        let surveys = survey(&options(home.path()));
        let commandcode = surveys
            .iter()
            .find(|source| source.id == "commandcode")
            .expect("commandcode survey");
        assert!(commandcode.found);
        assert_eq!(commandcode.accounts, 1);
        assert!(
            commandcode.path.ends_with(".commandcode/auth.json"),
            "{:?}",
            commandcode.path
        );
        let gsb = surveys
            .iter()
            .find(|source| source.id == "gsb")
            .expect("gsb survey");
        assert!(!gsb.found);
    }

    fn user_env(home: &std::path::Path) -> BTreeMap<String, String> {
        BTreeMap::from([("HOME".to_string(), home.display().to_string())])
    }

    #[tokio::test]
    async fn dashboard_sources_read_the_user_home_not_the_onebridge_home() {
        use ob_server::surface::ImportRunner as _;
        let user = tempfile::tempdir().expect("user home");
        let onebridge = tempfile::tempdir().expect("onebridge home");
        std::fs::create_dir_all(user.path().join(".commandcode")).expect("dir");
        std::fs::write(
            user.path().join(".commandcode/auth.json"),
            r#"{"api_key":"user_test","models":["cmd-model"]}"#,
        )
        .expect("auth");
        let mut env = user_env(user.path());
        env.insert(
            "ONEBRIDGE_HOME".to_string(),
            onebridge.path().display().to_string(),
        );

        let response = HttpImporter::for_user(store(onebridge.path()), env)
            .sources()
            .await
            .expect("sources");
        let commandcode = response["sources"]
            .as_array()
            .and_then(|list| list.iter().find(|source| source["id"] == "commandcode"))
            .unwrap_or_else(|| panic!("no commandcode in {response}"));
        assert_eq!(
            commandcode["path"],
            user.path()
                .join(".commandcode/auth.json")
                .display()
                .to_string(),
            "{response}"
        );
        assert_eq!(commandcode["found"], true, "{response}");
    }

    #[tokio::test]
    async fn http_import_reuses_the_cli_path_and_updates_instead_of_duplicating() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = tempfile::tempdir().expect("home");
        std::fs::create_dir_all(home.path().join(".commandcode")).expect("dir");
        std::fs::write(
            home.path().join(".commandcode/auth.json"),
            r#"{"api_key":"user_test","models":["cmd-model"]}"#,
        )
        .expect("auth");
        let importer = HttpImporter::for_user(store(dir.path()), user_env(home.path()));

        let first = importer
            .run(Some(vec!["commandcode".to_string()]), false)
            .await
            .expect("first import");
        assert_eq!(first["imported"][0]["provider"], "commandcode", "{first}");
        assert_eq!(first["imported"][0]["updated"], false, "{first}");

        let second = importer
            .run(Some(vec!["commandcode".to_string()]), false)
            .await
            .expect("second import");
        assert_eq!(second["imported"][0]["updated"], true, "{second}");

        let unknown = importer
            .run(Some(vec!["nope".to_string()]), false)
            .await
            .expect("unknown source");
        assert_eq!(
            unknown["skipped"][0]["reason"], "unknown source",
            "{unknown}"
        );
    }
}
