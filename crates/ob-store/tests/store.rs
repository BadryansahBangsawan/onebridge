//! Public-interface tests for `ob-store`. No test touches the real home dir or Keychain.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ob_core::{AccountStatus, Event, Level, Secret};
use ob_store::{
    AccountPatch, MasterKey, MasterKeySource, MergeProviders, NewAccount, NewProviderInstance,
    RequestFilter, RequestLog, Scope, Store, StoreError,
};
use serde_json::json;

#[test]
fn notification_claim_allows_one_send_per_hour_per_key() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = open_store(dir.path());
    let now = now_ms();
    assert!(
        store
            .notification_claim("acct:cooldown24h:x", now)
            .expect("claim")
    );
    assert!(
        !store
            .notification_claim("acct:cooldown24h:x", now + 1_000)
            .expect("claim"),
        "a second event inside the window must not send"
    );
    assert!(
        store
            .notification_claim("acct:tos_ban:x", now)
            .expect("claim")
    );
    assert!(
        store
            .notification_claim("acct:cooldown24h:x", now + 60 * 60 * 1_000 + 1)
            .expect("claim"),
        "the next hour may send again"
    );
}

fn master_key(dir: &Path) -> MasterKey {
    MasterKey::load_or_create(MasterKeySource::File(&dir.join("master.key"))).expect("master key")
}

fn open_store(dir: &Path) -> (Store, PathBuf) {
    let db = dir.join("onebridge.db");
    let store = Store::open(&db, master_key(dir)).expect("open store");
    (store, db)
}

fn secret(text: &str) -> Secret {
    Secret::new(text.as_bytes().to_vec())
}

fn account(
    provider: &str,
    name: &str,
    identity: Option<&str>,
    secret_text: &str,
    meta: serde_json::Value,
) -> NewAccount {
    NewAccount {
        provider: provider.into(),
        name: name.into(),
        identity: identity.map(Into::into),
        label: None,
        group: None,
        plan: None,
        proxy_url: None,
        secret: secret(secret_text),
        meta,
    }
}

/// The writer processes messages in order, so a completed write means every log row sent before
/// it is already committed.
fn flush(store: &Store) {
    store
        .set_setting("test_flush", &serde_json::json!(1))
        .expect("flush");
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

const DAY_MS: i64 = 86_400_000;

/// `usage_daily` rows for the UTC day holding `ts_ms`: (requests, tokens_in, row count).
fn usage_for_day(db: &Path, ts_ms: i64) -> (i64, i64, i64) {
    let conn = rusqlite::Connection::open(db).expect("open db");
    conn.query_row(
        "SELECT COALESCE(SUM(requests), 0), COALESCE(SUM(tokens_in), 0), COUNT(*)
         FROM usage_daily WHERE day = date(?1 / 1000, 'unixepoch')",
        [ts_ms],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .expect("usage day")
}

fn request(id: &str, ts_ms: i64, tokens_in: u64) -> RequestLog {
    RequestLog {
        id: id.into(),
        ts_ms,
        provider: Some("gemini".into()),
        model: "pro".into(),
        status: 200,
        duration_ms: 12,
        tokens_in,
        ..RequestLog::default()
    }
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).expect("metadata").permissions().mode() & 0o777
}

fn assert_mode(path: &Path, expected: u32) {
    assert_eq!(mode(path), expected, "{} mode", path.display());
}

fn db_bytes(db: &Path) -> Vec<u8> {
    let mut bytes = fs::read(db).unwrap_or_default();
    for suffix in ["-wal", "-shm"] {
        let mut sidecar = db.as_os_str().to_os_string();
        sidecar.push(suffix);
        bytes.extend(fs::read(PathBuf::from(sidecar)).unwrap_or_default());
    }
    bytes
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[test]
fn migrations_apply_once_and_file_modes_are_0600() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, db) = open_store(dir.path());
    assert_mode(&db, 0o600);
    flush(&store);
    let wal = PathBuf::from(format!("{}-wal", db.display()));
    let shm = PathBuf::from(format!("{}-shm", db.display()));
    assert!(wal.exists(), "-wal exists while the store is open");
    assert!(shm.exists(), "-shm exists while the store is open");
    assert_mode(&wal, 0o600);
    assert_mode(&shm, 0o600);
    store.close().expect("close");

    let count = |path: &Path| -> i64 {
        let conn = rusqlite::Connection::open(path).expect("open db");
        conn.query_row("SELECT COUNT(*) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .expect("count")
    };
    assert_eq!(count(&db), 14);

    let (store, _) = open_store(dir.path());
    store.close().expect("close");
    assert_eq!(count(&db), 14, "reopen must not re-apply migrations");
}

#[test]
fn master_key_file_rules() {
    let dir = tempfile::tempdir().expect("tempdir");
    let key_path = dir.path().join("master.key");
    let key = MasterKey::load_or_create(MasterKeySource::File(&key_path)).expect("create key");
    assert_mode(&key_path, 0o600);
    assert_eq!(fs::metadata(&key_path).expect("metadata").len(), 32);

    let exported = dir.path().join("exported.key");
    key.export(&exported).expect("export");
    assert_mode(&exported, 0o600);
    assert_eq!(fs::metadata(&exported).expect("metadata").len(), 32);
    assert!(
        key.export(&exported).is_err(),
        "export must refuse to overwrite"
    );

    fs::set_permissions(&key_path, fs::Permissions::from_mode(0o644)).expect("chmod");
    assert!(
        MasterKey::load_or_create(MasterKeySource::File(&key_path)).is_err(),
        "wide permissions must be refused"
    );

    let short = dir.path().join("short.key");
    fs::write(&short, [0u8; 16]).expect("write");
    fs::set_permissions(&short, fs::Permissions::from_mode(0o600)).expect("chmod");
    assert!(
        MasterKey::load_or_create(MasterKeySource::File(&short)).is_err(),
        "wrong length must be refused"
    );
}

#[test]
fn secrets_round_trip_and_never_reach_disk_in_plaintext() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, db) = open_store(dir.path());
    let plaintext = "cookie-SECRET-9f2a-sealed";
    let id = store
        .upsert_account(account(
            "gemini",
            "default",
            Some("me@example.com"),
            plaintext,
            serde_json::json!({"email": "me@example.com"}),
        ))
        .expect("upsert");
    let loaded = store.load_accounts().expect("load");
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].id, id);
    assert_eq!(loaded[0].secret.expose_str(), Some(plaintext));
    assert_eq!(store.list_accounts().expect("list")[0].secret_last4, "aled");
    flush(&store);
    assert!(
        !contains(&db_bytes(&db), plaintext.as_bytes()),
        "plaintext found on disk while open"
    );
    store.close().expect("close");
    assert!(
        !contains(&db_bytes(&db), plaintext.as_bytes()),
        "plaintext found on disk after close"
    );

    let (store, _) = open_store(dir.path());
    let loaded = store.load_accounts().expect("reload");
    assert_eq!(loaded[0].secret.expose_str(), Some(plaintext));
}

#[test]
fn dedupes_by_identity_then_by_name() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = open_store(dir.path());
    let first = store
        .upsert_account(account(
            "gemini",
            "default",
            Some("me@example.com"),
            "old",
            serde_json::json!({"email": "me@example.com"}),
        ))
        .expect("first");
    let second = store
        .upsert_account(account(
            "gemini",
            "renamed",
            Some("me@example.com"),
            "new",
            serde_json::json!({"email": "me@example.com", "project": "p1"}),
        ))
        .expect("second");
    assert_eq!(first, second, "same identity must reuse the row");

    let rows = store.list_accounts().expect("list");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, "default", "re-login must not rename the row");
    assert_eq!(rows[0].meta["project"], "p1");
    assert_eq!(
        store.load_accounts().expect("load")[0].secret.expose_str(),
        Some("new")
    );

    let by_name = store
        .upsert_account(account(
            "gemini",
            "manual",
            None,
            "one",
            serde_json::json!({}),
        ))
        .expect("by name");
    let by_name_again = store
        .upsert_account(account(
            "gemini",
            "manual",
            None,
            "two",
            serde_json::json!({}),
        ))
        .expect("by name again");
    assert_eq!(by_name, by_name_again);
    assert_eq!(store.list_accounts().expect("list").len(), 2);

    let other_provider = store
        .upsert_account(account(
            "commandcode",
            "default",
            Some("me@example.com"),
            "cc",
            serde_json::json!({}),
        ))
        .expect("other provider");
    assert_ne!(first, other_provider);
    let ids: Vec<_> = store
        .list_accounts()
        .expect("list")
        .into_iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(ids.len(), 3);
}

