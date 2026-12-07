//! R2 off-site backup over the S3 API (PRD §8), with SigV4 signing.
//!
//! The snapshot is uploaded with `x-amz-content-sha256: UNSIGNED-PAYLOAD`, the standard
//! S3-over-TLS form; the signature still covers method, path, host and date. A failed upload
//! is returned as an error so the scheduler emits `job.failed` and Telegram sends
//! `backup:failed`.

use std::path::Path;

use hmac::{Hmac, KeyInit, Mac};
use ob_store::Store;
use sha2::{Digest, Sha256};

type HmacSha256 = Hmac<Sha256>;

/// What the nightly backup needs to upload one snapshot. Read from the dashboard settings.
pub struct R2Settings {
    /// Base URL, e.g. `https://<account>.r2.cloudflarestorage.com` or a fake in tests.
    pub endpoint: String,
    pub bucket: String,
    pub access_key_id: String,
    pub secret_access_key: String,
    /// Key prefix inside the bucket, without slashes at either end.
    pub prefix: String,
}

impl R2Settings {
    /// Reads the sealed R2 settings. `None` when R2 is off or incomplete.
    pub fn from_store(store: &Store) -> Option<Self> {
        let value = store.setting("r2").ok().flatten()?;
        if value.get("enabled").and_then(serde_json::Value::as_bool) != Some(true) {
            return None;
        }
        let text = |field: &str| {
            value
                .get(field)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        let endpoint = match text("endpoint") {
            Some(endpoint) => endpoint.trim_end_matches('/').to_string(),
            None => format!(
                "https://{}.r2.cloudflarestorage.com",
                text("account_id")?
            ),
        };
        let secret_access_key = store
            .secret_setting("r2.secret_access_key")
            .ok()
            .flatten()?
            .expose_str()?
            .to_string();
        Some(Self {
            endpoint,
            bucket: text("bucket")?,
            access_key_id: text("access_key_id")?,
            secret_access_key,
            prefix: text("prefix")
                .unwrap_or_default()
                .trim_matches('/')
                .to_string(),
        })
    }
}

/// Uploads one file as `PUT <endpoint>/<bucket>/<prefix>/<name>`.
pub async fn upload(settings: &R2Settings, path: &Path) -> Result<(), String> {
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|error| format!("reading the snapshot failed: {error}"))?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "the snapshot has no file name".to_string())?;
    let key = if settings.prefix.is_empty() {
        name.to_string()
    } else {
        format!("{}/{name}", settings.prefix)
    };
    let uri = format!(
        "/{}/{}",
        encode_segment(&settings.bucket),
        encode_path(&key)
    );
    let url = format!("{}{uri}", settings.endpoint.trim_end_matches('/'));
    let host = host_of(&settings.endpoint)?;
    let (amz_date, day) = timestamps();
    let authorization = authorization(settings, &amz_date, &day, &host, &uri);

    let response = reqwest::Client::new()
        .put(url)
        .header("x-amz-content-sha256", "UNSIGNED-PAYLOAD")
        .header("x-amz-date", amz_date)
        .header("authorization", authorization)
        .header("content-type", "application/octet-stream")
        .body(bytes)
        .send()
        .await
        .map_err(|_| "the R2 request failed".to_string())?;
    if !response.status().is_success() {
        return Err(format!("R2 answered {}", response.status()));
    }
    Ok(())
}

fn timestamps() -> (String, String) {
    let now = jiff::Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::UTC);
    (
        now.strftime("%Y%m%dT%H%M%SZ").to_string(),
        now.strftime("%Y%m%d").to_string(),
    )
}

fn host_of(endpoint: &str) -> Result<String, String> {
    let rest = endpoint
        .strip_prefix("https://")
        .or_else(|| endpoint.strip_prefix("http://"))
        .ok_or_else(|| "the R2 endpoint must be http(s)".to_string())?;
    Ok(rest.split('/').next().unwrap_or(rest).to_string())
}

fn authorization(
    settings: &R2Settings,
    amz_date: &str,
    day: &str,
    host: &str,
    uri: &str,
) -> String {
    let scope = format!("{day}/auto/s3/aws4_request");
    let canonical = format!(
        "PUT\n{uri}\n\nhost:{host}\nx-amz-content-sha256:UNSIGNED-PAYLOAD\nx-amz-date:{amz_date}\n\nhost;x-amz-content-sha256;x-amz-date\nUNSIGNED-PAYLOAD"
    );
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        hex(&Sha256::digest(canonical.as_bytes()))
    );
    let mut key = hmac(
        format!("AWS4{}", settings.secret_access_key).as_bytes(),
        day.as_bytes(),
    );
    key = hmac(&key, b"auto");
    key = hmac(&key, b"s3");
    key = hmac(&key, b"aws4_request");
    let signature = hex(&hmac(&key, string_to_sign.as_bytes()));
    format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature={signature}",
        settings.access_key_id
    )
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn encode_path(path: &str) -> String {
    path.split('/')
        .map(encode_segment)
        .collect::<Vec<_>>()
        .join("/")
}

fn encode_segment(segment: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
