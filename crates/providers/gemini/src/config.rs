//! Endpoints, timings and build labels. All values are data so a moved upstream or build
//! label can be followed without a rebuild (PRD §5.6, §11).

use std::time::Duration;

#[derive(Clone, Debug)]
pub struct GeminiConfig {
    /// `https://gemini.google.com` in production; the fake upstream's base URL in tests.
    pub base_url: String,
    /// `https://accounts.google.com` in production.
    pub accounts_base_url: String,
    pub app_path: String,
    pub stream_path: String,
    pub batch_path: String,
    pub graphql_path: String,
    /// Image upload origins. Tests point these at the fake upstream.
    pub upload_url: String,
    pub upload_resumable_url: String,
    /// Optional CDN/mirror used instead of the Google media host. Tests point it at the fake
    /// upstream; production keeps `None` and downloads from the generated URL.
    pub media_base_url: Option<String>,
    /// Async video generation polling (`hNvQHb`); 0 attempts disables it.
    pub video_poll_attempts: usize,
    pub video_poll_interval: Duration,
    pub rotate_post_url: String,
    pub rotate_page_url: String,
    /// Fallback build label when `/app` does not expose `cfb2h`.
    pub default_bl: String,
    pub locale: String,
    /// gsb refreshes the SNlM0e token every 20 minutes (`client.go:42`).
    pub bootstrap_ttl: Duration,
    /// gsb caches the model catalog for 10 minutes (`client.go:41`).
    pub catalog_ttl: Duration,
    /// How often the warm job runs. It renews a token or catalog once its age passes the TTL
    /// minus two of these intervals, so a request never finds either expired.
    pub warm_every: Duration,
    pub header_timeout: Duration,
    pub idle_timeout: Duration,
    /// gsb's no-frame watchdog for a StreamGenerate that never yields a candidate.
    pub no_frame_timeout: Duration,
    pub rotate_timeout: Duration,
    pub max_bootstrap_redirects: u8,
    /// gsb keeps a continuation for 30 minutes and at most 256 conversations.
    pub session_ttl: Duration,
    pub session_max_entries: usize,
    /// Optional deterministic starting `_reqid` counter for tests. Production uses `None`,
    /// which seeds each account randomly in `100_000..900_000` and increments by `+100_000`
    /// per RPC, matching gsb `client.go:141,1672`.
    pub initial_req_id: Option<i64>,
}

impl Default for GeminiConfig {
    fn default() -> Self {
        Self {
            base_url: "https://gemini.google.com".to_string(),
            accounts_base_url: "https://accounts.google.com".to_string(),
            app_path: "/app".to_string(),
            stream_path: "/_/BardChatUi/data/assistant.lamda.BardFrontendService/StreamGenerate"
                .to_string(),
            batch_path: "/_/BardChatUi/data/batchexecute".to_string(),
            graphql_path: "/_/BardChatUi/graphql/schemas/GEMINI_WEB_GRAPHQL/executeQuery"
                .to_string(),
            upload_url: "https://content-push.googleapis.com/upload".to_string(),
            upload_resumable_url: "https://push.clients6.google.com/upload/".to_string(),
            media_base_url: None,
            video_poll_attempts: 45,
            video_poll_interval: Duration::from_secs(4),
            rotate_post_url: crate::rotate::ROTATE_POST_URL.to_string(),
            rotate_page_url: crate::rotate::ROTATE_PAGE_URL.to_string(),
            // gsb `DefaultBL` (`client.go:36`).
            default_bl: "boq_assistant-bard-web-server_20260415.09_p0".to_string(),
            locale: "en".to_string(),
            bootstrap_ttl: Duration::from_secs(20 * 60),
            catalog_ttl: Duration::from_secs(10 * 60),
            warm_every: Duration::from_secs(5 * 60),
            header_timeout: Duration::from_secs(30),
            idle_timeout: Duration::from_secs(120),
            no_frame_timeout: Duration::from_secs(180),
            rotate_timeout: Duration::from_secs(20),
            max_bootstrap_redirects: 4,
            session_ttl: Duration::from_secs(30 * 60),
            session_max_entries: 256,
            initial_req_id: None,
        }
    }
}

impl GeminiConfig {
    pub fn app_url(&self, auth_user: u32) -> String {
        if auth_user > 0 {
            format!("{}/u/{auth_user}{}", self.base_url, self.app_path)
        } else {
            format!("{}{}", self.base_url, self.app_path)
        }
    }

    pub fn stream_url(&self) -> String {
        format!("{}{}", self.base_url, self.stream_path)
    }

    pub fn batch_url(&self) -> String {
        format!("{}{}", self.base_url, self.batch_path)
    }

    pub fn graphql_url(&self) -> String {
        format!("{}{}", self.base_url, self.graphql_path)
    }

    pub fn source_path(&self, auth_user: u32) -> String {
        if auth_user > 0 {
            format!("/u/{auth_user}{}", self.app_path)
        } else {
            self.app_path.clone()
        }
    }
}