#[test]
fn relogin_reactivates_an_expired_account() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = open_store(dir.path());
    let id = store
        .upsert_account(account(
            "gemini",
            "default",
            Some("me@example.com"),
            "old",
            serde_json::json!({}),
        ))
        .expect("first");
    store
        .update_account(
            &id,
            AccountPatch {
                status: Some((AccountStatus::Expired, Some("token expired".into()))),
                ..AccountPatch::default()
            },
        )
        .expect("expire");

    store
        .upsert_account(account(
            "gemini",
            "default",
            Some("me@example.com"),
            "new",
            serde_json::json!({}),
        ))
        .expect("re-login");

    let row = &store.list_accounts().expect("list")[0];
    assert_eq!(row.status, AccountStatus::Active);
    assert_eq!(row.status_reason, None);
}

#[test]
fn relogin_keeps_quarantined_and_paused_status() {
    for status in [AccountStatus::Quarantined, AccountStatus::Paused] {
        let dir = tempfile::tempdir().expect("tempdir");
        let (store, _) = open_store(dir.path());
        let id = store
            .upsert_account(account(
                "gemini",
                "default",
                Some("me@example.com"),
                "old",
                serde_json::json!({}),
            ))
            .expect("first");
        store
            .update_account(
                &id,
                AccountPatch {
                    status: Some((status, Some("kept by an owner".into()))),
                    ..AccountPatch::default()
                },
            )
            .expect("set status");

        store
            .upsert_account(account(
                "gemini",
                "default",
                Some("me@example.com"),
                "new",
                serde_json::json!({}),
            ))
            .expect("re-login");

        let row = &store.list_accounts().expect("list")[0];
        assert_eq!(row.status, status, "{status:?} must survive a re-login");
        assert_eq!(row.status_reason.as_deref(), Some("kept by an owner"));
    }
}

#[test]
fn api_keys_verify_constant_time_style_and_revoke() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, db) = open_store(dir.path());
    let (key, token) = store
        .create_api_key(
            "dashboard",
            vec![
                Scope::Pool,
                Scope::Group("g1".into()),
                Scope::Account(ob_core::AccountId("acc_x".into())),
                Scope::Mcp,
            ],
        )
        .expect("create key");
    let token_text = token.expose_str().expect("utf8 token").to_owned();
    assert!(token_text.starts_with("ob_"));
    assert_eq!(token_text.len(), 3 + 43, "32 random bytes in base64url");
    assert_eq!(store.list_api_keys().expect("list").len(), 1);

    let verified = store
        .verify_api_key(&token_text)
        .expect("verify")
        .expect("match");
    assert_eq!(verified.id, key.id);
    assert_eq!(verified.scopes, key.scopes);
    assert!(
        store
            .verify_api_key("ob_not-a-real-token")
            .expect("verify")
            .is_none()
    );
    assert!(
        store
            .verify_api_key("not-a-token")
            .expect("verify")
            .is_none()
    );

    flush(&store);
    assert!(
        store.list_api_keys().expect("list")[0]
            .last_used_at_ms
            .is_some(),
        "verification records last_used_at through the writer"
    );
    assert!(
        !contains(&db_bytes(&db), token_text.as_bytes()),
        "plaintext token found on disk"
    );

    store.revoke_api_key(&key.id).expect("revoke");
    assert!(store.verify_api_key(&token_text).expect("verify").is_none());
    assert!(
        store.list_api_keys().expect("list")[0]
            .revoked_at_ms
            .is_some()
    );
}

/// Per-key model access (spec `key-model-access.md`): the list travels with the key through
/// verify, list, replace and rotate; a key the previous binary inserted (no column value)
/// allows every model; a list that cannot be read denies every model instead of opening up.
#[test]
fn api_key_model_access_round_trips_and_fails_closed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, db) = open_store(dir.path());
    let allowed = vec!["gemini/*".to_string(), "!gemini/gemini-4-neon".to_string()];
    let (key, token) = store
        .create_api_key_with_models("limited", vec![Scope::Pool], allowed.clone())
        .expect("create key");
    let token_text = token.expose_str().expect("utf8 token").to_owned();
    assert_eq!(key.allowed_models, allowed);
    let verified = store
        .verify_api_key(&token_text)
        .expect("verify")
        .expect("match");
    assert_eq!(verified.allowed_models, allowed);

    let replaced = store
        .set_api_key_models(&key.id, vec!["freepi/glm-5.3-flash".to_string()])
        .expect("replace");
    assert_eq!(replaced.allowed_models, vec!["freepi/glm-5.3-flash"]);
    assert_eq!(
        store.list_api_keys().expect("list")[0].allowed_models,
        vec!["freepi/glm-5.3-flash"]
    );
    let (rotated, _) = store.rotate_api_key(&key.id).expect("rotate");
    assert_eq!(
        rotated.allowed_models,
        vec!["freepi/glm-5.3-flash"],
        "rotate keeps the access list"
    );
    assert!(matches!(
        store.set_api_key_models("key_missing", Vec::new()),
        Err(ob_store::StoreError::NotFound(_))
    ));

    let (open, _) = store
        .create_api_key("open", vec![Scope::Pool])
        .expect("create");
    assert!(
        open.allowed_models.is_empty(),
        "a plain key allows every model"
    );
    store.revoke_api_key(&open.id).expect("revoke");
    assert!(matches!(
        store.set_api_key_models(&open.id, Vec::new()),
        Err(ob_store::StoreError::NotFound(_))
    ));
    store.close().expect("close");

    {
        let conn = rusqlite::Connection::open(&db).expect("open db");
        // The previous binary inserts without the column.
        conn.execute(
            "INSERT INTO api_keys (id, name, hash, scopes, created_at)
             VALUES ('key_old', 'old', x'00', '[{\"kind\":\"pool\"}]', 1)",
            [],
        )
        .expect("old insert");
        conn.execute(
            "UPDATE api_keys SET allowed_models = 'not json' WHERE id = ?1",
            [&key.id],
        )
        .expect("corrupt");
    }
    let (store, _) = open_store(dir.path());
    let keys = store.list_api_keys().expect("list");
    let old = keys
        .iter()
        .find(|row| row.id == "key_old")
        .expect("old key");
    assert!(old.allowed_models.is_empty());
    let corrupt = keys
        .iter()
        .find(|row| row.id == key.id)
        .expect("corrupt key");
    assert_eq!(
        corrupt.allowed_models,
        vec!["!*"],
        "unreadable list denies all"
    );
}

#[test]
fn writer_batches_and_counts_drops_while_the_queue_is_full() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, db) = open_store(dir.path());
    let blocker = rusqlite::Connection::open(&db).expect("open blocker");
    blocker
        .busy_timeout(Duration::from_secs(1))
        .expect("busy timeout");
    blocker
        .execute_batch("BEGIN IMMEDIATE")
        .expect("block the writer");

    let mut accepted = 0u64;
    for index in 0..30_000i64 {
        let row = RequestLog {
            id: format!("req-{index}"),
            ts_ms: 1_700_000_000_000 + index,
            model: "m".into(),
            status: 200,
            duration_ms: 1,
            ..RequestLog::default()
        };
        if store.log_request(row) {
            accepted += 1;
        }
    }
    let dropped = store.dropped_writes();
    assert!(dropped > 0, "a full queue must count drops");
    assert_eq!(accepted + dropped, 30_000);

    blocker.execute_batch("ROLLBACK").expect("unblock");
    flush(&store);
    store.close().expect("close");

    let conn = rusqlite::Connection::open(&db).expect("open db");
    let stored: i64 = conn
        .query_row("SELECT COUNT(*) FROM requests", [], |row| row.get(0))
        .expect("count");
    assert_eq!(stored as u64, accepted, "accepted rows are all committed");
}

