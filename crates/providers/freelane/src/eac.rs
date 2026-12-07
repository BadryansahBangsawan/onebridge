//! Co-paid EAC / sealed lane: HMAC-SHA256 worker signing, direct bearer mode,
//! OFM sealed-vault decryption, pinned Caddy root CA, catalog enrichment, request shaping,
//! and GitHub OAuth login poller (`src/eac.js`, `src/vault.js`, `src/eac-login.js`).

use std::{
    collections::HashMap,
    fmt,
    path::Path,
    sync::Mutex as StdMutex,
    time::{Duration, Instant},
};

use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit, Payload},
};
use async_trait::async_trait;
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD},
};
use hmac::{Hmac, KeyInit as HmacKeyInit, Mac};
use ob_core::{
    Cap, ChatError, Kind, Model, Secret,
    http::{HttpOpts, send_with_header_timeout},
    login::{LoginAttempt, LoginFlow, LoginStart, LoginState, NewCredential},
    provider::Loginer,
};
use rand::Rng;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::{
    catalog::{
        cap_from_bool, extract_context, extract_max_output, extract_vision, parse_listing_entries,
    },
    chat::read_limited,
    provider::FreelaneProvider,
};

type HmacSha256 = Hmac<Sha256>;

const HKDF_SALT: &[u8] = b"ofm-lane-seal/1\0co-paid\0desktop-only";
const HKDF_INFO: &[u8] = b"seal-open/ aes-256-gcm/ per-request";
const SEAL_AAD: &[u8] = b"ofm-eac-desktop/v1";
const MASK_PEPPER: &[u8] = b"d21f0a5c7be94f13a68d20e4c9b73f58";
const SHARD_MASK_INFO: &[u8] = b"shard-mask";
const IV_BYTES: usize = 12;
const TAG_BYTES: usize = 16;

const MAX_LISTING_BODY: usize = 8 * 1024 * 1024;
const MAX_LOGIN_BODY: usize = 64 * 1024;
const LOGIN_TIMEOUT: Duration = Duration::from_secs(15);
const ACK_TIMEOUT: Duration = Duration::from_secs(3);
const LOGIN_TTL_MS: i64 = 15 * 60 * 1000;

/// Public Caddy Local Authority 2026 ECC root CA for the EAC gateway (`src/eac.js:62-73`).
/// Not a secret; pinned by SHA-256 fingerprint and attached to the EAC HTTP client only.
pub(crate) const EAC_ROOT_CA_PEM: &str = "-----BEGIN CERTIFICATE-----\n\
MIIBpDCCAUqgAwIBAgIRAJqZlwxvOJsdnT8seZoNg/IwCgYIKoZIzj0EAwIwMDEu\n\
MCwGA1UEAxMlQ2FkZHkgTG9jYWwgQXV0aG9yaXR5IC0gMjAyNiBFQ0MgUm9vdDAe\n\
Fw0yNjExMjUxMjE1MjVaFw0zNjEwMDMxMjE1MjVaMDAxLjAsBgNVBAMTJUNhZGR5\n\
IExvY2FsIEF1dGhvcml0eSAtIDIwMjYgRUNDIFJvb3QwWTATBgcqhkjOPQIBBggq\n\
hkjOPQMBBwNCAAR0vIplyzGyjBLXAWVjQk1CWI2iVLExQqAHa1+AsiEndtUhnJM8\n\
mtJHTvaHdA23MJiSiY3WWsbp2tDLNRSux9hPo0UwQzAOBgNVHQ8BAf8EBAMCAQYw\n\
EgYDVR0TAQH/BAgwBgEB/wIBATAdBgNVHQ4EFgQUUdX/Tfmu61OZYLo2WUKapbAQ\n\
pdcwCgYIKoZIzj0EAwIDSAAwRQIgB1EAFZem1xf2xoFw5f19GJtap/agoZQsNC/L\n\
3Pse5e4CIQDTx8T7LyzxgXuVoFpMeEWPzC+QnxpU/1VHXOwitGmMIQ==\n\
-----END CERTIFICATE-----\n";

/// Expected SHA-256 fingerprint of [`EAC_ROOT_CA_PEM`] (`src/eac.js:74`).
pub(crate) const EAC_ROOT_CA_FINGERPRINT256: &str = "9B:68:F3:19:32:19:0F:93:29:27:6E:86:9D:52:9F:BB:18:08:AA:E4:E5:A7:A0:A7:FB:83:15:81:94:88:6D:28";

/// One-line pacing prompt OFM appends on every sealed build (`src/adapter.js:1131-1132`).
const SEALED_PACING_HINT: &str =
    "Avoid overthinking: keep your reasoning brief and proportionate to the task.";

/// Credential for the co-paid EAC lane (`src/eac.js:6-13`, `src/vault.js:126-164`).
/// `Debug` redacts all secrets.
#[derive(Clone, PartialEq, Eq)]
pub enum EacCredential {
    Worker {
        base: String,
        signing_secret: String,
        user_token: Option<String>,
    },
    Direct {
        base: String,
        api_key: String,
    },
}

impl EacCredential {
    pub fn base(&self) -> &str {
        match self {
            Self::Worker { base, .. } | Self::Direct { base, .. } => base.trim_end_matches('/'),
        }
    }

    pub fn is_worker(&self) -> bool {
        matches!(self, Self::Worker { .. })
    }
}

impl fmt::Debug for EacCredential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Worker {
                base, user_token, ..
            } => formatter
                .debug_struct("EacCredential::Worker")
                .field("base", base)
                .field("signing_secret", &"[redacted]")
                .field("has_user_token", &user_token.is_some())
                .finish(),
            Self::Direct { base, .. } => formatter
                .debug_struct("EacCredential::Direct")
                .field("base", base)
                .field("api_key", &"[redacted]")
                .finish(),
        }
    }
}

/// Signed request headers produced by [`sign_eac_request`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EacSignature {
    pub timestamp: String,
    pub signature: String,
}

