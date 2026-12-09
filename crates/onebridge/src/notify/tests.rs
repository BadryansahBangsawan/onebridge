//! Notifier tests: a fake Telegram and an in-memory dedupe, never the network.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ob_core::{AccountId, Event, EventSink, Level, Quota, QuotaBucket, Secret};
use ob_store::{MasterKey, MasterKeySource, NewAccount, Store};
use serde_json::json;
use tempfile::TempDir;

use super::*;

#[derive(Default)]
struct FakeApi {
    sent: Mutex<Vec<(String, String)>>,
    attempts: Mutex<u32>,
    fail: Mutex<Option<TelegramError>>,
    fail_once: Mutex<Option<TelegramError>>,
}

impl FakeApi {
    fn sent(&self) -> Vec<(String, String)> {
        self.sent
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    fn attempts(&self) -> u32 {
        *self
            .attempts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

#[async_trait]
impl TelegramApi for FakeApi {
    async fn send(&self, token: &str, chat_id: &str, text: &str) -> Result<(), TelegramError> {
        assert_eq!(token, "123:abc", "the sealed token reaches the API");
        *self
            .attempts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) += 1;
        if let Some(error) = self
            .fail_once
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take()
        {
            return Err(error);
        }
        if let Some(error) = self
            .fail
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
        {
            return Err(error);
        }
        self.sent
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push((chat_id.to_string(), text.to_string()));
        Ok(())
    }
}

#[tokio::test]
async fn the_test_endpoint_sends_through_the_live_settings() {
    let fixture = fixture();
    let notifier = Notifier::new(
        fixture.store.clone(),
        fixture.events.clone(),
        fixture.api.clone(),
        fixture.state.clone(),
    );
    notifier
        .send_text("<b>OneBridge</b> test notification")
        .await
        .expect("the test message is sent");
    assert_eq!(
        fixture.api.sent(),
        vec![(
            "42".to_string(),
            "<b>OneBridge</b> test notification".to_string()
        )]
    );

    // The dashboard's own check also refuses a disabled client before any HTTP call.
    fixture
        .store
        .set_setting("telegram", &json!({"enabled": false, "chat_id": "42"}))
        .expect("setting");
    let error = notifier.send_text("hello").await.unwrap_err();
    assert!(error.contains("disabled"), "{error}");
}

struct Fixture {
    _dir: TempDir,
    store: Store,
    events: EventBus,
    api: Arc<FakeApi>,
    state: Arc<MemoryNotificationState>,
    account: AccountId,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let key = MasterKey::load_or_create(MasterKeySource::File(&dir.path().join("master.key")))
        .expect("master key");
    let store = Store::open(&dir.path().join("onebridge.db"), key).expect("store");
    store
        .set_setting("telegram", &json!({"enabled": true, "chat_id": "42"}))
        .expect("telegram setting");
    store
        .set_secret_setting("telegram.bot_token", &Secret::new(b"123:abc".to_vec()))
        .expect("token");
    let account = store
        .upsert_account(NewAccount {
            provider: "freepi".to_string(),
            name: "primary".to_string(),
            identity: None,
            label: None,
            group: None,
            plan: None,
            proxy_url: None,
            secret: Secret::new(b"session".to_vec()),
            meta: json!({}),
        })
        .expect("account");
    Fixture {
        _dir: dir,
        store: store.clone(),
        events: EventBus::new(store, 64),
        api: Arc::new(FakeApi::default()),
        state: Arc::new(MemoryNotificationState::new()),
        account,
    }
}

fn notifier(fixture: &Fixture) -> Notifier {
    Notifier::new(
        fixture.store.clone(),
        fixture.events.clone(),
        fixture.api.clone(),
        fixture.state.clone(),
    )
}

fn status_event(account: &AccountId, to: &str, reason: &str) -> Event {
    Event {
        ts_ms: now_ms(),
        level: Level::Warn,
        kind: "account.status".to_string(),
        provider: Some("freepi".to_string()),
        account_id: Some(account.clone()),
        request_id: None,
        message: "account changed".to_string(),
        data: json!({"from": "active", "to": to, "reason": reason}),
    }
}

#[tokio::test]
async fn cooldown_event_sends_once_per_window() {
    let fixture = fixture();
    let notifier = notifier(&fixture);
    let event = status_event(&fixture.account, "cooling", "rate_limited");
    notifier.handle(&event).await;
    notifier.handle(&event).await;
    let sent = fixture.api.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].0, "42");
    assert!(sent[0].1.contains("primary"), "{}", sent[0].1);
    assert!(sent[0].1.contains("cooling"), "{}", sent[0].1);
    assert!(
        fixture
            .state
            .sent_at(&format!("acct:cooldown24h:{}", fixture.account.0))
            .is_some()
    );
}

