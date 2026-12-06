#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::rc::Rc;

use ob_agy::Live;
use ob_agy::backend::{Backend, Captured};
use ob_agy::browser::GuestBrowser;
use ob_agy::clock::Clock;
use ob_agy::commands::{Paths, Runtime, RuntimeOptions};
use ob_agy::keyring::MemoryKeyring;
use ob_agy::render::Style;
use ob_agy::usage::Snapshot;
use ob_agy::vault::{ProfileMeta, Vault, VaultIndex, fingerprint, upsert};

pub struct FakeBackend {
    pub running: Cell<bool>,
    pub updating: Cell<bool>,
    pub usage: RefCell<BTreeMap<String, std::result::Result<Snapshot, String>>>,
    pub usage_calls: RefCell<Vec<String>>,
    pub launch_calls: RefCell<Vec<Vec<String>>>,
    pub launch_code: Cell<i32>,
    pub launch_hook: RefCell<Option<Box<dyn Fn()>>>,
    pub ps: RefCell<String>,
    pub path: RefCell<Option<PathBuf>>,
    pub version: RefCell<Option<String>>,
    pub models_output: RefCell<String>,
    pub update_output: RefCell<String>,
    pub update_code: Cell<i32>,
}

impl Default for FakeBackend {
    fn default() -> Self {
        Self {
            running: Cell::new(false),
            updating: Cell::new(false),
            usage: RefCell::new(BTreeMap::new()),
            usage_calls: RefCell::new(Vec::new()),
            launch_calls: RefCell::new(Vec::new()),
            launch_code: Cell::new(0),
            launch_hook: RefCell::new(None),
            ps: RefCell::new(String::new()),
            path: RefCell::new(Some(PathBuf::from("/usr/local/bin/agy"))),
            version: RefCell::new(Some("1.1.11".into())),
            models_output: RefCell::new(String::new()),
            update_output: RefCell::new(String::new()),
            update_code: Cell::new(0),
        }
    }
}

impl Backend for FakeBackend {
    fn fetch_usage(&self, email: &str, _now_ms: i64) -> std::result::Result<Snapshot, String> {
        self.usage_calls.borrow_mut().push(email.to_string());
        self.usage
            .borrow()
            .get(email)
            .cloned()
            .unwrap_or_else(|| Err(format!("no fake usage for {email}")))
    }

    fn run_captured(
        &self,
        args: &[String],
        _timeout: std::time::Duration,
    ) -> std::result::Result<Captured, String> {
        match args {
            [first] if first == "models" => Ok(Captured {
                code: 0,
                output: self.models_output.borrow().clone(),
            }),
            [first] if first == "update" => Ok(Captured {
                code: self.update_code.get(),
                output: self.update_output.borrow().clone(),
            }),
            [first] if first == "--version" => Ok(Captured {
                code: 0,
                output: self.version.borrow().clone().unwrap_or_default(),
            }),
            _ => Ok(Captured {
                code: 0,
                output: String::new(),
            }),
        }
    }

    fn launch(
        &self,
        args: &[String],
        _env: Option<&BTreeMap<String, String>>,
    ) -> std::result::Result<i32, String> {
        self.launch_calls.borrow_mut().push(args.to_vec());
        if let Some(hook) = self.launch_hook.borrow().as_ref() {
            hook();
        }
        Ok(self.launch_code.get())
    }

    fn ps_output(&self) -> std::result::Result<String, String> {
        let mut lines = Vec::new();
        if self.running.get() {
            lines.push("agy".to_string());
        }
        if self.updating.get() {
            lines.push("agy --bg-updater".to_string());
        }
        let extra = self.ps.borrow().clone();
        if !extra.is_empty() {
            lines.push(extra);
        }
        Ok(lines.join("\n"))
    }

    fn agy_path(&self) -> Option<PathBuf> {
        self.path.borrow().clone()
    }

    fn agy_version(&self) -> Option<String> {
        self.version.borrow().clone()
    }
}

pub struct NoBrowser;

impl GuestBrowser for NoBrowser {
    fn guest_path(&self, _base_path: &str) -> Option<String> {
        None
    }
}

pub struct FixedClock {
    pub ms: Cell<i64>,
}

impl FixedClock {
    pub fn new(ms: i64) -> Self {
        Self { ms: Cell::new(ms) }
    }
}

impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.ms.get()
    }
}

pub struct Harness {
    pub tmp: tempfile::TempDir,
    pub home: PathBuf,
    pub vault_dir: PathBuf,
    pub onebridge_home: PathBuf,
    pub keyring: Rc<MemoryKeyring>,
    pub backend: Rc<FakeBackend>,
    pub clock: Rc<FixedClock>,
    pub force_file: bool,
}

#[derive(Debug)]
pub struct Outcome {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Harness {
    pub fn new() -> Self {
        Self::with_keyring(MemoryKeyring::failing())
    }