/// Computes `x-ofm-timestamp` and `x-ofm-signature` matching `signSealedRequest` (`src/eac.js:321-328`):
/// `HMAC-SHA256(signing_secret, "<ts>\n<METHOD>\n<path>\n<sha256_hex(body)>")`.
pub fn sign_eac_request(
    signing_secret: &str,
    method: &str,
    path: &str,
    body: &[u8],
    now_ms: u64,
) -> EacSignature {
    let timestamp = now_ms.to_string();
    let body_hash = hex_lower(&Sha256::digest(body));
    let payload = format!(
        "{timestamp}\n{}\n{path}\n{body_hash}",
        method.to_ascii_uppercase()
    );
    let mut mac = <HmacSha256 as HmacKeyInit>::new_from_slice(signing_secret.as_bytes())
        .expect("HMAC-SHA256 accepts any key size");
    mac.update(payload.as_bytes());
    let signature = hex_lower(&mac.finalize().into_bytes());
    EacSignature {
        timestamp,
        signature,
    }
}

/// Verifies the embedded (or supplied) EAC root CA PEM against the pinned SHA-256 fingerprint
/// (`src/eac.js:85-106`). Fails closed on malformed PEM or fingerprint mismatch.
pub(crate) fn load_eac_root_ca(pem: Option<&str>) -> Result<reqwest::Certificate, ChatError> {
    let pem = pem.unwrap_or(EAC_ROOT_CA_PEM);
    let der = pem_to_der(pem).ok_or_else(|| {
        ChatError::new(
            Kind::Upstream,
            "EAC trust store invalid: root CA is not a PEM certificate",
        )
        .with_code("eac_trust_invalid")
    })?;
    let fp = sha256_colon_upper(&der);
    if fp != EAC_ROOT_CA_FINGERPRINT256 {
        return Err(ChatError::new(
            Kind::Upstream,
            "EAC trust store rejected: root CA fingerprint does not match the pinned value",
        )
        .with_code("eac_trust_rejected"));
    }
    reqwest::Certificate::from_pem(pem.as_bytes()).map_err(|error| {
        ChatError::new(Kind::Upstream, format!("EAC trust store invalid: {error}"))
            .with_code("eac_trust_invalid")
    })
}

/// Builds an HTTP client dedicated to EAC: no redirects (`redirect: 'error'` in `src/eac.js`),
/// optional proxy, and the pinned private root CA appended to system roots.
pub(crate) fn build_eac_client(
    opts: &HttpOpts,
    pin_root_ca: bool,
) -> Result<reqwest::Client, ChatError> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(opts.connect_timeout)
        .tcp_nodelay(true)
        .pool_idle_timeout(Duration::from_secs(90))
        .redirect(reqwest::redirect::Policy::none());
    if pin_root_ca {
        builder = builder.add_root_certificate(load_eac_root_ca(None)?);
    }
    match &opts.proxy {
        Some(proxy) => {
            let proxy = reqwest::Proxy::all(proxy).map_err(|_| {
                ChatError::new(Kind::Upstream, "free lane proxy URL is invalid")
                    .with_code("bad_proxy")
            })?;
            builder = builder.proxy(proxy);
        }
        None => {
            builder = builder.no_proxy();
        }
    }
    builder.build().map_err(|error| {
        ChatError::new(
            Kind::Upstream,
            format!("EAC HTTP client could not be built: {error}"),
        )
        .with_code("bad_http_config")
    })
}

/// One masked shard row `{ s, w }` from OFM's `vault-data.js` / `vault-anchor.js`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedShardRow {
    pub masked: String,
    pub seed: String,
}

/// Opens a sealed credential from unmasked shard bytes and packed `iv | ciphertext | tag`
/// (`src/vault.js:136-168`). Returns `None` on any authentication or validation failure.
pub fn open_seal_with(unmasked: &[Vec<u8>], packed: &[u8]) -> Option<EacCredential> {
    if unmasked.len() < 2 || unmasked.iter().any(|shard| shard.len() < 16) {
        return None;
    }
    if packed.len() <= IV_BYTES + TAG_BYTES {
        return None;
    }
    let key = derive_seal_key(unmasked);
    let cipher = Aes256Gcm::new_from_slice(&key).ok()?;
    let nonce = Nonce::try_from(&packed[..IV_BYTES]).ok()?;
    let plaintext = cipher
        .decrypt(
            &nonce,
            Payload {
                msg: &packed[IV_BYTES..],
                aad: SEAL_AAD,
            },
        )
        .ok()?;
    let seal: Value = serde_json::from_slice(&plaintext).ok()?;
    if seal.get("v").and_then(Value::as_u64) != Some(1)
        || seal.get("m").and_then(Value::as_str) != Some("eac")
    {
        return None;
    }
    let base = seal.get("u").and_then(Value::as_str)?;
    let parsed = reqwest::Url::parse(base).ok()?;
    if parsed.scheme() != "https" || parsed.path().trim_end_matches('/').is_empty() {
        return None;
    }
    let clean_base = base.trim_end_matches('/').to_string();
    if seal.get("t").and_then(Value::as_str) == Some("worker") {
        if !clean_base.ends_with("/v1") {
            return None;
        }
        let secret = seal.get("s").and_then(Value::as_str)?;
        if secret.len() < 32 {
            return None;
        }
        return Some(EacCredential::Worker {
            base: clean_base,
            signing_secret: secret.to_string(),
            user_token: None,
        });
    }
    let api_key = seal.get("k").and_then(Value::as_str)?;
    if api_key.len() < 20
        || !api_key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }
    Some(EacCredential::Direct {
        base: clean_base,
        api_key: api_key.to_string(),
    })
}

/// Opens a seal from masked shard rows and a base64 packed payload (`src/vault.js:180-188`).
pub fn open_seal_from(rows: &[SealedShardRow], seal_b64: &str) -> Option<EacCredential> {
    if rows.len() < 2 {
        return None;
    }
    let mut unmasked = Vec::with_capacity(rows.len());
    for row in rows {
        unmasked.push(unmask_shard(&row.masked, &row.seed)?);
    }
    let packed = BASE64_STD.decode(seal_b64.trim()).ok()?;
    open_seal_with(&unmasked, &packed)
}