#[tokio::test]
async fn tos_and_review_use_their_own_keys() {
    let fixture = fixture();
    let notifier = notifier(&fixture);
    notifier
        .handle(&status_event(
            &fixture.account,
            "quarantined",
            "upstream_account_banned",
        ))
        .await;
    notifier
        .handle(&status_event(
            &fixture.account,
            "degraded",
            "account_review",
        ))
        .await;
    assert_eq!(fixture.api.sent().len(), 2);
    let keys = |needle: &str| {
        fixture
            .state
            .sent_at(&format!("{needle}:{}", fixture.account.0))
            .is_some()
    };
    assert!(keys("acct:tos_ban"));
    assert!(keys("acct:review"));
}

#[tokio::test]
async fn catalog_diff_is_one_summary_per_sync() {
    let fixture = fixture();
    let notifier = notifier(&fixture);
    let event = Event {
        ts_ms: now_ms(),
        level: Level::Info,
        kind: "catalog.changed".to_string(),
        provider: Some("freepi".to_string()),
        account_id: None,
        request_id: None,
        message: "catalog".to_string(),
        data: json!({"provider": "freepi", "added": 2, "removed": 1}),
    };
    // Level::Info is skipped by the worker's own filter only for account status; catalog
    // diffs are emitted at Info, so the filter must not drop them.
    notifier.handle(&event).await;
    notifier.handle(&event).await;
    let sent = fixture.api.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].1.contains("2"), "{}", sent[0].1);
    assert!(sent[0].1.contains("1"), "{}", sent[0].1);
}

#[tokio::test]
async fn quota_below_threshold_sends_once() {
    let fixture = fixture();
    fixture
        .store
        .save_quota(
            &fixture.account,
            &Quota {
                buckets: vec![QuotaBucket {
                    bucket: "5h".to_string(),
                    group: None,
                    remaining: 0.05,
                    total: None,
                    reset_at_ms: Some(now_ms() + 3_600_000),
                    synthetic: false,
                }],
            },
        )
        .expect("quota");
    let notifier = notifier(&fixture);
    notifier.scan_quotas().await;
    notifier.scan_quotas().await;
    let sent = fixture.api.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].1.contains("5%"), "{}", sent[0].1);
    assert!(sent[0].1.contains("5h"), "{}", sent[0].1);
}

#[tokio::test]
async fn quota_above_threshold_sends_nothing() {
    let fixture = fixture();
    fixture
        .store
        .save_quota(
            &fixture.account,
            &Quota {
                buckets: vec![QuotaBucket {
                    bucket: "5h".to_string(),
                    group: None,
                    remaining: 0.80,
                    total: None,
                    reset_at_ms: None,
                    synthetic: false,
                }],
            },
        )
        .expect("quota");
    notifier(&fixture).scan_quotas().await;
    assert!(fixture.api.sent().is_empty());
}

#[tokio::test]
async fn disabled_setting_sends_nothing() {
    let fixture = fixture();
    fixture
        .store
        .set_setting("telegram", &json!({"enabled": false, "chat_id": "42"}))
        .expect("setting");
    notifier(&fixture)
        .handle(&status_event(&fixture.account, "cooling", "rate_limited"))
        .await;
    assert!(fixture.api.sent().is_empty());
}

