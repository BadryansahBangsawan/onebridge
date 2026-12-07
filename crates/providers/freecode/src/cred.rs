//! The freecode credential document (the shape the old bridge kept in
//! `credentials.json`) and the small calendar math it needs for `expiresAt`.

use ob_core::{ChatError, Kind, Secret};
use serde::{Deserialize, Serialize};

/// Refresh this long before the access token expires (PRD §5.6.1).
pub const REFRESH_SKEW_SECS: i64 = 60;

#[derive(Clone, Serialize, Deserialize)]
pub struct Credential {
    /// `freecode-cli`; kept in the document so an imported file stays usable.
    #[serde(rename = "clientID", default = "default_client_id")]
    pub client_id: String,
    #[serde(rename = "dpopPrivJWK")]
    pub dpop_priv_jwk: String,
    #[serde(rename = "accessToken")]
    pub access_token: String,
    #[serde(rename = "refreshToken")]
    pub refresh_token: String,
    #[serde(rename = "idToken", default, skip_serializing_if = "String::is_empty")]
    pub id_token: String,
    #[serde(rename = "expiresAt", default)]
    pub expires_at: String,
    #[serde(rename = "apiURL", default, skip_serializing_if = "String::is_empty")]
    pub api_url: String,
    #[serde(rename = "authURL", default, skip_serializing_if = "String::is_empty")]
    pub auth_url: String,
}

pub fn default_client_id() -> String {
    "freecode-cli".to_string()
}

impl std::fmt::Debug for Credential {
    /// Never print tokens or the private key, even when a credential ends up in
    /// a log line or an error report.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credential")
            .field("client_id", &self.client_id)
            .field("access_token", &"[redacted]")
            .field("refresh_token", &"[redacted]")
            .field("dpop_priv_jwk", &"[redacted]")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

impl Credential {
    pub fn parse(secret: &Secret) -> Result<Self, ChatError> {
        let raw = secret
            .expose_str()
            .ok_or_else(|| ChatError::new(Kind::Auth, "freecode credential is not text"))?;
        let credential: Self = serde_json::from_str(raw)
            .map_err(|_| ChatError::new(Kind::Auth, "freecode credential is not readable"))?;
        if credential.dpop_priv_jwk.is_empty() || credential.refresh_token.is_empty() {
            return Err(ChatError::new(
                Kind::Auth,
                "freecode credential is incomplete: log in again",
            ));
        }
        Ok(credential)
    }

    pub fn to_secret(&self) -> Result<Secret, ChatError> {
        let raw = serde_json::to_string(self)
            .map_err(|_| ChatError::new(Kind::Upstream, "encode freecode credential"))?;
        Ok(Secret::new(raw.into_bytes()))
    }

    pub fn expires_at_unix(&self) -> Option<i64> {
        parse_rfc3339(&self.expires_at)
    }

    /// Usable without a refresh right now.
    pub fn is_fresh(&self, now_unix: i64) -> bool {
        !self.access_token.is_empty()
            && self
                .expires_at_unix()
                .is_some_and(|expiry| expiry - REFRESH_SKEW_SECS > now_unix)
    }

