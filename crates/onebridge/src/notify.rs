//! Telegram notifications (PRD §5.10, §13.10).
//!
//! One event-driven worker reads the in-process event bus and sends a Telegram message for the
//! events that need a human: a 24-hour account cooldown, a terms-of-service flag, an account
//! review, a catalog diff, and a quota bucket under the low threshold. The same `event_key`
//! never produces more than one message inside an hour.
//!
//! The HTTP call and the dedupe store sit behind traits, so the worker is tested with a fake
//! Telegram and an in-memory dedupe; the binary installs the real HTTP client and the
//! setting-backed store. A failed send is logged once and never retried in a tight loop.

use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use ob_core::{Event, Level};
use ob_server::EventBus;
use ob_store::Store;
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};

/// Telegram answers slowly at times; a hung call must not stop the worker.
pub const SEND_TIMEOUT: Duration = Duration::from_secs(5);
/// Dedupe window per `event_key` (PRD §5.10). Production dedupe lives in
/// `Store::notification_claim`; this copy keeps the in-memory test state honest.
#[cfg(test)]
pub const DEDUPE_WINDOW_MS: i64 = 60 * 60 * 1_000;
/// How often quotas are examined for the `quota:low` trigger. Events do not carry quota
/// updates today, so the worker reads the store snapshot on this interval.
pub const QUOTA_SCAN_INTERVAL: Duration = Duration::from_secs(60);
/// Telegram caps a message at 4096 characters; keep a margin for the HTML entities.
const MAX_MESSAGE_CHARS: usize = 3_500;

// -----------------------------------------------------------------------------------------
// Traits
// -----------------------------------------------------------------------------------------

/// The Telegram Bot API, behind a trait so tests never touch the network.
#[async_trait]
pub trait TelegramApi: Send + Sync {
    /// `POST https://api.telegram.org/bot<token>/sendMessage` with `parse_mode: HTML`.
    async fn send(&self, token: &str, chat_id: &str, text: &str) -> Result<(), TelegramError>;
}

/// Failures never carry the request URL: it contains the bot token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TelegramError {
    /// The request could not be sent or the connection dropped.
    Transport,
    /// Telegram refused the token.
    Unauthorized,
    /// Another non-success answer.
    Rejected(u16),
    /// HTTP 429; the value is Telegram's `retry_after` in seconds.
    RateLimited(u64),
}

impl fmt::Display for TelegramError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport => write!(f, "telegram request failed"),
            Self::Unauthorized => write!(f, "telegram rejected the bot token"),
            Self::Rejected(status) => write!(f, "telegram answered {status}"),
            Self::RateLimited(after) => write!(f, "telegram rate limited for {after}s"),
        }
    }
}

/// Persistent dedupe. `claim` returns `true` only when the caller may send and records the
/// send time; the next claim inside [`DEDUPE_WINDOW_MS`] returns `false`.
pub trait NotificationState: Send + Sync {
    fn claim(&self, event_key: &str, now_ms: i64) -> bool;
}

// -----------------------------------------------------------------------------------------
// Telegram HTTP
// -----------------------------------------------------------------------------------------

/// The real Bot API client. Every error is mapped to [`TelegramError`] without the URL, so a
/// log line can never contain the bot token (PRD §5.10).
pub struct HttpTelegram {
    client: reqwest::Client,
}

impl HttpTelegram {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .timeout(SEND_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { client }
    }
}

impl Default for HttpTelegram {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl TelegramApi for HttpTelegram {
    async fn send(&self, token: &str, chat_id: &str, text: &str) -> Result<(), TelegramError> {
        let url = format!("https://api.telegram.org/bot{token}/sendMessage");
        let response = self
            .client
            .post(url)
            .json(&json!({
                "chat_id": chat_id,
                "text": text,
                "parse_mode": "HTML",
                "disable_web_page_preview": true,
            }))
            .send()
            .await
            .map_err(|_| TelegramError::Transport)?;
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            let retry_after = response
                .json::<Value>()
                .await
                .ok()
                .and_then(|value| {
                    value
                        .pointer("/parameters/retry_after")
                        .and_then(Value::as_u64)
                })
                .unwrap_or(5);
            return Err(TelegramError::RateLimited(retry_after));
        }
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(TelegramError::Unauthorized);
        }
        Err(TelegramError::Rejected(status.as_u16()))
    }
}