#[test]
fn backup_is_valid_and_keeps_only_the_newest_snapshots() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = open_store(dir.path());
    store
        .upsert_account(account(
            "gemini",
            "default",
            None,
            "s",
            serde_json::json!({}),
        ))
        .expect("upsert");

    let backups = dir.path().join("backups");
    fs::create_dir_all(&backups).expect("backups dir");
    for name in [
        "onebridge-20200101.db",
        "onebridge-20200102.db",
        "onebridge-20200103.db",
    ] {
        fs::write(backups.join(name), b"old snapshot placeholder").expect("seed snapshot");
    }

    let snapshot = store.backup(&backups, 2).expect("backup");
    assert!(snapshot.exists());
    assert_mode(&snapshot, 0o600);
    let mut names: Vec<String> = fs::read_dir(&backups)
        .expect("read backups")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| name.ends_with(".db"))
        .collect();
    names.sort();
    assert_eq!(names.len(), 2, "keep must prune older snapshots");
    assert!(!names.contains(&"onebridge-20200101.db".to_owned()));
    assert!(!names.contains(&"onebridge-20200102.db".to_owned()));

    let conn = rusqlite::Connection::open(&snapshot).expect("open snapshot");
    let check: String = conn
        .query_row("PRAGMA quick_check", [], |row| row.get(0))
        .expect("quick_check");
    assert_eq!(check, "ok");
    let accounts: i64 = conn
        .query_row("SELECT COUNT(*) FROM accounts", [], |row| row.get(0))
        .expect("count");
    assert_eq!(accounts, 1, "snapshot is a consistent copy");
}

#[test]
fn rollup_fills_usage_daily_and_prunes_old_requests() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, db) = open_store(dir.path());
    let now = now_ms();
    let fresh = RequestLog {
        tokens_out: 20,
        ..request("r-fresh", now, 10)
    };
    let old = request("r-old", now - 30 * DAY_MS, 99);
    assert!(store.log_request(fresh));
    assert!(store.log_request(old));

    store.rollup_and_prune(14).expect("rollup");
    let remaining = store
        .query_requests(&RequestFilter {
            limit: 100,
            ..RequestFilter::default()
        })
        .expect("query");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, "r-fresh");

    let conn = rusqlite::Connection::open(&db).expect("open db");
    let rows: Vec<(String, i64, i64)> = conn
        .prepare("SELECT day, requests, tokens_in FROM usage_daily ORDER BY day")
        .expect("prepare")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .expect("query")
        .collect::<rusqlite::Result<Vec<_>>>()
        .expect("rows");
    assert_eq!(rows.len(), 2, "the pruned day keeps its own usage row");
    assert_eq!(
        rows.iter().map(|row| row.1).sum::<i64>(),
        2,
        "the old row is counted before it is deleted"
    );
    assert_eq!(
        rows.iter().map(|row| row.2).sum::<i64>(),
        10 + 99,
        "the old row's tokens are in usage_daily"
    );
    for row in &rows {
        assert_eq!(row.0.len(), 10);
        assert_eq!(&row.0[4..5], "-");
        assert_eq!(&row.0[7..8], "-");
    }
}

#[test]
fn rollup_counts_old_rows_before_pruning_them() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, db) = open_store(dir.path());
    let now = now_ms();
    let old_ts = now - 30 * DAY_MS;
    assert!(store.log_request(request("r-old", old_ts, 42)));

    store.rollup_and_prune(14).expect("rollup");

    let (requests, tokens_in, rows) = usage_for_day(&db, old_ts);
    assert_eq!((requests, tokens_in, rows), (1, 42, 1));
    assert!(
        store
            .query_requests(&RequestFilter {
                limit: 100,
                ..RequestFilter::default()
            })
            .expect("query")
            .is_empty(),
        "the counted row is then deleted"
    );
}

#[test]
fn rollup_keeps_a_day_split_by_the_cutoff_intact() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, db) = open_store(dir.path());
    // A fixed clock at 12:00 UTC so the cutoff lands mid-day.
    let now = 1_800_000_000_000 / DAY_MS * DAY_MS + 12 * 3_600_000;
    let cutoff = now - 7 * DAY_MS;
    let old_ts = now - 20 * DAY_MS;
    assert!(store.log_request(request("r-old", old_ts, 5)));
    assert!(store.log_request(request("r-early", cutoff - 1_000, 7)));
    assert!(store.log_request(request("r-late", cutoff + 1_000, 11)));

    store.rollup_and_prune_at(7, now).expect("first rollup");
    assert_eq!(
        usage_for_day(&db, cutoff),
        (2, 18, 1),
        "the day holding the cutoff keeps both of its rows"
    );
    assert_eq!(usage_for_day(&db, old_ts), (1, 5, 1));
    let remaining = store
        .query_requests(&RequestFilter {
            limit: 100,
            ..RequestFilter::default()
        })
        .expect("query");
    assert_eq!(remaining.len(), 2, "no row of the open day is deleted");

    store
        .rollup_and_prune_at(7, now + DAY_MS)
        .expect("next day's rollup");
    assert_eq!(
        usage_for_day(&db, cutoff),
        (2, 18, 1),
        "the advanced cutoff must not shrink the day's total"
    );
    assert_eq!(usage_for_day(&db, old_ts), (1, 5, 1));
    let remaining = store
        .query_requests(&RequestFilter {
            limit: 100,
            ..RequestFilter::default()
        })
        .expect("query");
    assert!(remaining.is_empty(), "the sealed day's rows are pruned");
}

#[test]
fn rollup_is_idempotent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, db) = open_store(dir.path());
    let now = 1_800_000_000_000 / DAY_MS * DAY_MS + 6 * 3_600_000;
    assert!(store.log_request(request("r-today", now - 60_000, 3)));
    assert!(store.log_request(request("r-old", now - 9 * DAY_MS, 13)));
    assert!(store.log_request(request("r-older", now - 40 * DAY_MS, 17)));

    store.rollup_and_prune_at(7, now).expect("first rollup");
    let conn = rusqlite::Connection::open(&db).expect("open db");
    let snapshot = |conn: &rusqlite::Connection| -> Vec<(String, i64, i64, i64)> {
        conn.prepare(
            "SELECT day, requests, tokens_in, tokens_out FROM usage_daily ORDER BY day, provider, model",
        )
        .expect("prepare")
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .expect("query")
        .collect::<rusqlite::Result<Vec<_>>>()
        .expect("rows")
    };
    let first = snapshot(&conn);

    store.rollup_and_prune_at(7, now).expect("second rollup");
    store.rollup_and_prune_at(7, now).expect("third rollup");
    assert_eq!(snapshot(&conn), first, "a rerun changes nothing");
    assert_eq!(
        first.iter().map(|row| row.1).sum::<i64>(),
        3,
        "every row is counted exactly once"
    );
}

