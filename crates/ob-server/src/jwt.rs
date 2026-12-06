//! Cloudflare Access JWT validation (PRD §8): RS256 against the team's JWK set, `aud` and
//! issuer pinned, expiry enforced. Keys are cached for an hour; an unknown `kid` triggers a
//! refetch at most once a minute so a bad token cannot hammer Cloudflare.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use jsonwebtoken::{
    Algorithm, DecodingKey, Validation, decode, decode_header,
    jwk::{Jwk, JwkSet},
};
use serde_json::Value;
use tokio::sync::Mutex;

use crate::CfAccess;

const CACHE_TTL: Duration = Duration::from_secs(60 * 60);
const MIN_REFETCH: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub(crate) struct Validator {
    config: Option<CfAccess>,
    http: Option<reqwest::Client>,
    fixed: Option<Arc<JwkSet>>,
    cache: Arc<Mutex<Cache>>,
}

#[derive(Default)]
struct Cache {
    set: Option<JwkSet>,
    fetched_at: Option<Instant>,
    attempted_at: Option<Instant>,
}

/// jsonwebtoken 12 needs one process-wide crypto backend when both `rust_crypto` and
/// `aws_lc_rs` end up enabled (rustls pulls the latter in). Pick the pure-Rust one.
fn install_crypto() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = jsonwebtoken::crypto::rust_crypto::DEFAULT_PROVIDER.install_default();
    });
}

impl Validator {
    pub(crate) fn new(config: Option<&CfAccess>) -> Self {
        install_crypto();
        // A failed client build (TLS init) leaves `http` empty: every tunneled request is then
        // rejected, which is fail-closed, and the error is reported once at construction.
        let http = match reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
        {
            Ok(client) => Some(client),
            Err(error) => {
                tracing::error!(error = %error, "cannot build Cloudflare Access JWKS client");
                None
            }
        };
        Self {
            config: config.cloned(),
            http,
            fixed: None,
            cache: Arc::new(Mutex::new(Cache::default())),
        }
    }

    #[cfg(test)]
    pub(crate) fn fixed(config: &CfAccess, set: JwkSet) -> Self {
        install_crypto();
        Self {
            config: Some(config.clone()),
            http: None,
            fixed: Some(Arc::new(set)),
            cache: Arc::new(Mutex::new(Cache::default())),
        }
    }

    pub(crate) async fn validate(&self, token: &str) -> bool {
        let Some(config) = &self.config else {
            return false;
        };
        let Ok(header) = decode_header(token) else {
            return false;
        };
        if header.alg != Algorithm::RS256 {
            return false;
        }
        let Some(jwk) = self.key(header.kid.as_deref()).await else {
            tracing::warn!("no Cloudflare Access key matches the assertion");
            return false;
        };
        let Ok(key) = DecodingKey::from_jwk(&jwk) else {
            return false;
        };
        let mut validation = Validation::new(Algorithm::RS256);
        // Allow a little clock skew, never enough to keep an expired assertion alive.
        validation.leeway = 30;
        validation.set_audience(&[config.aud.as_str()]);
        validation.set_issuer(&[issuer(config)]);
        validation.required_spec_claims.insert("aud".to_owned());
        match decode::<Value>(token, &key, &validation) {
            Ok(_) => true,
            Err(error) => {
                tracing::debug!(error = %error, "Cloudflare Access assertion rejected");
                false
            }
        }
    }

    async fn key(&self, kid: Option<&str>) -> Option<Jwk> {
        if let Some(set) = &self.fixed {
            return pick(set, kid);
        }
        let Some(config) = &self.config else {
            return None;
        };

        let mut cache = self.cache.lock().await;
        if let Some(set) = &cache.set
            && cache.fetched_at.is_some_and(|at| at.elapsed() < CACHE_TTL)
            && let Some(key) = pick(set, kid)
        {
            return Some(key);
        }

        let can_refetch = cache
            .attempted_at
            .is_none_or(|at| at.elapsed() >= MIN_REFETCH);
        if !can_refetch {
            return cache.set.as_ref().and_then(|set| pick(set, kid));
        }

        let Some(http) = &self.http else {
            return None;
        };
        cache.attempted_at = Some(Instant::now());
        let url = format!(
            "https://{}.cloudflareaccess.com/cdn-cgi/access/certs",
            config.team
        );
        let fetched = async {
            http.get(url)
                .send()
                .await
                .ok()?
                .error_for_status()
                .ok()?
                .json::<JwkSet>()
                .await
                .ok()
        }
        .await;
        match fetched {
            Some(set) => {
                let key = pick(&set, kid);
                cache.set = Some(set);
                cache.fetched_at = Some(Instant::now());
                key
            }
            None => {
                tracing::warn!("cannot fetch Cloudflare Access certificates");
                cache.set.as_ref().and_then(|set| pick(set, kid))
            }
        }
    }
}

fn issuer(config: &CfAccess) -> String {
    format!("https://{}.cloudflareaccess.com", config.team)
}

fn pick(set: &JwkSet, kid: Option<&str>) -> Option<Jwk> {
    match kid {
        Some(kid) => set.find(kid).cloned(),
        // Without a `kid` only an unambiguous single key is usable.
        None if set.keys.len() == 1 => set.keys.first().cloned(),
        None => None,
    }
}