// -----------------------------------------------------------------------------------------
// Dedupe state
// -----------------------------------------------------------------------------------------

/// Dedupe over the `notification_state` table. The one statement inside
/// `Store::notification_claim` makes concurrent workers agree on a single send.
#[derive(Clone)]
pub struct StoreNotificationState {
    store: Store,
}

impl StoreNotificationState {
    pub fn new(store: Store) -> Self {
        Self { store }
    }
}

impl NotificationState for StoreNotificationState {
    fn claim(&self, event_key: &str, now_ms: i64) -> bool {
        // Fail closed: if the claim cannot be recorded, a duplicate would be worse than a
        // skipped alert that the next event retries.
        match self.store.notification_claim(event_key, now_ms) {
            Ok(claimed) => claimed,
            Err(error) => {
                tracing::warn!(event_key, error = %error, "notification state write failed");
                false
            }
        }
    }
}

/// In-memory dedupe used by the tests.
#[cfg(test)]
#[derive(Default)]
pub struct MemoryNotificationState {
    sent: Mutex<HashMap<String, i64>>,
}

#[cfg(test)]
impl MemoryNotificationState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn sent_at(&self, event_key: &str) -> Option<i64> {
        self.sent
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(event_key)
            .copied()
    }
}

#[cfg(test)]
impl NotificationState for MemoryNotificationState {
    fn claim(&self, event_key: &str, now_ms: i64) -> bool {
        let mut sent = self
            .sent
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if sent
            .get(event_key)
            .is_some_and(|at| now_ms.saturating_sub(*at) < DEDUPE_WINDOW_MS)
        {
            return false;
        }
        sent.insert(event_key.to_string(), now_ms);
        true
    }
}

// -----------------------------------------------------------------------------------------
// The worker
// -----------------------------------------------------------------------------------------

/// Settings the sender needs, read fresh for every message so the dashboard's toggle and
/// token replacement apply without a restart.
struct TelegramSettings {
    token: String,
    chat_id: String,
}

#[derive(Clone)]
pub struct Notifier {
    store: Store,
    events: EventBus,
    api: Arc<dyn TelegramApi>,
    state: Arc<dyn NotificationState>,
    /// Last provider health seen, so `provider:down` alerts only on the transition.
    health: Arc<Mutex<HashMap<String, String>>>,
}