#[tokio::test]
async fn missing_token_sends_nothing() {
    let fixture = fixture();
    fixture
        .store
        .set_setting("telegram", &json!({"enabled": true, "chat_id": "42"}))
        .expect("setting");
    // A fresh store without the sealed token: no send, no panic.
    let dir = tempfile::tempdir().expect("tempdir");
    let key = MasterKey::load_or_create(MasterKeySource::File(&dir.path().join("master.key")))
        .expect("master key");
    let store = Store::open(&dir.path().join("onebridge.db"), key).expect("store");
    let api = Arc::new(FakeApi::default());
    let notifier = Notifier::new(
        store.clone(),
        fixture.events.clone(),
        api.clone(),
        Arc::new(MemoryNotificationState::new()),
    );
    // The fixture's account lives in another store, so the event still maps by id.
    notifier
        .handle(&status_event(&fixture.account, "cooling", "rate_limited"))
        .await;
    assert!(api.sent().is_empty());
}

#[tokio::test]
async fn rate_limit_is_retried_once() {
    let fixture = fixture();
    *fixture
        .api
        .fail_once
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = Some(TelegramError::RateLimited(0));
    notifier(&fixture)
        .handle(&status_event(&fixture.account, "cooling", "rate_limited"))
        .await;
    assert_eq!(fixture.api.attempts(), 2);
    assert_eq!(fixture.api.sent().len(), 1);
}

#[tokio::test]
async fn a_failure_is_not_retried_in_a_loop() {
    let fixture = fixture();
    *fixture
        .api
        .fail
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = Some(TelegramError::Rejected(500));
    notifier(&fixture)
        .handle(&status_event(&fixture.account, "cooling", "rate_limited"))
        .await;
    assert_eq!(fixture.api.attempts(), 1);
    assert!(fixture.api.sent().is_empty());
}

#[test]
fn dedupe_window_is_one_hour() {
    let state = MemoryNotificationState::new();
    assert!(state.claim("acct:cooldown24h:a", 1_000));
    assert!(!state.claim("acct:cooldown24h:a", 1_000 + 30 * 60 * 1_000));
    assert!(state.claim("acct:cooldown24h:a", 1_000 + 61 * 60 * 1_000));
}

#[tokio::test]
async fn worker_reads_the_event_bus() {
    let fixture = fixture();
    // A second active account keeps the derived provider health at "limited", so this test
    // counts the cooling message alone; provider:down has its own test.
    fixture
        .store
        .upsert_account(NewAccount {
            provider: "freepi".to_string(),
            name: "secondary".to_string(),
            identity: None,
            label: None,
            group: None,
            plan: None,
            proxy_url: None,
            secret: Secret::new(b"session-2".to_vec()),
            meta: json!({}),
        })
        .expect("second account");
    let notifier = notifier(&fixture);
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let worker = tokio::spawn(notifier.run(stop_rx));
    // The worker subscribes when its future first runs; keep emitting until it has consumed
    // one. Dedupe keeps the repeats from turning into extra messages.
    let mut waited = 0;
    while fixture.api.sent().is_empty() && waited < 200 {
        fixture
            .events
            .emit(status_event(&fixture.account, "cooling", "rate_limited"));
        tokio::time::sleep(Duration::from_millis(10)).await;
        waited += 1;
    }
    assert_eq!(
        fixture.api.sent().len(),
        1,
        "the worker must consume the bus exactly once"
    );
    let _ = stop_tx.send(true);
    worker.await.expect("worker exits");
}