    pub fn apply_token(&mut self, response: &TokenResponse) {
        self.access_token = response.access_token.clone();
        if let Some(refresh) = response.refresh_token.as_deref().filter(|t| !t.is_empty()) {
            // The server rotates the refresh token; the new one must replace the
            // old one here or the next refresh spends a dead token.
            self.refresh_token = refresh.to_string();
        }
        if let Some(id_token) = response.id_token.as_deref().filter(|t| !t.is_empty()) {
            self.id_token = id_token.to_string();
        }
        let expires_in = response.expires_in().unwrap_or(3600);
        self.expires_at = rfc3339_from_unix(unix_now() + expires_in);
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct TokenResponse {
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub id_token: Option<String>,
    #[serde(default)]
    pub expires_in: Option<i64>,
    #[serde(default)]
    pub expires_in_seconds: Option<i64>,
}

impl TokenResponse {
    pub fn expires_in(&self) -> Option<i64> {
        self.expires_in
            .filter(|s| *s > 0)
            .or_else(|| self.expires_in_seconds.filter(|s| *s > 0))
    }
}

pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

pub fn unix_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

/// Parses the `YYYY-MM-DDTHH:MM:SS[.fff](Z|±HH:MM)` form the auth server emits,
/// without pulling a date library into the hot crate.
pub fn parse_rfc3339(text: &str) -> Option<i64> {
    let text = text.trim();
    let (date, rest) = text.split_once('T').or_else(|| text.split_once(' '))?;
    let mut ymd = date.split('-');
    let year: i64 = ymd.next()?.parse().ok()?;
    let month: i64 = ymd.next()?.parse().ok()?;
    let day: i64 = ymd.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (clock, offset_secs) = match rest.find(['Z', 'z']) {
        Some(index) => (&rest[..index], 0),
        None => {
            let index = rest.rfind(['+', '-'])?;
            let sign = if rest.as_bytes()[index] == b'-' {
                -1
            } else {
                1
            };
            let offset = &rest[index + 1..];
            let (hours, minutes) = offset.split_once(':')?;
            let hours: i64 = hours.parse().ok()?;
            let minutes: i64 = minutes.parse().ok()?;
            (&rest[..index], sign * (hours * 3600 + minutes * 60))
        }
    };
    let (hms, fraction) = match clock.split_once('.') {
        Some((hms, fraction)) => (hms, Some(fraction)),
        None => (clock, None),
    };
    let mut hms = hms.split(':');
    let hour: i64 = hms.next()?.parse().ok()?;
    let minute: i64 = hms.next()?.parse().ok()?;
    let second: i64 = hms.next()?.parse().ok()?;
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    // Fractional seconds are truncated: expiry only needs second resolution.
    if let Some(fraction) = fraction
        && !fraction.is_empty()
        && !fraction.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    Some(
        days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second
            - offset_secs,
    )
}

pub fn rfc3339_from_unix(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    let seconds = unix.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        seconds / 3600,
        (seconds % 3600) / 60,
        seconds % 60
    )
}

/// Formats a Unix millisecond timestamp as `YYYY-MM-DDTHH:MM:SS.mmmZ`, matching
/// `time.Now().UTC().Format("2006-01-02T15:04:05.000Z")` in the old bridge.
pub fn rfc3339_millis_from_unix_ms(unix_ms: i64) -> String {
    let secs = unix_ms.div_euclid(1_000);
    let millis = unix_ms.rem_euclid(1_000);
    let days = secs.div_euclid(86_400);
    let seconds = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        seconds / 3600,
        (seconds % 3600) / 60,
        seconds % 60
    )
}

/// Howard Hinnant's days-from-civil, valid for the proleptic Gregorian calendar.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_index = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = month_index + if month_index < 10 { 3 } else { -9 };
    (year + i64::from(month <= 2), month, day)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn parses_the_auth_server_timestamp() {
        assert_eq!(parse_rfc3339("2026-11-21T10:00:00Z"), Some(1_795_255_200));
        assert_eq!(
            parse_rfc3339("2026-11-21T10:00:00.123Z"),
            Some(1_795_255_200)
        );
        assert_eq!(
            parse_rfc3339("2026-11-21T12:00:00+02:00"),
            Some(1_795_255_200)
        );
        assert_eq!(parse_rfc3339("not a date"), None);
        assert_eq!(parse_rfc3339("2026-13-01T00:00:00Z"), None);
    }

    #[test]
    fn formats_back_to_the_same_instant() {
        for unix in [0, 1_795_255_200, 1_000_000_000, 1_924_991_999] {
            let text = rfc3339_from_unix(unix);
            assert_eq!(parse_rfc3339(&text), Some(unix), "{text}");
        }
        assert_eq!(
            rfc3339_millis_from_unix_ms(1_795_255_200_045),
            "2026-11-21T10:00:00.045Z"
        );
        assert_eq!(rfc3339_millis_from_unix_ms(0), "1970-01-01T00:00:00.000Z");
    }

    #[test]
    fn debug_never_prints_a_token() {
        let credential = Credential {
            client_id: default_client_id(),
            dpop_priv_jwk: "private-key-material".into(),
            access_token: "access-secret".into(),
            refresh_token: "refresh-secret".into(),
            id_token: String::new(),
            expires_at: String::new(),
            api_url: String::new(),
            auth_url: String::new(),
        };
        let rendered = format!("{credential:?}");
        assert!(!rendered.contains("access-secret"));
        assert!(!rendered.contains("refresh-secret"));
        assert!(!rendered.contains("private-key-material"));
        assert!(rendered.contains("[redacted]"));
    }

    #[test]
    fn a_token_within_the_skew_is_stale() {
        let mut credential = Credential {
            client_id: default_client_id(),
            dpop_priv_jwk: "k".into(),
            access_token: "a".into(),
            refresh_token: "r".into(),
            id_token: String::new(),
            expires_at: rfc3339_from_unix(1000),
            api_url: String::new(),
            auth_url: String::new(),
        };
        // The token is refreshed 60s before expiry: fresh means expiry - 60 > now.
        assert!(credential.is_fresh(939));
        assert!(!credential.is_fresh(940));
        assert!(credential.is_fresh(900));
        credential.apply_token(&TokenResponse {
            access_token: "b".into(),
            refresh_token: Some("r2".into()),
            id_token: None,
            expires_in: Some(3600),
            expires_in_seconds: None,
        });
        assert_eq!(credential.access_token, "b");
        assert_eq!(credential.refresh_token, "r2");
        assert!(credential.is_fresh(unix_now()));
    }
}