/// Opens an OFM `vault-data.js` + `vault-anchor.js` pair from a directory on disk.
pub fn open_seal_dir(dir: &Path) -> Option<EacCredential> {
    let data_src = std::fs::read_to_string(dir.join("vault-data.js")).ok()?;
    let anchor_src = std::fs::read_to_string(dir.join("vault-anchor.js")).ok()?;
    let mut rows = parse_shard_rows(&data_src);
    rows.extend(parse_shard_rows(&anchor_src));
    let seal_b64 = parse_lane_seal(&data_src)?;
    open_seal_from(&rows, &seal_b64)
}

/// Reads an OFM `eac-user.json` authorization file (`src/eac-user.js:38-53`).
pub(crate) fn read_eac_user_file(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    value
        .get("token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(str::to_string)
}

fn unmask_shard(masked_b64: &str, seed_b64: &str) -> Option<Vec<u8>> {
    let masked = BASE64_STD.decode(masked_b64.trim()).ok()?;
    let seed = BASE64_STD.decode(seed_b64.trim()).ok()?;
    let stream = hkdf_sha256(&seed, MASK_PEPPER, SHARD_MASK_INFO, masked.len())?;
    Some(
        masked
            .iter()
            .zip(stream.iter())
            .map(|(a, b)| a ^ b)
            .collect(),
    )
}

fn derive_seal_key(shards: &[Vec<u8>]) -> [u8; 32] {
    let total: usize = shards.iter().map(Vec::len).sum();
    let mut ikm = Vec::with_capacity(total);
    for shard in shards {
        ikm.extend_from_slice(shard);
    }
    let key = hkdf_sha256(&ikm, HKDF_SALT, HKDF_INFO, 32).expect("32-byte HKDF key");
    let mut out = [0u8; 32];
    out.copy_from_slice(&key);
    out
}

/// Minimal RFC 5869 HKDF-SHA256 using workspace `hmac` + `sha2`.
fn hkdf_sha256(ikm: &[u8], salt: &[u8], info: &[u8], len: usize) -> Option<Vec<u8>> {
    let mut extract = <HmacSha256 as HmacKeyInit>::new_from_slice(salt).ok()?;
    extract.update(ikm);
    let prk = extract.finalize().into_bytes();

    let n = len.div_ceil(32);
    if n > 255 {
        return None;
    }
    let mut okm = Vec::with_capacity(n * 32);
    let mut prev: Vec<u8> = Vec::new();
    for counter in 1..=n {
        let mut expand = <HmacSha256 as HmacKeyInit>::new_from_slice(&prk).ok()?;
        expand.update(&prev);
        expand.update(info);
        expand.update(&[counter as u8]);
        prev = expand.finalize().into_bytes().to_vec();
        okm.extend_from_slice(&prev);
    }
    okm.truncate(len);
    Some(okm)
}

/// Parses `{ s: '...', w: '...' }` (single or double quotes) from OFM's generated vault JS files.
fn parse_shard_rows(src: &str) -> Vec<SealedShardRow> {
    let mut rows = Vec::new();
    let mut rest = src;
    while let Some(brace) = rest.find('{') {
        rest = &rest[brace + 1..];
        let Some(end) = rest.find('}') else {
            break;
        };
        let block = &rest[..end];
        rest = &rest[end + 1..];
        if let (Some(masked), Some(seed)) =
            (extract_js_prop(block, "s"), extract_js_prop(block, "w"))
        {
            rows.push(SealedShardRow { masked, seed });
        }
    }
    rows
}

fn parse_lane_seal(src: &str) -> Option<String> {
    let idx = src.find("LANE_SEAL")?;
    let after = &src[idx + "LANE_SEAL".len()..];
    let eq = after.find('=')?;
    extract_first_js_string(&after[eq + 1..])
}

fn extract_js_prop(block: &str, key: &str) -> Option<String> {
    for pattern in [
        format!("{key}:"),
        format!("\"{key}\":"),
        format!("'{key}':"),
    ] {
        if let Some(pos) = block.find(&pattern) {
            let after = &block[pos + pattern.len()..];
            if let Some(val) = extract_first_js_string(after) {
                return Some(val);
            }
        }
    }
    None
}

fn extract_first_js_string(s: &str) -> Option<String> {
    let trimmed = s.trim_start();
    let quote = trimmed.chars().next()?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let inner = &trimmed[1..];
    let end = inner.find(quote)?;
    Some(inner[..end].to_string())
}

/// Returns true for model ids known to belong to OFM's EAC / sealed lane (`src/catalog.js:488-736`),
/// excluding Kilo `:free` ids.
pub(crate) fn is_known_eac_model(base: &str) -> bool {
    if !base.contains('/')
        || base.ends_with(":free")
        || base == "kilo-auto/free"
        || base == "openrouter/free"
    {
        return false;
    }
    base.starts_with("moonshotai/")
        || base.starts_with("deepseek-ai/")
        || base.starts_with("z-ai/")
        || base.starts_with("mistralai/")
        || base.starts_with("minimaxai/")
        || base.starts_with("openai/gpt-oss")
        || base.starts_with("amd/")
}

/// Applies EAC wire headers (`x-ofm-timestamp`, `x-ofm-signature`, optional `x-ofm-user` in worker
/// mode; `authorization: Bearer` in direct mode) to a `reqwest::RequestBuilder`.
pub(crate) fn apply_eac_headers(
    builder: reqwest::RequestBuilder,
    cred: &EacCredential,
    method: &str,
    full_url: &str,
    body: &[u8],
    resolved_user_token: Option<&str>,
) -> reqwest::RequestBuilder {
    let accept = if method.eq_ignore_ascii_case("POST") {
        "text/event-stream"
    } else {
        "application/json"
    };
    let builder = builder
        .header("content-type", "application/json")
        .header("accept", accept)
        .header("user-agent", "dsh-our-free-model");
    match cred {
        EacCredential::Worker {
            signing_secret,
            user_token,
            ..
        } => {
            let path = reqwest::Url::parse(full_url)
                .map(|url| url.path().to_string())
                .unwrap_or_else(|_| "/v1/chat/completions".to_string());
            let sig = sign_eac_request(signing_secret, method, &path, body, now_ms_u64());
            let mut builder = builder
                .header("x-ofm-timestamp", sig.timestamp)
                .header("x-ofm-signature", sig.signature);
            let token = resolved_user_token
                .or(user_token.as_deref())
                .map(str::trim)
                .filter(|t| !t.is_empty());
            if let Some(token) = token {
                builder = builder.header("x-ofm-user", token);
            }
            builder
        }
        EacCredential::Direct { api_key, .. } => {
            builder.header("authorization", format!("Bearer {api_key}"))
        }
    }
}

/// Fetches the EAC `/models` listing and enriches entries with OFM's EAC capability baseline
/// (`src/eac.js:363-387`, `src/catalog.js:488-867`).
pub(crate) async fn fetch_eac(
    client: &reqwest::Client,
    cred: &EacCredential,
    user_token: Option<&str>,
    header_timeout: Duration,
) -> Result<Vec<Model>, ChatError> {
    let url = format!("{}/models", cred.base());
    let builder = apply_eac_headers(client.get(&url), cred, "GET", &url, b"", user_token);
    let request = builder.build().map_err(|error| {
        ChatError::new(
            Kind::Upstream,
            format!("could not build the EAC catalog request: {error}"),
        )
    })?;
    let response = send_with_header_timeout(client, request, header_timeout).await?;
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let raw = read_limited(response, MAX_LISTING_BODY).await?;
    if !(200..300).contains(&status) {
        return Err(crate::error::map_upstream(status, &headers, &raw));
    }
    let entries = parse_listing_entries(&raw)?;
    Ok(build_eac_catalog(&entries))
}

#[derive(Clone, Copy)]
struct EacLocalCaps {
    vision: bool,
    reasoning: bool,
    context_window: u32,
    max_output: u32,
    ceiling: bool,
}

fn eac_local_caps(id: &str) -> EacLocalCaps {
    if id == "minimaxai/minimax-m3.1-flash" {
        return EacLocalCaps {
            vision: false,
            reasoning: true,
            context_window: 262_144,
            max_output: 32_768,
            ceiling: true,
        };
    }
    if id.starts_with("mistralai/mistral-large-4-1t-a52b") {
        return EacLocalCaps {
            vision: true,
            reasoning: true,
            context_window: 262_144,
            max_output: 32_768,
            ceiling: false,
        };
    }
    if id.starts_with("deepseek-ai/deepseek-v4") || id.starts_with("z-ai/glm-5.3-flash") {
        return EacLocalCaps {
            vision: true,
            reasoning: true,
            context_window: 1_048_576,
            max_output: 32_768,
            ceiling: false,
        };
    }
    if id.starts_with("opencode/deepseek-v4") || id.starts_with("opencode/glm-5.3-flash") {
        return EacLocalCaps {
            vision: false,
            reasoning: true,
            context_window: 409_600,
            max_output: 8_192,
            ceiling: false,
        };
    }
    if id.starts_with("amd/DeepSeek-V4.1-Flash") {
        return EacLocalCaps {
            vision: true,
            reasoning: true,
            context_window: 1_048_576,
            max_output: 393_216,
            ceiling: false,
        };
    }
    if id.starts_with("amd/DeepSeek-V4-Flash") {
        return EacLocalCaps {
            vision: false,
            reasoning: true,
            context_window: 1_048_576,
            max_output: 393_216,
            ceiling: false,
        };
    }
    if id.starts_with("amd/GLM-5.3-Flash") {
        return EacLocalCaps {
            vision: false,
            reasoning: true,
            context_window: 262_144,
            max_output: 131_072,
            ceiling: false,
        };
    }
    if id.starts_with("amd/MiMo-V2.6-Flash") {
        return EacLocalCaps {
            vision: true,
            reasoning: true,
            context_window: 1_048_576,
            max_output: 1_048_576,
            ceiling: false,
        };
    }
    if id.starts_with("amd/Gemma-4-31B-IT")
        || id.starts_with("amd/Qwen3.8-27B")
        || id.starts_with("amd/MiniCPM-V")
    {
        return EacLocalCaps {
            vision: true,
            reasoning: true,
            context_window: 262_144,
            max_output: 262_144,
            ceiling: false,
        };
    }
    if id.starts_with("amd/MiniCPM5-2B") {
        return EacLocalCaps {
            vision: false,
            reasoning: true,
            context_window: 131_072,
            max_output: 131_072,
            ceiling: false,
        };
    }
    if id.starts_with("moonshotai/kimi-k3") {
        return EacLocalCaps {
            vision: true,
            reasoning: true,
            context_window: 1_048_576,
            max_output: 131_072,
            ceiling: false,
        };
    }
    if id.starts_with("moonshotai/kimi") {
        return EacLocalCaps {
            vision: true,
            reasoning: true,
            context_window: 262_144,
            max_output: 98_304,
            ceiling: false,
        };
    }
    if id.starts_with("z-ai/glm-5") {
        return EacLocalCaps {
            vision: false,
            reasoning: true,
            context_window: 1_048_576,
            max_output: 131_072,
            ceiling: false,
        };
    }
    if id.starts_with("openai/gpt-oss") {
        return EacLocalCaps {
            vision: false,
            reasoning: true,
            context_window: 131_072,
            max_output: 32_768,
            ceiling: false,
        };
    }
    EacLocalCaps {
        vision: false,
        reasoning: true,
        context_window: 131_072,
        max_output: 32_768,
        ceiling: false,
    }
}

fn eac_display_name(id: &str) -> String {
    let pretty = match id {
        "opencode/deepseek-v4.1-flash-free" => "DeepSeek V4 Flash",
        "opencode/glm-5.3-flash-free" | "z-ai/glm-5.3-flash" => "GLM 5.3 Flash",
        "deepseek-ai/deepseek-v4.1-flash" => "DeepSeek V4.1 Flash",
        "moonshotai/kimi-k3" => "Kimi K3",
        "moonshotai/kimi-k3.1-pro" => "Kimi K3.1 Pro",
        "openai/gpt-oss-20b" => "GPT-OSS 20B",
        "z-ai/glm-5.3" => "GLM 5.3",
        "mistralai/mistral-large-4-1t-a52b" => "Mistral Large 4 1T A52B",
        "minimaxai/minimax-m3.1-flash" => "MiniMax M3.1 Flash",
        "amd/DeepSeek-V4.1-Flash" => "DeepSeek V4.1 Flash (AMD)",
        "amd/DeepSeek-V4-Flash" => "DeepSeek V4 Flash (AMD)",
        "amd/Gemma-4-31B-IT" => "Gemma 4 31B IT (AMD)",
        "amd/GLM-5.3-Flash" => "GLM 5.3 Flash (AMD)",
        "amd/MiMo-V2.6-Flash" => "MiMo V2.6 Flash (AMD)",
        "amd/MiniCPM5-2B" => "MiniCPM5 2B (AMD)",
        "amd/MiniCPM-V-4.7-1B" => "MiniCPM-V 4.7 1B (AMD)",
        "amd/MiniCPM-V-4.7-35B-A3B" => "MiniCPM-V 4.7 35B A3B (AMD)",
        "amd/Qwen3.8-27B" => "Qwen3.8 27B (AMD)",
        _ => {
            let bare = id.split_once('/').map_or(id, |(_, tail)| tail);
            return format!("EAC {bare}");
        }
    };
    format!("EAC {pretty}")
}

pub(crate) fn build_eac_catalog(entries: &[Value]) -> Vec<Model> {
    let mut seen = std::collections::HashSet::new();
    let mut models = Vec::new();
    for entry in entries {
        let id = match entry {
            Value::String(s) => s.trim(),
            Value::Object(_) => entry
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or(""),
            _ => "",
        };
        if id.is_empty() || id.contains("[object ") || !seen.insert(id.to_string()) {
            continue;
        }
        let local = eac_local_caps(id);
        let upstream_ctx = extract_context(entry);
        let context = match upstream_ctx {
            Some(up) if local.ceiling => up.min(local.context_window),
            Some(up) => up,
            None => local.context_window,
        };
        let upstream_out = extract_max_output(entry);
        let max_output = match upstream_out {
            Some(up) if local.ceiling => up.min(local.max_output),
            Some(up) => up,
            None => local.max_output,
        };
        let vision = extract_vision(entry).unwrap_or(local.vision);
        let reasoning = entry
            .get("reasoning")
            .and_then(Value::as_bool)
            .unwrap_or(local.reasoning);
        let mut caps = ob_core::Caps {
            vision: cap_from_bool(vision),
            reasoning: cap_from_bool(reasoning),
            tools: Cap::Yes,
            ..Default::default()
        };
        caps.flags.insert("free".to_string(), Value::Bool(true));
        caps.flags
            .insert("channel".to_string(), Value::String("eac".to_string()));
        caps.flags
            .insert("max_output".to_string(), Value::from(max_output));

        models.push(Model {
            id: id.to_string(),
            display: Some(eac_display_name(id)),
            context: Some(context),
            caps,
        });
    }
    models
}

/// Applies OFM's sealed-lane request shaping: pacing hint in the system prompt plus
/// model-specific thinking/effort patch (`src/adapter.js:678-682,1131-1147`, `src/catalog.js:551-736`).
pub(crate) fn apply_eac_body_shaping(
    body: &mut Map<String, Value>,
    model: &str,
    requested_effort: Option<&str>,
) {
    apply_sealed_pacing_hint(body);
    apply_eac_effort_patch(body, model, requested_effort);
}

fn apply_sealed_pacing_hint(body: &mut Map<String, Value>) {
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    for message in messages.iter_mut() {
        let is_system = message.get("role").and_then(Value::as_str) == Some("system");
        if !is_system {
            continue;
        }
        if let Some(content) = message.get("content").and_then(Value::as_str) {
            if content.contains(SEALED_PACING_HINT) {
                return;
            }
            let updated = if content.is_empty() {
                SEALED_PACING_HINT.to_string()
            } else {
                format!("{content}\n\n{SEALED_PACING_HINT}")
            };
            message["content"] = Value::String(updated);
            return;
        }
    }
    messages.insert(
        0,
        json!({ "role": "system", "content": SEALED_PACING_HINT }),
    );
}

fn apply_eac_effort_patch(
    body: &mut Map<String, Value>,
    model: &str,
    requested_effort: Option<&str>,
) {
    let Some(level) = requested_effort
        .map(str::trim)
        .filter(|level| !level.is_empty())
    else {
        return;
    };
    let lower = level.to_ascii_lowercase();
    // `z-ai/glm-5` (excluding `z-ai/glm-5.3-flash`) uses `thinking` + `output_config.effort`
    // (`src/catalog.js:724-729`).
    if model.starts_with("z-ai/glm-5") && !model.starts_with("z-ai/glm-5.3-flash") {
        let chosen = match lower.as_str() {
            "low" | "high" | "max" => lower.as_str(),
            _ => "high",
        };
        body.remove("reasoning_effort");
        body.insert("thinking".to_string(), json!({ "type": "enabled" }));
        body.insert("output_config".to_string(), json!({ "effort": chosen }));
        return;
    }
    if model.starts_with("mistralai/mistral-large-4-1t-a52b") {
        let chosen = if matches!(lower.as_str(), "disabled" | "none" | "off") {
            "none"
        } else {
            "high"
        };
        body.insert(
            "reasoning_effort".to_string(),
            Value::String(chosen.to_string()),
        );
        return;
    }
    // Models that map `disabled`/`off` to `none` on the wire (`src/catalog.js:567-711`).
    let supports_none = model.starts_with("deepseek-ai/deepseek-v4")
        || model.starts_with("z-ai/glm-5.3-flash")
        || model.starts_with("opencode/deepseek-v4")
        || model.starts_with("amd/");
    if supports_none && matches!(lower.as_str(), "disabled" | "off") {
        body.insert(
            "reasoning_effort".to_string(),
            Value::String("none".to_string()),
        );
    }
}

/// Parent mount for `/auth/*` routes (`src/eac-login.js:7-9`).
pub(crate) fn eac_gateway_root(base: &str) -> &str {
    let clean = base.trim_end_matches('/');
    clean.strip_suffix("/v1").unwrap_or(clean)
}

// ---------------------------------------------------------------------------------------------
// EAC GitHub OAuth login poller (`src/eac-login.js`)
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
pub(crate) struct EacLoginStore {
    attempts: StdMutex<HashMap<String, EacLoginAttempt>>,
}

#[derive(Clone)]
struct EacLoginAttempt {
    expires: Instant,
    proxy: Option<String>,
    cancelled: bool,
    result: Option<NewCredential>,
}

#[async_trait]
impl Loginer for FreelaneProvider {
    async fn start(&self, req: LoginStart) -> Result<LoginAttempt, ChatError> {
        let Some(EacCredential::Worker { base, .. }) = self.inner.cfg.eac.as_ref() else {
            return Err(
                ChatError::new(Kind::Unsupported, "EAC worker lane is not configured")
                    .with_code("eac_not_configured"),
            );
        };
        let client = self.inner.eac_client_for_proxy(req.proxy_url.as_deref())?;
        let mut bytes = [0u8; 24];
        rand::rng().fill_bytes(&mut bytes);
        let link = URL_SAFE_NO_PAD.encode(bytes);
        let root = eac_gateway_root(base);
        let start_url = format!("{root}/auth/github/start?link={link}");

        let request = client.get(&start_url).build().map_err(|error| {
            ChatError::new(
                Kind::Upstream,
                format!("could not build EAC login start request: {error}"),
            )
        })?;
        let response = send_with_header_timeout(&client, request, LOGIN_TIMEOUT).await?;
        let status = response.status().as_u16();
        let _ = read_limited(response, MAX_LOGIN_BODY).await;
        if status != 302 {
            return Err(ChatError::new(
                Kind::Upstream,
                format!("EAC login start returned HTTP {status} (expected 302)"),
            )
            .with_status(status)
            .with_code("eac_login_start_failed"));
        }

        let now = Instant::now();
        let expires_at_ms = now_ms_i64() + LOGIN_TTL_MS;
        {
            let mut attempts = self
                .inner
                .eac_login
                .attempts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            attempts.retain(|_, attempt| attempt.expires > now);
            attempts.insert(
                link.clone(),
                EacLoginAttempt {
                    expires: now + Duration::from_millis(LOGIN_TTL_MS as u64),
                    proxy: req.proxy_url,
                    cancelled: false,
                    result: None,
                },
            );
        }

        let connect_url = if root.starts_with("https://") && self.inner.cfg.eac_pin_root_ca {
            format!(
                "{}/auth/github/start?link={link}",
                root.replacen("https://", "http://", 1)
            )
        } else {
            start_url
        };
        Ok(LoginAttempt {
            id: link.clone(),
            flow: LoginFlow::Url {
                connect_url,
                code: link.chars().take(8).collect(),
            },
            expires_at_ms,
        })
    }

    async fn poll(&self, attempt_id: &str) -> LoginState {
        let Some(EacCredential::Worker { base, .. }) = self.inner.cfg.eac.as_ref() else {
            return LoginState::Failed(
                ChatError::new(Kind::Unsupported, "EAC worker lane is not configured")
                    .with_code("eac_not_configured"),
            );
        };
        let attempt = {
            let attempts = self
                .inner
                .eac_login
                .attempts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            attempts.get(attempt_id).cloned()
        };
        let Some(attempt) = attempt else {
            return LoginState::Failed(
                ChatError::new(Kind::BadRequest, "login attempt expired or unknown")
                    .with_code("login_expired"),
            );
        };
        if attempt.cancelled {
            return LoginState::Failed(
                ChatError::new(Kind::BadRequest, "login attempt was cancelled")
                    .with_code("login_cancelled"),
            );
        }
        if let Some(cred) = attempt.result {
            return LoginState::Done(cred);
        }
        if Instant::now() >= attempt.expires {
            return LoginState::Failed(
                ChatError::new(Kind::BadRequest, "login attempt expired")
                    .with_code("login_expired"),
            );
        }

        let client = match self.inner.eac_client_for_proxy(attempt.proxy.as_deref()) {
            Ok(client) => client,
            Err(error) => return LoginState::Failed(error),
        };
        let root = eac_gateway_root(base);
        let poll_url = format!("{root}/auth/poll?link={attempt_id}&retain=1");
        let request = match client
            .get(&poll_url)
            .header("accept", "application/json")
            .build()
        {
            Ok(req) => req,
            Err(error) => {
                return LoginState::Failed(ChatError::new(
                    Kind::Upstream,
                    format!("could not build EAC login poll request: {error}"),
                ));
            }
        };
        let response = match send_with_header_timeout(&client, request, LOGIN_TIMEOUT).await {
            Ok(resp) => resp,
            Err(error) => return LoginState::Failed(error),
        };
        let status = response.status().as_u16();
        let raw = match read_limited(response, MAX_LOGIN_BODY).await {
            Ok(raw) => raw,
            Err(error) => return LoginState::Failed(error),
        };
        if !(200..300).contains(&status) {
            return LoginState::Failed(
                ChatError::new(
                    Kind::Upstream,
                    format!("EAC login poll returned HTTP {status}"),
                )
                .with_status(status),
            );
        }
        let Ok(data) = serde_json::from_slice::<Value>(&raw) else {
            return LoginState::Failed(
                ChatError::new(Kind::Upstream, "EAC login poll returned malformed JSON")
                    .with_code("malformed_response"),
            );
        };
        match data.get("status").and_then(Value::as_str) {
            Some("pending") => LoginState::Pending,
            Some("expired") => LoginState::Failed(
                ChatError::new(Kind::BadRequest, "EAC login link expired")
                    .with_code("login_expired"),
            ),
            Some("unstarred") => {
                let repo = data
                    .get("repo")
                    .and_then(Value::as_str)
                    .unwrap_or("the required GitHub repository");
                LoginState::Failed(
                    ChatError::new(Kind::Auth, format!("GitHub account has not starred {repo}"))
                        .with_code("github_star_required"),
                )
            }
            Some("ok") => {
                let Some(token) = data
                    .get("token")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|token| !token.is_empty())
                else {
                    return LoginState::Failed(
                        ChatError::new(Kind::Upstream, "EAC login poll omitted user token")
                            .with_code("malformed_response"),
                    );
                };
                let login = data
                    .get("login")
                    .and_then(Value::as_str)
                    .unwrap_or("eac-user")
                    .to_string();
                let avatar = data
                    .get("avatar")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let cred = NewCredential {
                    identity: login.clone(),
                    secret: Secret::new(token.as_bytes().to_vec()),
                    meta: json!({ "login": login, "avatar": avatar, "channel": "eac" }),
                };
                {
                    let mut attempts = self
                        .inner
                        .eac_login
                        .attempts
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if let Some(entry) = attempts.get_mut(attempt_id) {
                        if entry.cancelled {
                            return LoginState::Failed(
                                ChatError::new(Kind::BadRequest, "login attempt was cancelled")
                                    .with_code("login_cancelled"),
                            );
                        }
                        entry.result = Some(cred.clone());
                    }
                }
                if data.get("ackRequired").and_then(Value::as_bool) == Some(true) {
                    let ack_url = format!("{root}/auth/ack?link={attempt_id}");
                    if let Ok(req) = client
                        .post(&ack_url)
                        .header("accept", "application/json")
                        .header("x-ofm-user", token)
                        .build()
                    {
                        let _ = send_with_header_timeout(&client, req, ACK_TIMEOUT).await;
                    }
                }
                LoginState::Done(cred)
            }
            _ => LoginState::Failed(
                ChatError::new(Kind::Upstream, "EAC login poll returned an unknown status")
                    .with_code("malformed_response"),
            ),
        }
    }

    async fn cancel(&self, attempt_id: &str) {
        let mut attempts = self
            .inner
            .eac_login
            .attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = attempts.get_mut(attempt_id) {
            entry.cancelled = true;
        }
    }

    async fn verify(&self, cred: &NewCredential, proxy_url: Option<&str>) -> Result<(), ChatError> {
        let Some(EacCredential::Worker { base, .. }) = self.inner.cfg.eac.as_ref() else {
            return Err(
                ChatError::new(Kind::Unsupported, "EAC worker lane is not configured")
                    .with_code("eac_not_configured"),
            );
        };
        let token = cred
            .secret
            .expose_str()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| ChatError::new(Kind::Auth, "EAC user token is empty"))?;
        let client = self.inner.eac_client_for_proxy(proxy_url)?;
        let url = format!("{}/auth/status", eac_gateway_root(base));
        let request = client
            .get(&url)
            .header("accept", "application/json")
            .header("x-ofm-user", token)
            .build()
            .map_err(|error| {
                ChatError::new(
                    Kind::Upstream,
                    format!("could not build EAC status check: {error}"),
                )
            })?;
        let response = send_with_header_timeout(&client, request, LOGIN_TIMEOUT).await?;
        let status = response.status().as_u16();
        let raw = read_limited(response, MAX_LOGIN_BODY).await?;
        if !(200..300).contains(&status) {
            return Err(ChatError::new(
                Kind::Auth,
                format!("EAC status check returned HTTP {status}"),
            )
            .with_status(status));
        }
        let data: Value = serde_json::from_slice(&raw).map_err(|error| {
            ChatError::new(
                Kind::Upstream,
                format!("EAC status returned malformed JSON: {error}"),
            )
        })?;
        if data.get("authorized").and_then(Value::as_bool) != Some(true) {
            return Err(
                ChatError::new(Kind::Auth, "EAC GitHub user token is not authorized")
                    .with_code("authorization_required"),
            );
        }
        Ok(())
    }
}