#[tokio::test]
async fn html_special_characters_are_escaped() {
    let fixture = fixture();
    fixture
        .store
        .upsert_account(NewAccount {
            provider: "freepi".to_string(),
            name: "<b>bad&name</b>".to_string(),
            identity: None,
            label: None,
            group: None,
            plan: None,
            proxy_url: None,
            secret: Secret::new(b"session".to_vec()),
            meta: json!({}),
        })
        .expect("account");
    let accounts = fixture.store.list_accounts().expect("accounts");
    let evil = accounts
        .iter()
        .find(|account| account.name.contains("bad"))
        .expect("account")
        .id
        .clone();
    notifier(&fixture)
        .handle(&status_event(&evil, "cooling", "rate_limited"))
        .await;
    let sent = fixture.api.sent();
    assert_eq!(sent.len(), 1);
    assert!(
        sent[0].1.contains("&lt;b&gt;bad&amp;name&lt;/b&gt;"),
        "{}",
        sent[0].1
    );
    assert!(!sent[0].1.contains("<b>bad"), "{}", sent[0].1);
}

#[test]
fn long_messages_are_truncated() {
    let text = truncate("x".repeat(MAX_MESSAGE_CHARS + 50));
    assert_eq!(text.chars().count(), MAX_MESSAGE_CHARS);
    assert!(text.ends_with('…'));
}

#[test]
fn truncation_never_leaves_an_unclosed_tag() {
    let text = truncate(format!(
        "{}{}",
        "x".repeat(MAX_MESSAGE_CHARS - 2),
        "<b>tail"
    ));
    assert!(!text.contains('<'), "{text}");
    assert_eq!(text.chars().count(), MAX_MESSAGE_CHARS - 1);
}

#[test]
fn telegram_errors_never_show_the_url_or_token() {
    for error in [
        TelegramError::Transport,
        TelegramError::Unauthorized,
        TelegramError::Rejected(500),
        TelegramError::RateLimited(3),
    ] {
        let text = error.to_string();
        assert!(!text.contains("123:abc"), "{text}");
        assert!(!text.contains("api.telegram.org"), "{text}");
    }
}

#[tokio::test]
async fn provider_down_pool_eta_and_backup_failure_use_their_own_keys() {
    let fixture = fixture();
    let notifier = notifier(&fixture);
    let down = |health: &str| Event {
        ts_ms: now_ms(),
        level: Level::Error,
        kind: "provider.health".to_string(),
        provider: Some("freepi".to_string()),
        account_id: None,
        request_id: None,
        message: format!("provider freepi is {health}"),
        data: json!({"id": "freepi", "health": health}),
    };
    // Only the transition into down alerts; a repeated down event is quiet.
    notifier.handle(&down("healthy")).await;
    notifier.handle(&down("down")).await;
    notifier.handle(&down("down")).await;
    assert_eq!(fixture.api.sent().len(), 1, "{:?}", fixture.api.sent());
    assert!(fixture.api.sent()[0].1.contains("freepi"));
    assert!(fixture.state.sent_at("provider:down:freepi").is_some());

    let eta = Event {
        ts_ms: now_ms(),
        level: Level::Warn,
        kind: "provider.pool_eta".to_string(),
        provider: Some("gemini".to_string()),
        account_id: None,
        request_id: None,
        message: "pool gemini is running dry".to_string(),
        // Half a minute past 20m, so the clock moving on before the message is built
        // cannot turn "20m" into "19m".
        data: json!({"provider": "gemini", "eta_ms": now_ms() + 20 * 60_000 + 30_000}),
    };
    notifier.handle(&eta).await;
    assert_eq!(fixture.api.sent().len(), 2);
    assert!(fixture.state.sent_at("pool:eta:gemini").is_some());
    assert!(
        fixture.api.sent()[1].1.contains("20m"),
        "{:?}",
        fixture.api.sent()
    );

    let backup = Event {
        ts_ms: now_ms(),
        level: Level::Error,
        kind: "job.failed".to_string(),
        provider: None,
        account_id: None,
        request_id: None,
        message: "backup: failed: disk full".to_string(),
        data: json!({"job": "backup"}),
    };
    notifier.handle(&backup).await;
    assert_eq!(fixture.api.sent().len(), 3);
    assert!(fixture.state.sent_at("backup:failed").is_some());
    assert!(
        fixture.api.sent()[2].1.contains("disk full"),
        "{:?}",
        fixture.api.sent()
    );

    // Other job failures are not backup alerts.
    let rollup = Event {
        data: json!({"job": "rollup"}),
        kind: "job.failed".to_string(),
        ..backup.clone()
    };
    notifier.handle(&rollup).await;
    assert_eq!(fixture.api.sent().len(), 3);
}