#[test]
fn settings_patches_and_disabled_accounts() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = open_store(dir.path());
    store
        .set_setting("strategy", &serde_json::json!({"mode": "priority"}))
        .expect("set setting");
    assert_eq!(
        store.setting("strategy").expect("get").expect("present")["mode"],
        "priority"
    );
    assert!(store.setting("missing").expect("get").is_none());

    store
        .set_secret_setting("telegram_bot_token", &secret("123:secret"))
        .expect("set secret setting");
    assert_eq!(
        store
            .secret_setting("telegram_bot_token")
            .expect("get")
            .expect("present")
            .expose_str(),
        Some("123:secret")
    );

    let id = store
        .upsert_account(NewAccount {
            provider: "gemini".into(),
            name: "default".into(),
            identity: None,
            label: None,
            group: None,
            plan: None,
            proxy_url: None,
            secret: secret("s"),
            meta: serde_json::json!({"a": 1, "b": 2, "nested": {"x": 0, "y": 2}}),
        })
        .expect("upsert");
    store
        .update_account(
            &id,
            AccountPatch {
                label: Some(Some("Main".into())),
                priority: Some(7),
                group: Some(Some("g1".into())),
                proxy_url: Some(Some("socks5://127.0.0.1:1080".into())),
                meta_patch: Some(serde_json::json!({"b": null, "c": 3, "nested": {"x": 1}})),
                ..AccountPatch::default()
            },
        )
        .expect("patch");
    let row = store.list_accounts().expect("list").remove(0);
    assert_eq!(row.label.as_deref(), Some("Main"));
    assert_eq!(row.group.as_deref(), Some("g1"));
    assert_eq!(row.priority, 7);
    assert_eq!(row.proxy_url.as_deref(), Some("socks5://127.0.0.1:1080"));
    assert_eq!(
        row.meta,
        serde_json::json!({"a": 1, "c": 3, "nested": {"x": 1, "y": 2}})
    );

    store
        .update_account(
            &id,
            AccountPatch {
                label: Some(None),
                disabled: Some(true),
                status: Some((AccountStatus::Paused, Some("manual".into()))),
                ..AccountPatch::default()
            },
        )
        .expect("patch");
    let row = store.list_accounts().expect("list").remove(0);
    assert_eq!(row.label, None);
    assert!(row.disabled);
    assert_eq!(row.status, AccountStatus::Paused);
    assert_eq!(row.status_reason.as_deref(), Some("manual"));
    assert!(store.load_accounts().expect("load").is_empty());
}

#[test]
fn close_flushes_pending_logs_and_events() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, db) = open_store(dir.path());
    for index in 0..100i64 {
        assert!(store.log_request(RequestLog {
            id: format!("close-{index}"),
            ts_ms: 1_700_000_000_000 + index,
            model: "m".into(),
            status: 200,
            ..RequestLog::default()
        }));
    }
    for index in 0..3i64 {
        assert!(store.append_event(Event {
            ts_ms: 1_700_000_000_000 + index,
            level: Level::Warn,
            kind: "account.status".into(),
            provider: Some("gemini".into()),
            account_id: None,
            request_id: None,
            message: format!("event {index}"),
            data: serde_json::json!({"n": index}),
        }));
    }
    store.close().expect("close");

    let conn = rusqlite::Connection::open(&db).expect("open db");
    let requests: i64 = conn
        .query_row("SELECT COUNT(*) FROM requests", [], |row| row.get(0))
        .expect("count requests");
    assert_eq!(requests, 100, "close flushes the queue");
    let events: i64 = conn
        .query_row("SELECT COUNT(*) FROM events", [], |row| row.get(0))
        .expect("count events");
    assert_eq!(events, 3);

    let (store, _) = open_store(dir.path());
    let recent = store.recent_events(10).expect("recent events");
    assert_eq!(recent.len(), 3);
    assert_eq!(recent[0].message, "event 2", "newest first");
    assert_eq!(recent[0].level, Level::Warn);
    assert_eq!(recent[0].data["n"], 2);
}

#[test]
fn request_stats_use_the_routed_catalog_id() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = open_store(dir.path());
    let now = now_ms();
    // `auto/fast` routed to the free lane's `kilo-auto/free`.
    assert!(store.log_request(RequestLog {
        provider: Some("free".into()),
        model: "auto/fast".into(),
        routed_model: Some("kilo-auto/free".into()),
        ttft_ms: Some(900),
        ..request("r-auto", now, 1)
    }));
    // A row written before `routed_model` existed, asked for with the provider prefix.
    assert!(store.log_request(RequestLog {
        provider: Some("free".into()),
        model: "free/kilo-auto/free".into(),
        ..request("r-old", now, 1)
    }));
    flush(&store);
    let stats = store.request_stats_since(now - 60_000).expect("stats");
    let models: Vec<(&str, &str)> = stats
        .iter()
        .map(|row| (row.provider.as_str(), row.model.as_str()))
        .collect();
    assert_eq!(
        models,
        vec![("free", "kilo-auto/free"), ("free", "kilo-auto/free")]
    );
}

#[test]
fn pruning_events_removes_only_rows_older_than_the_cutoff() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = open_store(dir.path());
    let now = now_ms();
    for (index, ts) in [now - 40 * 86_400_000, now - 20 * 86_400_000]
        .into_iter()
        .enumerate()
    {
        assert!(store.append_event(Event {
            ts_ms: ts,
            level: Level::Info,
            kind: "test".into(),
            provider: None,
            account_id: None,
            request_id: None,
            message: format!("event {index}"),
            data: serde_json::json!({}),
        }));
    }
    store.close().expect("close");

    let (store, _) = open_store(dir.path());
    let removed = store
        .prune_events(now - 30 * 86_400_000)
        .expect("prune events");
    assert_eq!(removed, 1);
    let recent = store.recent_events(10).expect("recent events");
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].message, "event 1");
}

#[test]
fn usage_days_follow_the_configured_zone_offset() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, db) = open_store(dir.path());
    let now = now_ms();
    assert!(store.log_request(RequestLog {
        id: "tz-row".into(),
        ts_ms: now,
        model: "m".into(),
        provider: Some("fake".into()),
        status: 200,
        ..RequestLog::default()
    }));
    store.close().expect("close");

    let (store, _) = open_store(dir.path());
    let conn = rusqlite::Connection::open(&db).expect("open db");
    let expected: String = conn
        .query_row("SELECT date('now', '+540 minutes')", [], |row| row.get(0))
        .expect("local day");
    let rows = store.usage_days_at(1, None, 540).expect("usage days");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].day, expected);
    assert_eq!(rows[0].requests, 1);
}

#[test]
fn daily_usage_counts_each_request_once_after_a_rollup() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = open_store(dir.path());
    let now = now_ms();
    // Yesterday and today in the configured zone, both still inside the retention window,
    // so the rollup copies them into usage_daily while their rows stay in `requests`.
    assert!(store.log_request(request("r-yesterday", now - DAY_MS, 3)));
    assert!(store.log_request(request("r-today", now, 5)));
    store.close().expect("close");

    let (store, _) = open_store(dir.path());
    store.rollup_and_prune_in(30, now, 540).expect("rollup");
    let rows = store.usage_days_at(3, None, 540).expect("usage days");
    let requests: Vec<i64> = rows.iter().map(|row| row.requests).collect();
    assert_eq!(requests, vec![0, 1, 1], "{rows:?}");
    let tokens_in: i64 = rows.iter().map(|row| row.tokens_in).sum();
    assert_eq!(tokens_in, 8);
}

#[test]
fn a_plain_egress_proxy_is_sealed_when_the_store_opens() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = open_store(dir.path());
    store
        .set_setting(
            "egress",
            &serde_json::json!({
                "freepi": {"proxy_url": "http://user:pass@proxy.example:8080"},
            }),
        )
        .expect("plain egress");
    store.close().expect("close");

    let (store, _) = open_store(dir.path());
    let plain = store.setting("egress").expect("egress").expect("set");
    assert_eq!(plain["freepi"], serde_json::json!({}), "{plain}");
    assert!(!plain.to_string().contains("user:pass"), "{plain}");
    let sealed = store
        .secret_setting("egress.freepi")
        .expect("secret")
        .expect("sealed");
    assert_eq!(
        sealed.expose_str(),
        Some("http://user:pass@proxy.example:8080")
    );
}