impl Notifier {
    pub fn new(
        store: Store,
        events: EventBus,
        api: Arc<dyn TelegramApi>,
        state: Arc<dyn NotificationState>,
    ) -> Self {
        Self {
            store,
            events,
            api,
            state,
            health: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Runs until `shutdown` flips. A lagged bus only skips events; it never stops the loop.
    pub async fn run(self, mut shutdown: watch::Receiver<bool>) {
        let mut events = self.events.subscribe();
        let mut ticker = tokio::time::interval(QUOTA_SCAN_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = shutdown.changed() => return,
                received = events.recv() => match received {
                    Ok(event) => self.handle(&event).await,
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(skipped, "telegram notifier lagged behind the event bus");
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                },
                _ = ticker.tick() => self.scan_quotas().await,
            }
        }
    }

    /// One event in, at most one message out.
    pub async fn handle(&self, event: &Event) {
        let Some((event_key, text)) = self.message_for(event) else {
            return;
        };
        self.deliver(&event_key, text).await;
    }

    fn message_for(&self, event: &Event) -> Option<(String, String)> {
        let (flag, message) = match event.kind.as_str() {
            "account.status" => (None, self.account_message(event)),
            "catalog.changed" => (Some("new_models"), self.catalog_message(event)),
            // Built even when the flag is off: it keeps the last health per provider, so
            // turning the flag on later does not alert on a provider that was already down.
            "provider.health" => (Some("provider_down"), self.provider_health_message(event)),
            "provider.pool_eta" => (Some("pool_eta"), self.pool_eta_message(event)),
            "job.failed" => (Some("backup_failed"), self.job_failed_message(event)),
            "provider.lane_paused" => (None, self.lane_paused_message(event)),
            _ => return None,
        };
        match flag {
            Some(flag) if !self.event_enabled(flag) => None,
            _ => message,
        }
    }

    /// `telegram.events.<flag>` from the dashboard; a missing flag is on, so a setting
    /// written before the toggles existed keeps sending every alert.
    fn event_enabled(&self, flag: &str) -> bool {
        self.store
            .setting("telegram")
            .ok()
            .flatten()
            .and_then(|value| value.get("events")?.get(flag)?.as_bool())
            .unwrap_or(true)
    }

    fn account_message(&self, event: &Event) -> Option<(String, String)> {
        if matches!(event.level, Level::Info) {
            return None;
        }
        let account = event.account_id.as_ref()?.0.clone();
        let status = event.data.get("to").and_then(Value::as_str).unwrap_or("");
        let reason = event
            .data
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("");
        let name = self.account_name(&account);
        let provider = escape(event.provider.as_deref().unwrap_or("unknown"));
        let name = escape(&name);
        let reason = escape(reason);
        let (key, headline) = if status == "cooling" {
            (
                format!("acct:cooldown24h:{account}"),
                format!("account <b>{name}</b> ({provider}) is cooling for 24 hours"),
            )
        } else if status == "quarantined" || reason == "upstream_account_banned" {
            (
                format!("acct:tos_ban:{account}"),
                format!(
                    "account <b>{name}</b> ({provider}) is quarantined after a terms-of-service \
                     flag; only you can clear it in the dashboard"
                ),
            )
        } else if reason.contains("review") {
            (
                format!("acct:review:{account}"),
                format!("account <b>{name}</b> ({provider}) needs a review"),
            )
        } else {
            return None;
        };
        Some((key, message(&headline, Some(&reason))))
    }

    fn catalog_message(&self, event: &Event) -> Option<(String, String)> {
        let provider = event.provider.clone().or_else(|| {
            event
                .data
                .get("provider")
                .and_then(Value::as_str)
                .map(str::to_string)
        })?;
        let added = event.data.get("added").and_then(Value::as_u64).unwrap_or(0);
        let removed = event
            .data
            .get("removed")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if added == 0 && removed == 0 {
            return None;
        }
        Some((
            format!("catalog:diff:{provider}"),
            message(
                &format!(
                    "catalog <b>{}</b>: <b>{added}</b> new, <b>{removed}</b> gone",
                    escape(&provider)
                ),
                None,
            ),
        ))
    }

    /// A provider that just turned down. A repeated `down` event stays quiet; recovery
    /// clears the remembered state so the next failure alerts again.
    fn provider_health_message(&self, event: &Event) -> Option<(String, String)> {
        let provider = event
            .data
            .get("id")
            .and_then(Value::as_str)
            .or(event.provider.as_deref())?
            .to_string();
        let health = event.data.get("health").and_then(Value::as_str)?;
        let previous = self
            .health
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(provider.clone(), health.to_string());
        if health != "down" || previous.as_deref() == Some("down") {
            return None;
        }
        Some((
            format!("provider:down:{provider}"),
            message(
                &format!("provider <b>{}</b> is down", escape(&provider)),
                event.data.get("reason").and_then(Value::as_str),
            ),
        ))
    }

    /// The whole pool of one provider is forecast to run dry within the hour (PRD §5.16).
    fn pool_eta_message(&self, event: &Event) -> Option<(String, String)> {
        let provider = event
            .data
            .get("provider")
            .and_then(Value::as_str)
            .or(event.provider.as_deref())?
            .to_string();
        let eta_ms = event.data.get("eta_ms").and_then(Value::as_i64)?;
        Some((
            format!("pool:eta:{provider}"),
            message(
                &format!(
                    "pool <b>{}</b> is forecast to run dry in <b>{}</b>",
                    escape(&provider),
                    until(eta_ms)
                ),
                None,
            ),
        ))
    }

    /// A whole lane paused after a ban signal on one account (round 6, Antigravity). It stays
    /// paused until the owner turns the lane back on, so one message per hour at most.
    fn lane_paused_message(&self, event: &Event) -> Option<(String, String)> {
        let provider = event
            .data
            .get("provider")
            .and_then(Value::as_str)
            .or(event.provider.as_deref())?
            .to_string();
        let code = event.data.get("code").and_then(Value::as_str).unwrap_or("");
        let account = event
            .account_id
            .as_ref()
            .map(|id| self.account_name(&id.0))
            .unwrap_or_default();
        Some((
            format!("lane:paused:{provider}"),
            message(
                &format!(
                    "lane <b>{}</b> is paused after <b>{}</b> on account <b>{}</b>; no account \
                     of this lane is used until you turn the lane back on in the dashboard",
                    escape(&provider),
                    escape(code),
                    escape(&account)
                ),
                None,
            ),
        ))
    }

    /// The nightly backup failed; its `VACUUM INTO`, integrity check or upload did not finish.
    fn job_failed_message(&self, event: &Event) -> Option<(String, String)> {
        if event.data.get("job").and_then(Value::as_str) != Some("backup") {
            return None;
        }
        Some((
            "backup:failed".to_string(),
            message(
                "the database backup failed",
                Some(&escape(event.message.as_str())),
            ),
        ))
    }

    /// A quota bucket at or under the configured percentage. Reads the store snapshot, so it
    /// works today even though no provider emits quota events.
    pub async fn scan_quotas(&self) {
        if self.settings().is_none() || !self.event_enabled("quota_low") {
            return;
        }
        let threshold = self
            .store
            .setting("telegram")
            .ok()
            .flatten()
            .and_then(|value| value.get("quota_low_percent").and_then(Value::as_f64))
            .or_else(|| {
                self.store
                    .setting("telegram.quota_low_percent")
                    .ok()
                    .flatten()
                    .and_then(|value| value.as_f64())
            })
            .unwrap_or(10.0)
            / 100.0;
        let accounts = match self.store.list_accounts() {
            Ok(accounts) => accounts,
            Err(error) => {
                tracing::warn!(error = %error, "quota scan: accounts failed");
                return;
            }
        };
        let quotas = match self.store.quotas() {
            Ok(quotas) => quotas,
            Err(error) => {
                tracing::warn!(error = %error, "quota scan: quotas failed");
                return;
            }
        };
        for (id, quota) in quotas {
            let Some(account) = accounts.iter().find(|account| account.id == id) else {
                continue;
            };
            for bucket in quota.buckets.iter().filter(|bucket| !bucket.synthetic) {
                if bucket.remaining > threshold {
                    continue;
                }
                let key = format!("quota:low:{}:{}", id.0, bucket.bucket);
                let reset = bucket
                    .reset_at_ms
                    .map(|reset| format!(", resets in {}", until(reset)))
                    .unwrap_or_default();
                let text = message(
                    &format!(
                        "account <b>{}</b> ({}) bucket <b>{}</b> is at <b>{:.0}%</b> remaining \
                         (threshold {:.0}%){}",
                        escape(&account.name),
                        escape(&account.provider),
                        escape(&bucket.bucket),
                        bucket.remaining * 100.0,
                        threshold * 100.0,
                        reset
                    ),
                    None,
                );
                self.deliver(&key, text).await;
            }
        }
    }

    async fn deliver(&self, event_key: &str, text: String) {
        let Some(settings) = self.settings() else {
            return;
        };
        if !self.state.claim(event_key, crate::notify::now_ms()) {
            return;
        }
        let text = truncate(text);
        if let Err(error) = self.send_with_retry(&settings, &text).await {
            // The error never carries the URL or token (see TelegramError).
            tracing::warn!(event_key, error = %error, "telegram notification failed");
        }
    }

    /// A dashboard `telegram/test`: the same settings, retry and redaction as a real alert,
    /// without the dedupe key (the owner asked for this message).
    pub async fn send_text(&self, text: &str) -> Result<(), String> {
        let settings = self
            .settings()
            .ok_or_else(|| "telegram is disabled or has no bot token".to_string())?;
        self.send_with_retry(&settings, &truncate(text.to_string()))
            .await
            .map_err(|error| error.to_string())
    }

    async fn send_with_retry(
        &self,
        settings: &TelegramSettings,
        text: &str,
    ) -> Result<(), TelegramError> {
        let mut result = self
            .api
            .send(&settings.token, &settings.chat_id, text)
            .await;
        if let Err(TelegramError::RateLimited(retry_after)) = &result {
            // Respect Telegram's retry_after once, bounded so a worker cannot sleep for an
            // hour. A second failure is logged and dropped: dedupe holds the key anyway.
            let wait = Duration::from_secs((*retry_after).min(30));
            tokio::time::sleep(wait).await;
            result = self
                .api
                .send(&settings.token, &settings.chat_id, text)
                .await;
        }
        result
    }

    fn settings(&self) -> Option<TelegramSettings> {
        let value = self.store.setting("telegram").ok().flatten()?;
        if value.get("enabled").and_then(Value::as_bool) != Some(true) {
            return None;
        }
        let chat_id = value
            .get("chat_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|chat| !chat.is_empty())?
            .to_string();
        let token = self
            .store
            .secret_setting("telegram.bot_token")
            .ok()
            .flatten()?
            .expose_str()?
            .to_string();
        Some(TelegramSettings { token, chat_id })
    }

    fn account_name(&self, id: &str) -> String {
        self.store
            .list_accounts()
            .ok()
            .and_then(|accounts| {
                accounts
                    .into_iter()
                    .find(|account| account.id.0 == id)
                    .map(|account| account.name)
            })
            .unwrap_or_else(|| id.to_string())
    }
}

/// The server's `telegram/test` hook. The worker and the endpoint share one HTTP path, so a
/// test message proves the same token, chat id and redaction as a real alert.
impl ob_server::surface::Notifier for Notifier {
    fn send<'a>(&'a self, text: &'a str) -> futures::future::BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { self.send_text(text).await })
    }
}

// -----------------------------------------------------------------------------------------
// Formatting helpers
// -----------------------------------------------------------------------------------------

fn message(headline: &str, detail: Option<&str>) -> String {
    match detail.filter(|detail| !detail.is_empty()) {
        Some(detail) => format!("<b>OneBridge</b>: {headline}\nreason: {detail}"),
        None => format!("<b>OneBridge</b>: {headline}"),
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn truncate(mut text: String) -> String {
    if text.chars().count() <= MAX_MESSAGE_CHARS {
        return text;
    }
    text = text.chars().take(MAX_MESSAGE_CHARS - 1).collect();
    // Telegram's HTML parser rejects an unclosed tag; cut before the dangling one.
    if let Some(last) = text.rfind('<')
        && !text[last..].contains('>')
    {
        text.truncate(last);
    }
    text.push('…');
    text
}

fn until(ts_ms: i64) -> String {
    let left = ts_ms - now_ms();
    if left <= 0 {
        return "now".to_string();
    }
    let minutes = left / 60_000;
    if minutes < 60 {
        return format!("{minutes}m");
    }
    let hours = minutes / 60;
    if hours < 48 {
        return format!("{hours}h");
    }
    format!("{}d", hours / 24)
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;