/// Round 6: an Antigravity lane pause (ToS flag or verification demand) reaches Telegram once
/// and tells the owner that only they can turn the lane back on.
#[tokio::test]
async fn an_antigravity_lane_pause_alerts_once() {
    let fixture = fixture();
    let notifier = notifier(&fixture);
    let paused = Event {
        ts_ms: now_ms(),
        level: Level::Error,
        kind: "provider.lane_paused".to_string(),
        provider: Some("antigravity".to_string()),
        account_id: Some(fixture.account.clone()),
        request_id: None,
        message: "the antigravity lane is paused".to_string(),
        data: json!({"provider": "antigravity", "code": "VALIDATION_REQUIRED"}),
    };
    notifier.handle(&paused).await;
    notifier.handle(&paused).await;
    let sent = fixture.api.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].1.contains("antigravity"), "{}", sent[0].1);
    assert!(sent[0].1.contains("VALIDATION_REQUIRED"), "{}", sent[0].1);
    assert!(sent[0].1.contains("primary"), "{}", sent[0].1);
    assert!(fixture.state.sent_at("lane:paused:antigravity").is_some());
}

/// v0.1.21: each trigger obeys its own `telegram.events` flag; a missing flag stays on.
#[tokio::test]
async fn each_trigger_obeys_its_event_flag_and_a_missing_flag_stays_on() {
    let fixture = fixture();
    fixture
        .store
        .save_quota(
            &fixture.account,
            &Quota {
                buckets: vec![QuotaBucket {
                    bucket: "5h".to_string(),
                    group: None,
                    remaining: 0.05,
                    total: None,
                    reset_at_ms: None,
                    synthetic: false,
                }],
            },
        )
        .expect("quota");
    let event = |kind: &str, data: serde_json::Value| Event {
        ts_ms: now_ms(),
        level: Level::Warn,
        kind: kind.to_string(),
        provider: Some("freepi".to_string()),
        account_id: None,
        request_id: None,
        message: "backup: failed".to_string(),
        data,
    };
    let triggers = [
        event("provider.health", json!({"id": "freepi", "health": "down"})),
        event(
            "provider.pool_eta",
            json!({"provider": "freepi", "eta_ms": now_ms() + 600_000}),
        ),
        event(
            "catalog.changed",
            json!({"provider": "freepi", "added": 1, "removed": 0}),
        ),
        event("job.failed", json!({"job": "backup"})),
    ];

    // Every flag off: nothing is sent, the quota scan included.
    fixture
        .store
        .set_setting(
            "telegram",
            &json!({"enabled": true, "chat_id": "42", "events": {
                "quota_low": false, "provider_down": false, "pool_eta": false,
                "new_models": false, "backup_failed": false,
            }}),
        )
        .expect("setting");
    let quiet = notifier(&fixture);
    quiet.scan_quotas().await;
    for trigger in &triggers {
        quiet.handle(trigger).await;
    }
    assert!(fixture.api.sent().is_empty(), "{:?}", fixture.api.sent());

    // An `events` object without the flags keeps today's behaviour: every trigger sends.
    fixture
        .store
        .set_setting(
            "telegram",
            &json!({"enabled": true, "chat_id": "42", "events": {}}),
        )
        .expect("setting");
    let fresh = Fixture {
        state: Arc::new(MemoryNotificationState::new()),
        ..fixture
    };
    let loud = notifier(&fresh);
    loud.scan_quotas().await;
    for trigger in &triggers {
        loud.handle(trigger).await;
    }
    assert_eq!(fresh.api.sent().len(), 5, "{:?}", fresh.api.sent());
}