#[test]
fn account_sync_replaces_static_snapshot_immediately_while_account_syncs_keep_grace() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = open_store(dir.path());
    let model = |id: &str| ob_core::Model {
        id: id.to_string(),
        display: Some(id.to_string()),
        context: Some(128_000),
        caps: ob_core::Caps::default(),
    };

    // Startup with no accounts writes the bundled static snapshot.
    store
        .sync_models_from_source(
            "commandcode",
            &[model("snap-only-a"), model("snap-only-b"), model("shared")],
            ob_store::CatalogSource::Static,
        )
        .expect("static sync");
    store.close().expect("close");

    // Reopen to prove the static marker survives a restart (e.g. `onebridge import` offline).
    let (store, _) = open_store(dir.path());
    let outcome = store
        .sync_models_from_source(
            "commandcode",
            &[model("shared"), model("live-only")],
            ob_store::CatalogSource::Account,
        )
        .expect("account sync replaces static");
    assert_eq!(outcome.added, 1);
    assert_eq!(outcome.removed, 2);

    let listed: Vec<String> = store
        .list_models(Some("commandcode"))
        .expect("list")
        .into_iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(listed, vec!["live-only", "shared"]);
    let routed: Vec<String> = store
        .router_models("commandcode")
        .expect("router")
        .into_iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(routed, vec!["live-only", "shared"]);

    // Subsequent account-to-account syncs keep the 2-missed-syncs grace window.
    let miss_one = store
        .sync_models_from_source(
            "commandcode",
            &[model("shared")],
            ob_store::CatalogSource::Account,
        )
        .expect("first miss");
    assert_eq!(miss_one.removed, 0);
    let routed_after_one: Vec<String> = store
        .router_models("commandcode")
        .expect("router after 1 miss")
        .into_iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(routed_after_one, vec!["live-only", "shared"]);

    let miss_two = store
        .sync_models_from_source(
            "commandcode",
            &[model("shared")],
            ob_store::CatalogSource::Account,
        )
        .expect("second miss");
    assert_eq!(miss_two.removed, 1);
    let routed_after_two: Vec<String> = store
        .router_models("commandcode")
        .expect("router after 2 misses")
        .into_iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(routed_after_two, vec!["shared"]);
}

/// Live bbserver 2026-12-08: 0009 kept every existing row listed, so a provider with no
/// account (Command Code) still published 55 models that answer 502. 0010 hides every model
/// that never passed; one pass lists it again.
#[test]
fn models_never_checked_are_hidden_by_migration_0010_until_they_pass() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, db) = open_store(dir.path());
    let model = ob_core::Model {
        id: "m".to_string(),
        display: None,
        context: None,
        caps: Default::default(),
    };
    store.sync_models("commandcode", &[model]).expect("sync");
    store.close().expect("close");

    // The row as 0009 left it on an upgraded database: listed, never checked; 0010 not run.
    {
        let conn = rusqlite::Connection::open(&db).expect("open db");
        conn.execute("UPDATE models SET listed = 1", [])
            .expect("grandfather");
        conn.execute(
            "DELETE FROM schema_migrations WHERE version = '0010_hide_unchecked_models'",
            [],
        )
        .expect("forget 0010");
    }

    let (store, _) = open_store(dir.path());
    let row = store
        .list_models(Some("commandcode"))
        .expect("models")
        .remove(0);
    assert_eq!(row.health, "unknown");
    assert!(!row.listed, "an unchecked model is hidden after 0010");

    store
        .record_model_health("commandcode", "m", ob_store::ModelHealth::Pass, now_ms())
        .expect("pass");
    let row = store
        .list_models(Some("commandcode"))
        .expect("models")
        .remove(0);
    assert!(row.listed, "one pass lists it again");
    store.close().expect("close");
}

/// docs/specs/remove-model.md: a removed model is a tombstone. It leaves the router catalog,
/// drops its override, and no catalog sync brings it back, whether the upstream still offers it
/// or not. Restore brings it back as `new` while the upstream offers it, else as `gone`.
#[test]
fn a_removed_model_stays_removed_through_syncs_until_restored() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = open_store(dir.path());
    let model = |id: &str| ob_core::Model {
        id: id.to_string(),
        display: None,
        context: None,
        caps: ob_core::Caps::default(),
    };
    store
        .sync_models("free", &[model("kept"), model("offered"), model("dropped")])
        .expect("sync");
    store
        .upsert_model_override(
            "free",
            "offered",
            &serde_json::json!({"display": "Offered"}),
        )
        .expect("override");

    assert!(store.remove_model("free", "offered").expect("remove"));
    assert!(store.remove_model("free", "dropped").expect("remove"));
    assert!(
        !store
            .remove_model("free", "unknown")
            .expect("remove unknown")
    );

    // The upstream still offers `offered` and stops offering `dropped`, three syncs long.
    for _ in 0..3 {
        store
            .sync_models("free", &[model("kept"), model("offered")])
            .expect("sync");
    }
    let state = |id: &str| {
        store
            .list_models(Some("free"))
            .expect("list")
            .into_iter()
            .find(|row| row.id == id)
            .map(|row| (row.state, row.listed, row.overridden))
    };
    assert_eq!(
        state("offered"),
        Some(("removed".to_string(), false, false))
    );
    assert_eq!(
        state("dropped"),
        Some(("removed".to_string(), false, false))
    );
    let routed: Vec<String> = store
        .router_models("free")
        .expect("router")
        .into_iter()
        .map(|model| model.id)
        .collect();
    assert_eq!(routed, vec!["kept"]);

    assert!(store.restore_model("free", "offered").expect("restore"));
    assert!(store.restore_model("free", "dropped").expect("restore"));
    assert!(!store.restore_model("free", "kept").expect("not removed"));
    assert_eq!(state("offered").map(|s| s.0), Some("new".to_string()));
    assert_eq!(state("dropped").map(|s| s.0), Some("gone".to_string()));
}

#[test]
fn remove_gone_models_tombstones_only_gone_rows() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = open_store(dir.path());
    let model = |id: &str| ob_core::Model {
        id: id.to_string(),
        display: None,
        context: None,
        caps: ob_core::Caps::default(),
    };
    store
        .sync_models(
            "commandcode",
            &[model("live"), model("old-a"), model("old-b")],
        )
        .expect("sync");
    store.sync_models("free", &[model("other")]).expect("sync");
    for _ in 0..2 {
        store
            .sync_models("commandcode", &[model("live")])
            .expect("sync");
        store.sync_models("free", &[]).expect("sync");
    }

    assert_eq!(
        store.remove_gone_models(Some("commandcode")).expect("bulk"),
        2
    );
    let states: Vec<(String, String)> = store
        .list_models(None)
        .expect("list")
        .into_iter()
        .map(|row| (row.id, row.state))
        .collect();
    assert!(
        states.contains(&("live".to_string(), "active".to_string())),
        "{states:?}"
    );
    assert!(
        states.contains(&("old-a".to_string(), "removed".to_string())),
        "{states:?}"
    );
    assert!(
        states.contains(&("other".to_string(), "gone".to_string())),
        "{states:?}"
    );
    assert_eq!(store.remove_gone_models(None).expect("bulk all"), 1);
}

/// Review fix 5: the latency query reads only the newest `TIMED_COMMIT_SCAN` events, so a
/// provider filter that matches few rows never walks the whole events table.
#[test]
fn timed_commits_are_read_from_a_bounded_window_of_newest_events() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, db) = open_store(dir.path());
    store.close().expect("close");
    let now = now_ms();
    let mut conn = rusqlite::Connection::open(&db).expect("open db");
    let tx = conn.transaction().expect("tx");
    tx.execute(
        "INSERT INTO events (ts, level, kind, provider, message, data)
         VALUES (?1, 'info', 'request.commit', 'rare', '', '{\"route_ms\": 5, \"upstream_ms\": 4}')",
        [now - 1_000_000],
    )
    .expect("old commit");
    let newer = i64::from(ob_store::TIMED_COMMIT_SCAN) - 1;
    for index in 0..newer {
        tx.execute(
            "INSERT INTO events (ts, level, kind, provider, message, data)
             VALUES (?1, 'info', 'request.commit', 'busy', '', '{\"route_ms\": 1}')",
            [now - 500_000 + index],
        )
        .expect("noise");
    }
    tx.commit().expect("commit");
    drop(conn);

    let (store, db) = open_store(dir.path());
    let inside = store.recent_timed_commits(Some("rare"), 50).expect("query");
    assert_eq!(
        inside.len(),
        1,
        "the commit is the oldest row of the window"
    );
    store.close().expect("close");

    let conn = rusqlite::Connection::open(&db).expect("open db");
    conn.execute(
        "INSERT INTO events (ts, level, kind, provider, message, data)
         VALUES (?1, 'info', 'test', NULL, '', '{}')",
        [now],
    )
    .expect("one more");
    drop(conn);
    let (store, _) = open_store(dir.path());
    let outside = store.recent_timed_commits(Some("rare"), 50).expect("query");
    assert!(
        outside.is_empty(),
        "one newer event pushes it out of the window"
    );
}