    pub fn with_keyring(keyring: MemoryKeyring) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).expect("home");
        let vault_dir = tmp.path().join("vault");
        let onebridge_home = tmp.path().join("onebridge");
        Self {
            tmp,
            home,
            vault_dir,
            onebridge_home,
            keyring: Rc::new(keyring),
            backend: Rc::new(FakeBackend::default()),
            clock: Rc::new(FixedClock::new(1_765_000_000_000)),
            force_file: true,
        }
    }

    pub fn blob(email: &str) -> String {
        format!(r#"{{"extra":1,"token":{{"access_token":"old","refresh_token":"{email}"}}}}"#)
    }

    pub fn live(&self) -> Live {
        Live::new(self.home.join("antigravity-oauth-token"), self.force_file)
    }

    pub fn vault(&self) -> Vault<'_> {
        Vault::new(self.vault_dir.clone(), &*self.keyring)
    }

    pub fn write_live_raw(&self, raw: &str) {
        self.live()
            .write_raw(&*self.keyring, raw)
            .expect("write live credential");
    }

    pub fn write_live(&self, email: &str) {
        self.write_live_raw(&Self::blob(email));
    }

    pub fn live_raw(&self) -> Option<String> {
        self.live().read_raw(&*self.keyring)
    }

    pub fn seed_profile(&self, email: &str, label: Option<&str>, disabled: bool) {
        let vault = self.vault();
        let mut index = vault.load_index().expect("load index");
        let existing = index.find(email).cloned();
        let meta = ProfileMeta {
            email: email.to_string(),
            label: label.map(str::to_string),
            disabled: disabled.then_some(true),
            fingerprint: fingerprint(email),
            added_at: existing.map_or_else(String::new, |profile| profile.added_at),
            last_used: None,
        };
        index = upsert(&index, meta);
        vault.save_index(&index).expect("save index");
        vault
            .set_secret(email, &Self::blob(email))
            .expect("store secret");
    }

    pub fn seed_three(&self) -> [String; 3] {
        let emails = [
            "a@example.com".to_string(),
            "b@example.com".to_string(),
            "c@example.com".to_string(),
        ];
        for email in &emails {
            self.seed_profile(email, None, false);
        }
        self.write_live(&emails[0]);
        emails
    }

    pub fn set_index(&self, index: &VaultIndex) {
        self.vault().save_index(index).expect("save index");
    }

    pub fn quota(&self, email: &str, fraction: f64) {
        self.backend
            .usage
            .borrow_mut()
            .insert(email.to_string(), Ok(quota(email, fraction)));
    }

    pub fn usage_error(&self, email: &str, message: &str) {
        self.backend
            .usage
            .borrow_mut()
            .insert(email.to_string(), Err(message.to_string()));
    }

    pub fn set_launch_live(&self, raw: &str) {
        let path = self.live().token_path().to_path_buf();
        let payload = raw.to_string();
        *self.backend.launch_hook.borrow_mut() = Some(Box::new(move || {
            std::fs::write(&path, &payload).expect("launch hook write");
        }));
    }

    pub fn active(&self) -> Option<String> {
        let index = self.vault().load_index().expect("index");
        ob_agy::vault::active_email(&self.live(), &*self.keyring, &index)
    }

    pub fn secret(&self, account: &str) -> Option<String> {
        self.vault().get_secret(account)
    }

    pub fn run(&self, args: &[&str]) -> std::result::Result<Outcome, String> {
        let argv: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
        let mut out: Vec<u8> = Vec::new();
        let mut err: Vec<u8> = Vec::new();
        let mut stdin = Cursor::new(Vec::<u8>::new());
        let paths = Paths::new(
            self.vault_dir.clone(),
            Some(&self.home),
            &self.home,
            self.onebridge_home.clone(),
        );
        let options = RuntimeOptions {
            version: "1.2.3".to_string(),
            stdin_tty: false,
            style: Style::plain(),
            force_file_storage: self.force_file,
            base_path: "/usr/bin".to_string(),
        };
        let result = {
            let mut runtime = Runtime::new(
                paths,
                &*self.keyring,
                &*self.backend,
                &NoBrowser,
                &*self.clock,
                &mut out,
                &mut err,
                &mut stdin,
                options,
            );
            ob_agy::commands::run_with(&mut runtime, &argv)
        };
        let stdout = String::from_utf8_lossy(&out).into_owned();
        let stderr = String::from_utf8_lossy(&err).into_owned();
        match result {
            Ok(code) => Ok(Outcome {
                code,
                stdout,
                stderr,
            }),
            Err(error) => Err(error.message().to_string()),
        }
    }

    pub fn run_ok(&self, args: &[&str]) -> Outcome {
        self.run(args).expect("command succeeds")
    }

    pub fn run_err(&self, args: &[&str]) -> String {
        self.run(args).expect_err("command fails")
    }

    pub fn usage_calls(&self) -> Vec<String> {
        self.backend.usage_calls.borrow().clone()
    }
}

pub fn quota(email: &str, fraction: f64) -> Snapshot {
    Snapshot {
        email: email.to_string(),
        models: Vec::new(),
        quota_groups: Some(vec![ob_agy::QuotaGroup {
            display_name: "Quota".to_string(),
            description: None,
            buckets: vec![ob_agy::QuotaBucket {
                bucket_id: "weekly".to_string(),
                display_name: "Weekly".to_string(),
                window: Some("weekly".to_string()),
                remaining_fraction: Some(fraction),
                reset_time: None,
                time_until_reset_ms: None,
                description: None,
                disabled: false,
            }],
        }]),
        ..Snapshot::default()
    }
}

pub fn json(outcome: &Outcome) -> serde_json::Value {
    serde_json::from_str(outcome.stdout.trim()).expect("valid json")
}