fn pem_to_der(pem: &str) -> Option<Vec<u8>> {
    let mut b64 = String::new();
    let mut inside = false;
    for line in pem.lines() {
        let trimmed = line.trim();
        if trimmed == "-----BEGIN CERTIFICATE-----" {
            inside = true;
            continue;
        }
        if trimmed == "-----END CERTIFICATE-----" {
            return if b64.is_empty() {
                None
            } else {
                BASE64_STD.decode(&b64).ok()
            };
        }
        if inside {
            b64.push_str(trimmed);
        }
    }
    None
}

fn sha256_colon_upper(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 3 - 1);
    for (index, byte) in digest.iter().enumerate() {
        if index > 0 {
            out.push(':');
        }
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02X}");
    }
    out
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn now_ms_u64() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn now_ms_i64() -> i64 {
    now_ms_u64() as i64
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn mint_test_seal(payload: &Value) -> (Vec<SealedShardRow>, String) {
        let raw_shards: Vec<Vec<u8>> = vec![vec![0x11; 32], vec![0x22; 32], vec![0x33; 32]];
        let seeds: Vec<Vec<u8>> = vec![vec![0xa1; 16], vec![0xb2; 16], vec![0xc3; 16]];
        let mut rows = Vec::new();
        for (shard, seed) in raw_shards.iter().zip(seeds.iter()) {
            let stream = hkdf_sha256(seed, MASK_PEPPER, SHARD_MASK_INFO, shard.len()).unwrap();
            let masked: Vec<u8> = shard
                .iter()
                .zip(stream.iter())
                .map(|(a, b)| a ^ b)
                .collect();
            rows.push(SealedShardRow {
                masked: BASE64_STD.encode(masked),
                seed: BASE64_STD.encode(seed),
            });
        }
        let key = derive_seal_key(&raw_shards);
        let cipher = Aes256Gcm::new_from_slice(&key).unwrap();
        let iv = [0x44u8; IV_BYTES];
        let pt = serde_json::to_vec(payload).unwrap();
        let nonce = Nonce::from(iv);
        let ct = cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: &pt,
                    aad: SEAL_AAD,
                },
            )
            .unwrap();
        let mut packed = Vec::with_capacity(IV_BYTES + ct.len());
        packed.extend_from_slice(&iv);
        packed.extend_from_slice(&ct);
        (rows, BASE64_STD.encode(packed))
    }

    #[test]
    fn embedded_root_ca_matches_pinned_fingerprint_and_rejects_tampering() {
        assert!(load_eac_root_ca(None).is_ok());
        assert!(load_eac_root_ca(Some("not a pem")).is_err());
        // Flip one base64 byte inside the PEM to simulate a wrong root CA.
        let bad_pem = EAC_ROOT_CA_PEM.replace("MIIBpDCC", "MIIBpDCD");
        let err = load_eac_root_ca(Some(&bad_pem)).unwrap_err();
        assert_eq!(err.code.as_deref(), Some("eac_trust_rejected"));
    }

    #[test]
    fn seal_round_trip_supports_worker_and_direct_and_rejects_tampering() {
        let test_secret = "s".repeat(32);
        let test_key = "k".repeat(24);
        let worker_payload = json!({
            "v": 1,
            "m": "eac",
            "t": "worker",
            "u": "https://example.test/eac/v1/",
            "s": test_secret
        });
        let (rows, seal_b64) = mint_test_seal(&worker_payload);
        let cred = open_seal_from(&rows, &seal_b64).expect("worker seal opens");
        assert_eq!(
            cred,
            EacCredential::Worker {
                base: "https://example.test/eac/v1".to_string(),
                signing_secret: test_secret.clone(),
                user_token: None,
            }
        );

        // Tampered ciphertext is rejected.
        let mut tampered = BASE64_STD.decode(&seal_b64).unwrap();
        let last = tampered.len() - 1;
        tampered[last] ^= 0x01;
        assert!(open_seal_from(&rows, &BASE64_STD.encode(tampered)).is_none());

        // Direct seal opens too.
        let direct_payload = json!({
            "v": 1,
            "m": "eac",
            "u": "https://relay.example.test/v1",
            "k": test_key
        });
        let (rows, seal_b64) = mint_test_seal(&direct_payload);
        let cred = open_seal_from(&rows, &seal_b64).expect("direct seal opens");
        assert_eq!(
            cred,
            EacCredential::Direct {
                base: "https://relay.example.test/v1".to_string(),
                api_key: test_key,
            }
        );

        // Worker base not ending in /v1 is rejected.
        let bad_worker = json!({
            "v": 1,
            "m": "eac",
            "t": "worker",
            "u": "https://example.test/eac",
            "s": test_secret
        });
        let (rows, seal_b64) = mint_test_seal(&bad_worker);
        assert!(open_seal_from(&rows, &seal_b64).is_none());
    }

    #[test]
    fn open_seal_dir_reads_ofm_js_vault_files() {
        let test_secret = "s".repeat(32);
        let payload = json!({
            "v": 1,
            "m": "eac",
            "t": "worker",
            "u": "https://example.test/eac/v1",
            "s": test_secret
        });
        let (rows, seal_b64) = mint_test_seal(&payload);
        let dir = std::env::temp_dir().join(format!("ob-eac-seal-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let data_js = format!(
            "export const LANE_SHARDS = [{{ s: '{}', w: '{}' }}, {{ s: '{}', w: '{}' }}]\nexport const LANE_SEAL = '{}'\n",
            rows[0].masked, rows[0].seed, rows[1].masked, rows[1].seed, seal_b64
        );
        let anchor_js = format!(
            "export const LANE_ANCHOR = {{ s: '{}', w: '{}' }}\n",
            rows[2].masked, rows[2].seed
        );
        std::fs::write(dir.join("vault-data.js"), data_js).unwrap();
        std::fs::write(dir.join("vault-anchor.js"), anchor_js).unwrap();

        let opened = open_seal_dir(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            opened,
            Some(EacCredential::Worker {
                base: "https://example.test/eac/v1".to_string(),
                signing_secret: test_secret,
                user_token: None,
            })
        );
    }

    #[test]
    fn eac_credential_debug_redacts_secrets() {
        let dummy_secret = "s".repeat(36);
        let dummy_user = "u".repeat(20);
        let cred = EacCredential::Worker {
            base: "https://example.test/eac/v1".to_string(),
            signing_secret: dummy_secret.clone(),
            user_token: Some(dummy_user.clone()),
        };
        let rendered = format!("{cred:?}");
        assert!(!rendered.contains(&dummy_secret));
        assert!(!rendered.contains(&dummy_user));
        assert!(rendered.contains("[redacted]"));
    }

    #[test]
    fn known_eac_models_exclude_kilo_free_suffix() {
        assert!(is_known_eac_model("moonshotai/kimi-k3.1-pro"));
        assert!(is_known_eac_model("deepseek-ai/deepseek-v4.1-flash"));
        assert!(is_known_eac_model("z-ai/glm-5.3"));
        assert!(is_known_eac_model("amd/DeepSeek-V4.1-Flash"));
        assert!(!is_known_eac_model("kilo-auto/free"));
        assert!(!is_known_eac_model("deepseek-ai/deepseek-v4:free"));
        assert!(!is_known_eac_model("iceman-free"));
    }
}