// --- egress routes (v0.1.21) --------------------------------------------------------------

#[test]
fn egress_routes_are_crud_and_a_route_in_use_cannot_be_deleted() {
    use ob_store::StoreError;

    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = open_store(dir.path());
    let direct = store.egress_route("direct").expect("direct route");
    assert_eq!(direct.kind, "direct");

    let route = store
        .create_egress_route(
            "Office",
            "proxy",
            Some("socks5h://owner:secret@127.0.0.1:1080"),
        )
        .expect("create");
    assert_eq!(route.kind, "proxy");
    assert_eq!(
        route.proxy_url.as_deref(),
        Some("socks5h://owner:secret@127.0.0.1:1080")
    );

    store
        .set_egress_assignment("freepi", &route.id, "setting")
        .expect("assign");
    store
        .upsert_account(account(
            "freepi",
            "one",
            None,
            "secret",
            serde_json::json!({}),
        ))
        .expect("account");

    let usage = store.egress_route_usage(&route.id).expect("usage");
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].provider, "freepi");
    assert_eq!(usage[0].accounts, 1);

    let error = store
        .delete_egress_route(&route.id)
        .expect_err("a route in use must not be deleted");
    assert!(
        matches!(error, StoreError::Conflict(_)),
        "a route a provider uses must answer 409, got {error:?}"
    );
    assert!(store.delete_egress_route("direct").is_err());

    let unused = store
        .create_egress_route("Unused", "proxy", Some("http://127.0.0.1:9"))
        .expect("create");
    store
        .delete_egress_route(&unused.id)
        .expect("delete unused");
    assert!(store.egress_route(&unused.id).is_err());

    store
        .update_egress_route(&route.id, Some("Renamed"), None)
        .expect("rename");
    assert_eq!(
        store.egress_route(&route.id).expect("route").name,
        "Renamed"
    );
}

#[test]
fn account_override_applies_to_the_next_load_and_clears_to_the_provider_route() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = open_store(dir.path());
    let provider_route = store
        .create_egress_route("Provider", "proxy", Some("socks5h://127.0.0.1:1080"))
        .expect("provider route");
    let override_route = store
        .create_egress_route("Account", "proxy", Some("socks5h://127.0.0.1:1090"))
        .expect("override route");
    store
        .set_egress_assignment("freepi", &provider_route.id, "setting")
        .expect("assign");
    let id = store
        .upsert_account(account(
            "freepi",
            "one",
            None,
            "secret",
            serde_json::json!({}),
        ))
        .expect("account");

    let proxy = |store: &Store| {
        store
            .load_accounts()
            .expect("load")
            .into_iter()
            .find(|row| row.id == id)
            .expect("account")
            .proxy_url
    };
    assert_eq!(
        proxy(&store).as_deref(),
        Some("socks5h://127.0.0.1:1080"),
        "the provider assignment is the default"
    );

    store
        .set_account_egress_route(&id.0, Some(&override_route.id))
        .expect("override");
    assert_eq!(
        proxy(&store).as_deref(),
        Some("socks5h://127.0.0.1:1090"),
        "no restart: the next load resolves the override"
    );

    store.set_account_egress_route(&id.0, None).expect("clear");
    assert_eq!(
        proxy(&store).as_deref(),
        Some("socks5h://127.0.0.1:1080"),
        "clearing the override falls back to the provider route"
    );

    // A direct assignment must not fall back to any stored proxy.
    store
        .set_egress_assignment("freepi", "direct", "setting")
        .expect("direct");
    assert_eq!(proxy(&store).as_deref(), Some("direct"));
}

#[test]
fn legacy_egress_settings_and_account_proxies_migrate_once_and_old_rows_stay_readable() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = open_store(dir.path());
    store
        .set_setting("egress", &serde_json::json!({"freepi": {}}))
        .expect("setting");
    store
        .set_secret_setting(
            "egress.freepi",
            &secret("socks5h://owner:secret@127.0.0.1:1080"),
        )
        .expect("secret");
    let mut new = account("freepi", "legacy", None, "secret", serde_json::json!({}));
    new.proxy_url = Some("http://owner:secret@127.0.0.1:8080".to_string());
    let id = store.upsert_account(new).expect("account");

    let before = store
        .list_accounts()
        .expect("list")
        .into_iter()
        .find(|row| row.id == id)
        .expect("row");
    assert_eq!(before.egress_route, None);

    let migrated = store.migrate_legacy_egress().expect("migrate");
    assert_eq!(migrated, 2, "one setting route and one account proxy route");

    let after = store
        .list_accounts()
        .expect("list")
        .into_iter()
        .find(|row| row.id == id)
        .expect("row");
    assert_eq!(
        after.proxy_url.as_deref(),
        Some("http://owner:secret@127.0.0.1:8080"),
        "the legacy column stays so the previous binary keeps working"
    );
    let override_route = after.egress_route.expect("account override route");
    assert!(store.egress_route(&override_route).is_ok());
    assert!(store.egress_route("setting:freepi").is_ok());
    let routes_after_first = store.egress_routes().expect("routes").len();

    store
        .update_egress_route("setting:freepi", Some("Office"), None)
        .expect("rename the setting route");
    let again = store.migrate_legacy_egress().expect("second migrate");
    assert_eq!(again, 0, "the migration is recorded and runs once");
    assert_eq!(
        store.egress_routes().expect("routes").len(),
        routes_after_first,
        "the migration is idempotent"
    );
    assert_eq!(
        store
            .egress_route("setting:freepi")
            .expect("setting route")
            .name,
        "Office",
        "a later edit is not overwritten by the legacy setting on the next start"
    );

    // The account route wins over the provider setting route, and the URL resolves.
    let effective = store
        .load_accounts()
        .expect("load")
        .into_iter()
        .find(|row| row.id == id)
        .expect("account")
        .proxy_url;
    assert_eq!(
        effective.as_deref(),
        Some("http://owner:secret@127.0.0.1:8080")
    );
}

#[test]
fn environment_routes_are_read_only() {
    use ob_store::StoreError;

    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = open_store(dir.path());
    let id = store
        .sync_env_egress("antigravity", "socks5h://127.0.0.1:9050")
        .expect("env route");
    assert!(matches!(
        store.update_egress_route(&id, Some("nope"), None),
        Err(StoreError::Conflict(_))
    ));
    assert!(matches!(
        store.delete_egress_route(&id),
        Err(StoreError::Conflict(_))
    ));
}

#[test]
fn an_accounts_own_proxy_beats_the_provider_assignment() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = open_store(dir.path());
    let route = store
        .create_egress_route("Office", "proxy", Some("socks5h://127.0.0.1:1080"))
        .expect("route");
    store
        .set_egress_assignment("freepi", &route.id, "setting")
        .expect("assign");
    let mut own = account("freepi", "own", None, "secret", serde_json::json!({}));
    own.proxy_url = Some("http://127.0.0.1:8080".to_string());
    let id = store.upsert_account(own).expect("account");
    let proxy = |store: &Store| {
        store
            .load_accounts()
            .expect("load")
            .into_iter()
            .find(|row| row.id == id)
            .expect("account")
            .proxy_url
    };
    assert_eq!(
        proxy(&store).as_deref(),
        Some("http://127.0.0.1:8080"),
        "the account's own proxy wins over the provider assignment"
    );

    // Even an explicit direct assignment cannot override the account's own proxy.
    store
        .set_egress_assignment("freepi", "direct", "setting")
        .expect("direct");
    assert_eq!(
        proxy(&store).as_deref(),
        Some("http://127.0.0.1:8080"),
        "precedence is account proxy, assignment, then direct"
    );
}

#[test]
fn an_env_route_disappears_when_its_variable_is_unset() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = open_store(dir.path());
    let referenced = store
        .sync_env_egress("antigravity", "socks5h://127.0.0.1:9050")
        .expect("env route");
    let stale = store
        .sync_env_egress("freepi", "socks5h://127.0.0.1:9051")
        .expect("stale env route");
    let kept = store
        .sync_env_egress("gemini", "socks5h://127.0.0.1:9052")
        .expect("kept env route");
    let account_id = store
        .upsert_account(account(
            "commandcode",
            "one",
            None,
            "secret",
            serde_json::json!({}),
        ))
        .expect("account");
    store
        .set_account_egress_route(&account_id.0, Some(&referenced))
        .expect("override to the env route");

    let removed = store
        .remove_stale_env_egress(&["gemini".to_string()])
        .expect("purge");
    assert!(
        removed >= 3,
        "both unset providers go: two assignments and the unreferenced route"
    );
    assert!(
        store.egress_route(&kept).is_ok(),
        "a provider still set keeps its env route"
    );
    assert!(
        store
            .egress_assignments()
            .expect("assignments")
            .iter()
            .all(|row| row.provider != "antigravity" && row.provider != "freepi"),
        "an unset provider falls back to its setting or direct"
    );
    assert!(store.egress_route(&stale).is_err(), "the stale route goes");
    assert!(
        store.egress_route(&referenced).is_ok(),
        "a route still named by an account override cannot be deleted"
    );
}

#[test]
fn a_tunnel_route_cannot_be_deleted_while_a_tunnel_uses_it() {
    use ob_store::{EgressTunnelRow, StoreError};

    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = open_store(dir.path());
    store
        .upsert_egress_tunnel(&EgressTunnelRow {
            id: "work".to_string(),
            mode: "use".to_string(),
            enabled: false,
            ssh_host: "peer".to_string(),
            remote_port: None,
            local_port: Some(20194),
            route_id: None,
        })
        .expect("tunnel");
    let route = store.sync_tunnel_route("work", 20194).expect("route");
    assert!(
        matches!(
            store.delete_egress_route(&route),
            Err(StoreError::Conflict(_))
        ),
        "a tunnel still points at its route"
    );
}

#[test]
fn a_route_without_a_url_fails_closed_instead_of_going_direct() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = open_store(dir.path());
    let route = store
        .create_egress_route("Tunnel", "tunnel", Some("socks5h://127.0.0.1:20194"))
        .expect("route");
    store
        .set_egress_assignment("freepi", &route.id, "setting")
        .expect("assign");
    let id = store
        .upsert_account(account(
            "freepi",
            "one",
            None,
            "secret",
            serde_json::json!({}),
        ))
        .expect("account");
    let proxy = |store: &Store| {
        store
            .load_accounts()
            .expect("load")
            .into_iter()
            .find(|row| row.id == id)
            .expect("account")
            .proxy_url
    };
    assert_eq!(proxy(&store).as_deref(), Some("socks5h://127.0.0.1:20194"));

    // A route that lost its URL (cleared, or a row that will not unseal) must not fall
    // through to a direct connection: the account fails the request instead.
    store
        .update_egress_route(&route.id, None, Some(None))
        .expect("clear url");
    assert_eq!(
        proxy(&store).as_deref(),
        Some(ob_store::MISSING_ROUTE_PROXY),
        "an unusable route must fail closed, never go direct"
    );
}

/// FreeCode was removed (owner decision 2026-12-10: it refused inference from the server's
/// IP). Migration 0012 deletes its configuration and catalog rows; history (`requests`,
/// `events`, `usage_daily`, `bench_runs`) stays, and other providers are untouched.
#[test]
fn migration_0012_removes_freecode_configuration_and_keeps_history() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, db) = open_store(dir.path());
    store.close().expect("close");

    // A database as the previous binary left it: FreeCode rows everywhere, 0012 not run.
    {
        let conn = rusqlite::Connection::open(&db).expect("open db");
        conn.execute_batch(
            r#"
            PRAGMA foreign_keys = ON;
            INSERT INTO accounts (id, provider, name, secret, created_at, updated_at)
                VALUES ('fc1', 'freecode', 'one', x'00', 1, 1),
                       ('gm1', 'gemini', 'one', x'00', 1, 1);
            INSERT INTO account_models (account_id, model) VALUES ('fc1', 'free'), ('gm1', 'g');
            INSERT INTO quota_buckets (account_id, bucket, fetched_at) VALUES ('fc1', 'b', 1);
            INSERT INTO models (provider, id, first_seen_at, last_seen_at)
                VALUES ('freecode', 'free', 1, 1), ('gemini', 'g', 1, 1);
            INSERT INTO model_overrides (provider, id) VALUES ('freecode', 'free');
            INSERT OR IGNORE INTO aliases (kind, provider, "from", "to", source)
                VALUES ('model', 'freecode', 'deepseek-4.1-flash-10-17', 'free', 'seed'),
                       ('prefix', NULL, 'fc', 'freecode', 'user'),
                       ('model', NULL, 'my-free', 'freecode/free', 'user');
            INSERT INTO provider_instances (id, kind, base_url, auth_kind)
                VALUES ('freecode', 'freecode', 'https://x', 'none');
            INSERT INTO probe_reports (provider, model, state, checked_at)
                VALUES ('freecode', 'free', 'available', 1);
            INSERT INTO egress_assignments (provider, route_id, source)
                VALUES ('freecode', 'direct', 'setting'), ('gemini', 'direct', 'setting');
            INSERT INTO settings (key, value) VALUES
                ('provider.freecode.mode', '"strict"'),
                ('provider.freecode.settings', '{}'),
                ('egress.freecode', '"direct"'),
                ('provider.freepi.mode', '"strict"');
            INSERT INTO system_prompts (id, target_kind, target, mode, text, updated_at)
                VALUES ('sp1', 'provider', 'freecode', 'prepend', 't', 1);
            INSERT INTO requests (id, ts, model, provider, account_id)
                VALUES ('r1', 1, 'free', 'freecode', 'fc1');
            INSERT INTO events (ts, level, kind, provider, account_id, message)
                VALUES (1, 'info', 'x', 'freecode', 'fc1', 'm');
            INSERT INTO usage_daily (day, provider, model) VALUES ('2026-12-01', 'freecode', 'free');
            INSERT INTO bench_runs (id, ts, provider, model) VALUES ('b1', 1, 'freecode', 'free');
            DELETE FROM schema_migrations WHERE version = '0012_remove_freecode';
            "#,
        )
        .expect("seed freecode rows");
    }

    let (store, _) = open_store(dir.path());
    store.close().expect("close");
    let conn = rusqlite::Connection::open(&db).expect("open db");
    let count = |sql: &str| -> i64 {
        conn.query_row(sql, [], |row| row.get(0))
            .unwrap_or_else(|error| panic!("{sql}: {error}"))
    };
    for (sql, expected) in [
        (
            "SELECT COUNT(*) FROM accounts WHERE provider = 'freecode'",
            0,
        ),
        (
            "SELECT COUNT(*) FROM account_models WHERE account_id = 'fc1'",
            0,
        ),
        (
            "SELECT COUNT(*) FROM quota_buckets WHERE account_id = 'fc1'",
            0,
        ),
        ("SELECT COUNT(*) FROM models WHERE provider = 'freecode'", 0),
        (
            "SELECT COUNT(*) FROM model_overrides WHERE provider = 'freecode'",
            0,
        ),
        (
            "SELECT COUNT(*) FROM aliases WHERE provider = 'freecode' OR \"to\" = 'freecode' \
             OR \"to\" LIKE 'freecode/%'",
            0,
        ),
        (
            "SELECT COUNT(*) FROM provider_instances WHERE id = 'freecode'",
            0,
        ),
        (
            "SELECT COUNT(*) FROM probe_reports WHERE provider = 'freecode'",
            0,
        ),
        (
            "SELECT COUNT(*) FROM egress_assignments WHERE provider = 'freecode'",
            0,
        ),
        (
            "SELECT COUNT(*) FROM settings WHERE key LIKE 'provider.freecode.%' \
             OR key = 'egress.freecode'",
            0,
        ),
        (
            "SELECT COUNT(*) FROM system_prompts WHERE target = 'freecode'",
            0,
        ),
        // Other providers keep their rows.
        ("SELECT COUNT(*) FROM accounts WHERE provider = 'gemini'", 1),
        (
            "SELECT COUNT(*) FROM account_models WHERE account_id = 'gm1'",
            1,
        ),
        ("SELECT COUNT(*) FROM models WHERE provider = 'gemini'", 1),
        (
            "SELECT COUNT(*) FROM egress_assignments WHERE provider = 'gemini'",
            1,
        ),
        (
            "SELECT COUNT(*) FROM settings WHERE key = 'provider.freepi.mode'",
            1,
        ),
        ("SELECT COUNT(*) FROM aliases WHERE provider = 'gemini'", 1),
        // History stays.
        (
            "SELECT COUNT(*) FROM requests WHERE provider = 'freecode'",
            1,
        ),
        ("SELECT COUNT(*) FROM events WHERE provider = 'freecode'", 1),
        (
            "SELECT COUNT(*) FROM usage_daily WHERE provider = 'freecode'",
            1,
        ),
        (
            "SELECT COUNT(*) FROM bench_runs WHERE provider = 'freecode'",
            1,
        ),
    ] {
        assert_eq!(count(sql), expected, "{sql}");
    }
}

/// Review fixes 2, 3 and 6: one transaction, one merge per source set, and the rows that must
/// follow the target (egress override, profile setting, model override, static models, flag).
#[test]
fn merging_providers_migrates_rows_once_and_refuses_a_second_merge() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, _) = open_store(dir.path());
    for (id, model, disabled) in [("fp1", "a", true), ("fp2", "b", true)] {
        store
            .upsert_provider_instance(NewProviderInstance {
                id: id.to_string(),
                kind: "openai-compat".to_string(),
                base_url: "https://example.test/v1".to_string(),
                auth_kind: "bearer".to_string(),
                auth_header: None,
                secret: Some(secret("key")),
                headers: Default::default(),
                model_source: "static".to_string(),
                models: vec![model.to_string()],
                mode: "passthrough".to_string(),
                egress: None,
                rpm: None,
                concurrency: None,
                disabled,
                display: Some(format!("Provider {id}")),
            })
            .expect("instance");
    }
    store
        .set_setting("provider.fp1.profile", &json!({"avatar": "letter"}))
        .expect("profile");
    let route = store
        .create_egress_route("proxy", "proxy", Some("socks5h://127.0.0.1:1080"))
        .expect("route");
    for provider in ["fp1", "fp2"] {
        store
            .set_egress_assignment(provider, &route.id, "setting")
            .expect("assignment");
    }
    store
        .upsert_model_override("fp1", "a", &json!({"display": "Alpha"}))
        .expect("override");

    let request = MergeProviders {
        id: "fpall".to_string(),
        display: "Merged".to_string(),
        sources: vec!["fp1".to_string(), "fp2".to_string()],
    };
    let outcome = store.merge_providers(request.clone()).expect("merge");
    assert_eq!(outcome.base_url, "https://example.test/v1");
    assert_eq!(outcome.accounts.len(), 2, "{:?}", outcome.accounts);

    let instances = store.provider_instances().expect("instances");
    assert_eq!(instances.len(), 1, "{instances:?}");
    let target = &instances[0];
    assert_eq!(target.id, "fpall");
    assert!(
        target.disabled,
        "the target is disabled only because every source was"
    );
    assert_eq!(target.models, vec!["a".to_string(), "b".to_string()]);
    assert!(target.secret.is_none(), "the target keeps no instance key");

    let accounts = store.list_accounts().expect("accounts");
    assert_eq!(accounts.len(), 2);
    for account in &accounts {
        assert_eq!(account.provider, "fpall");
        assert_eq!(
            account.egress_route.as_deref(),
            Some(route.id.as_str()),
            "{account:?}"
        );
    }
    assert!(store.egress_assignments().expect("assignments").is_empty());
    assert!(
        store
            .setting("provider.fp1.profile")
            .expect("profile")
            .is_none()
    );
    let overrides = store.model_overrides().expect("overrides");
    assert!(
        overrides.iter().any(|row| row.provider == "fpall"
            && row.model == "a"
            && row.display.as_deref() == Some("Alpha")),
        "{overrides:?}"
    );

    let again = store.merge_providers(request);
    assert!(matches!(again, Err(StoreError::Conflict(_))), "{again:?}");
    assert_eq!(
        store.list_accounts().expect("accounts").len(),
        2,
        "a refused second merge creates no account"
    );
}

/// Merging or deleting a custom provider used to leave its catalog behind (owner report
/// 2026-12-10: Models tabs `fp1 … fp5` after merging them, and an older `fpp`). Migration 0014
/// deletes catalog and probe rows whose provider is neither a built-in nor a stored instance.
#[test]
fn migration_0014_drops_catalog_rows_of_providers_that_no_longer_exist() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (store, db) = open_store(dir.path());
    store.close().expect("close");
    {
        let conn = rusqlite::Connection::open(&db).expect("open db");
        conn.execute_batch(
            r#"
            INSERT INTO provider_instances (id, kind, base_url, auth_kind)
                VALUES ('fpall', 'openai-compat', 'https://x', 'none');
            INSERT INTO models (provider, id, first_seen_at, last_seen_at) VALUES
                ('fp1', 'm', 1, 1), ('fpp', 'm', 1, 1), ('fpall', 'm', 1, 1),
                ('gemini', 'g', 1, 1), ('freepi', 'f', 1, 1), ('free', 'f', 1, 1),
                ('commandcode', 'c', 1, 1), ('antigravity', 'a', 1, 1);
            INSERT INTO probe_reports (provider, model, state, checked_at) VALUES
                ('fp1', 'm', 'available', 1), ('fpall', 'm', 'available', 1),
                ('gemini', 'g', 'available', 1);
            INSERT INTO model_overrides (provider, id) VALUES ('fp1', 'm');
            INSERT INTO requests (id, ts, model, provider) VALUES ('r1', 1, 'm', 'fp1');
            DELETE FROM schema_migrations WHERE version = '0014_drop_orphan_catalog';
            "#,
        )
        .expect("seed rows");
    }
    let (store, _) = open_store(dir.path());
    store.close().expect("close");
    let conn = rusqlite::Connection::open(&db).expect("open db");
    let list = |sql: &str| -> Vec<String> {
        let mut stmt = conn.prepare(sql).expect("prepare");
        stmt.query_map([], |row| row.get::<_, String>(0))
            .expect("query")
            .map(|row| row.expect("row"))
            .collect()
    };
    assert_eq!(
        list("SELECT provider FROM models ORDER BY provider"),
        [
            "antigravity",
            "commandcode",
            "fpall",
            "free",
            "freepi",
            "gemini"
        ]
    );
    assert_eq!(
        list("SELECT provider FROM probe_reports ORDER BY provider"),
        ["fpall", "gemini"]
    );
    // The user's overrides and the request history are not catalog rows.
    assert_eq!(list("SELECT provider FROM model_overrides"), ["fp1"]);
    assert_eq!(list("SELECT provider FROM requests"), ["fp1"]);
}
