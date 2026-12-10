//! Google session cookie jar, borrowed behaviour from gsb `internal/cookies/jar.go`.
//!
//! The jar keeps only the 23 names Gemini Web uses, in that canonical wire order. Cookies
//! outside the set are dropped: Google's rotating session cookies are the only state that
//! matters, and keeping unknown names would make the wire order depend on the browser that
//! exported the jar.
//!
//! Debug output never prints a value: a cookie is a full account session.

use std::{
    collections::BTreeMap,
    fmt,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ob_core::{ChatError, Kind, Secret};
use sha1::Digest as _;

/// Canonical order, identical to gsb's `EssentialNames` (`internal/cookies/jar.go:19`).
pub const ESSENTIAL_NAMES: [&str; 23] = [
    "SID",
    "HSID",
    "SSID",
    "APISID",
    "SAPISID",
    "OSID",
    "__Secure-OSID",
    "__Secure-1PSID",
    "__Secure-1PAPISID",
    "__Secure-3PSID",
    "__Secure-3PAPISID",
    "__Secure-1PSIDTS",
    "__Secure-3PSIDTS",
    "SIDCC",
    "__Secure-1PSIDCC",
    "__Secure-3PSIDCC",
    "NID",
    "AEC",
    "LSID",
    "__Host-1PLSID",
    "__Host-3PLSID",
    "__Host-GAPS",
    "ACCOUNT_CHOOSER",
];

fn canonical_index(name: &str) -> Option<usize> {
    ESSENTIAL_NAMES.iter().position(|n| *n == name)
}

/// The working jars on bbserver hold 17 of the 23 names (no `AEC`, `LSID`, `__Host-*`,
/// `ACCOUNT_CHOOSER`): a subset is accepted, the names present are kept.
pub const CORE_ANY_OF: [&[&str]; 4] = [
    &["SID"],
    &["__Secure-1PSID", "__Secure-3PSID"],
    &["SAPISID"],
    &["OSID", "__Secure-OSID"],
];

/// A parsed Google cookie jar. `Clone` is cheap enough for the hot path (at most 23 pairs).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Jar {
    values: BTreeMap<&'static str, String>,
}

impl Jar {
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    /// Names in canonical order, for diagnostics that must not reveal values.
    pub fn names(&self) -> Vec<&'static str> {
        ESSENTIAL_NAMES
            .iter()
            .copied()
            .filter(|name| self.values.contains_key(name))
            .collect()
    }

    /// Splits a Cookie header (or an F12 "Copy as cURL" header block) into known cookies.
    /// Duplicates keep the last value, as a browser does.
    pub fn parse(header: &str) -> Self {
        let header = collapse_cookie_lines(header);
        let mut values = BTreeMap::new();
        for part in header.split(';') {
            let part = strip_cookie_prefix(part.trim());
            let Some((name, value)) = part.split_once('=') else {
                continue;
            };
            let name = name.trim();
            let Some(canonical) = canonical_index(name).map(|i| ESSENTIAL_NAMES[i]) else {
                continue;
            };
            let value = strip_quotes(value.trim());
            if value.is_empty() {
                continue;
            }
            values.insert(canonical, value.to_string());
        }
        Self { values }
    }

    /// Canonical Cookie header value. Unknown names are never emitted.
    pub fn header(&self) -> String {
        let mut out = String::new();
        for name in self.names() {
            if let Some(value) = self.values.get(name) {
                if !out.is_empty() {
                    out.push_str("; ");
                }
                out.push_str(name);
                out.push('=');
                out.push_str(value);
            }
        }
        out
    }

    /// The core-cookie check of PRD §5.6.1: a working jar needs one cookie from each group.
    /// Returns the missing descriptions for an actionable error, never values.
    pub fn missing_core(&self) -> Vec<String> {
        CORE_ANY_OF
            .iter()
            .filter(|group| group.iter().all(|name| !self.values.contains_key(name)))
            .map(|group| group.join(" or "))
            .collect()
    }

    pub fn require_core(&self) -> Result<(), ChatError> {
        let missing = self.missing_core();
        if missing.is_empty() {
            return Ok(());
        }
        Err(ChatError::new(
            Kind::Auth,
            format!(
                "gemini cookie jar is missing core cookies: {}; import the Cookie header from https://gemini.google.com/app or use Login with Google",
                missing.join(", ")
            ),
        )
        .with_code("missing_core_cookies"))
    }

    /// Merges `Set-Cookie` response headers, honouring deletion markers (`Max-Age<=0`,
    /// expired `Expires`, empty/"deleted" value). Returns whether anything changed.
    pub fn absorb_set_cookie(&mut self, set_cookies: &[String], now: SystemTime) -> bool {
        let unix_now = unix_seconds(now);
        let mut changed = false;
        for raw in set_cookies {
            let (head, attrs) = raw.split_once(';').unwrap_or((raw.as_str(), ""));
            let Some((name, value)) = head.split_once('=') else {
                continue;
            };
            let name = name.trim();
            let Some(canonical) = canonical_index(name).map(|i| ESSENTIAL_NAMES[i]) else {
                continue;
            };
            let value = strip_quotes(value.trim());
            if is_deletion(value, attrs, unix_now) {
                if self.values.remove(canonical).is_some() {
                    changed = true;
                }
                continue;
            }
            if value.is_empty() {
                continue;
            }
            if self.values.get(canonical).map(String::as_str) != Some(value) {
                self.values.insert(canonical, value.to_string());
                changed = true;
            }
        }
        changed
    }

    /// Applies to this jar only what changed from `before` to `after` (a cookie set, changed
    /// or removed). A network call works on a copy of the jar; writing that whole copy back
    /// would undo a rotation that landed on the live jar while the call was in flight.
    /// Returns whether this jar changed.
    pub fn apply_delta(&mut self, before: &Jar, after: &Jar) -> bool {
        let mut changed = false;
        for name in ESSENTIAL_NAMES {
            let new = after.values.get(name);
            if before.values.get(name) == new {
                continue;
            }
            match new {
                Some(value) => {
                    if self.values.get(name) != Some(value) {
                        self.values.insert(name, value.clone());
                        changed = true;
                    }
                }
                None => changed |= self.values.remove(name).is_some(),
            }
        }
        changed
    }

    /// True when a Set-Cookie list updates a session cookie (gsb's
    /// `hasEssentialCookieUpdate`). A deletion alone does not count as a rotation.
    pub fn has_essential_update(set_cookies: &[String], now: SystemTime) -> bool {
        let unix_now = unix_seconds(now);
        set_cookies.iter().any(|raw| {
            let (head, attrs) = raw.split_once(';').unwrap_or((raw.as_str(), ""));
            let Some((name, value)) = head.split_once('=') else {
                return false;
            };
            if canonical_index(name.trim()).is_none() {
                return false;
            }
            let value = strip_quotes(value.trim());
            !value.is_empty() && !is_deletion(value, attrs, unix_now)
        })
    }
}

impl fmt::Debug for Jar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Jar")
            .field("cookies", &self.names())
            .finish()
    }
}

/// How the account secret is shaped: a bare Cookie header, or gsb's credential JSON with a
/// `cookies` field. The original document is kept so rotation does not drop imported fields.
#[derive(Clone)]
pub struct Credential {
    pub jar: Jar,
    /// Persisted bootstrap tokens (`at`, `bl`, `fSid`) when the imported file carried them.
    pub tokens: Option<Tokens>,
    pub email: Option<String>,
    pub auth_user: u32,
    /// gsb `BRIDGE_BL_OVERRIDE`: pin the build label instead of taking cfb2h from /app.
    pub bl_override: Option<String>,
    /// Last `_reqid` saved in a gsb credential JSON (`lastReqId`), when `>= 100_000`.
    pub last_req_id: Option<i64>,
    document: Option<serde_json::Value>,
}

/// Bootstrap values from the /app page. `at` is the SNlM0e XSRF token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tokens {
    pub at: String,
    pub bl: String,
    pub fsid: String,
}

impl Credential {
    pub fn from_secret(secret: &Secret) -> Result<Self, ChatError> {
        let text = secret.expose_str().ok_or_else(|| {
            ChatError::new(Kind::Auth, "gemini credential is not UTF-8 text")
                .with_code("invalid_credential")
        })?;
        Self::parse(text, None, None)
    }

    /// `meta` supplies `auth_user` / `bl` when the secret is a bare Cookie header.
    pub fn from_account(account: &ob_core::Account) -> Result<Self, ChatError> {
        let text = account.secret.expose_str().ok_or_else(|| {
            ChatError::new(Kind::Auth, "gemini credential is not UTF-8 text")
                .with_code("invalid_credential")
        })?;
        Self::parse(text, Some(&account.meta), Some(account))
    }

    fn parse(
        text: &str,
        meta: Option<&serde_json::Value>,
        account: Option<&ob_core::Account>,
    ) -> Result<Self, ChatError> {
        let trimmed = text.trim();
        let mut document = None;
        let mut cookies = trimmed.to_string();
        let mut email = None;
        let mut auth_user = 0u32;
        let mut bl_override = None;
        let mut last_req_id = None;
        let mut tokens = None;

        if trimmed.starts_with('{') {
            let value: serde_json::Value = serde_json::from_str(trimmed).map_err(|error| {
                ChatError::new(
                    Kind::Auth,
                    format!("gemini credential JSON could not be parsed: {error}"),
                )
                .with_code("invalid_credential")
            })?;
            let object = value.as_object().ok_or_else(|| {
                ChatError::new(Kind::Auth, "gemini credential JSON must be an object")
                    .with_code("invalid_credential")
            })?;
            cookies = object
                .get("cookies")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            email = object
                .get("email")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            auth_user = object
                .get("authUser")
                .or_else(|| object.get("auth_user"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
            bl_override = object
                .get("bl")
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
                .map(str::to_string);
            let at = object.get("at").and_then(|v| v.as_str()).unwrap_or("");
            let bl = object.get("bl").and_then(|v| v.as_str()).unwrap_or("");
            let fsid = object
                .get("fSid")
                .or_else(|| object.get("f_sid"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if !fsid.is_empty() {
                last_req_id = object
                    .get("lastReqId")
                    .or_else(|| object.get("last_req_id"))
                    .and_then(|v| v.as_i64())
                    .filter(|v| *v >= 100_000);
            }
            if !at.is_empty() && !fsid.is_empty() {
                tokens = Some(Tokens {
                    at: at.to_string(),
                    bl: bl.to_string(),
                    fsid: fsid.to_string(),
                });
            }
            document = Some(value);
        }

        if let Some(meta) = meta {
            if auth_user == 0 {
                auth_user = meta.get("auth_user").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            }
            if bl_override.is_none() {
                bl_override = meta
                    .get("bl")
                    .and_then(|v| v.as_str())
                    .filter(|v| !v.is_empty())
                    .map(str::to_string);
            }
            if email.is_none() {
                email = meta
                    .get("email")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
            }
        }
        if let Some(account) = account
            && auth_user == 0
        {
            auth_user = account
                .meta
                .get("auth_user")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
        }

        let jar = Jar::parse(&cookies);
        Ok(Self {
            jar,
            tokens,
            email,
            auth_user,
            bl_override,
            last_req_id,
            document,
        })
    }

    /// Serialises back into the shape it was imported as. The JSON form keeps every imported
    /// field and replaces only `cookies`, so an export/import round trip loses nothing.
    pub fn to_secret(&self) -> Secret {
        if let Some(document) = &self.document {
            let mut object = document.clone();
            if let Some(map) = object.as_object_mut() {
                map.insert(
                    "cookies".to_string(),
                    serde_json::Value::String(self.jar.header()),
                );
                if let Some(tokens) = &self.tokens {
                    map.insert(
                        "at".to_string(),
                        serde_json::Value::String(tokens.at.clone()),
                    );
                    map.insert(
                        "bl".to_string(),
                        serde_json::Value::String(tokens.bl.clone()),
                    );
                    map.insert(
                        "fSid".to_string(),
                        serde_json::Value::String(tokens.fsid.clone()),
                    );
                }
            }
            // Serialising a `Value` cannot fail; an empty secret would be an auth error, not
            // a panic in the request path.
            return Secret::new(serde_json::to_vec(&object).unwrap_or_default());
        }
        Secret::new(self.jar.header().into_bytes())
    }
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credential")
            .field("jar", &self.jar)
            .field("email", &self.email)
            .field("auth_user", &self.auth_user)
            .field("has_tokens", &self.tokens.is_some())
            .finish()
    }
}

/// `Authorization: SAPISIDHASH <unix>_<sha1("<unix> <sapisid> <origin>")>`, required by the
/// batchexecute calls that list models and quota (`jar.go:224`). `StreamGenerate` does not
/// use it (the XSRF token travels as `at` in the form).
pub fn sapisid_hash(jar: &Jar, origin: &str, unix_secs: i64) -> Option<String> {
    let sapisid = jar.get("SAPISID")?;
    let origin = if origin.is_empty() {
        "https://gemini.google.com"
    } else {
        origin
    };
    let payload = format!("{unix_secs} {sapisid} {origin}");
    let mut digest = sha1::Sha1::new();
    sha1::Digest::update(&mut digest, payload.as_bytes());
    let bytes = digest.finalize();
    Some(format!("SAPISIDHASH {unix_secs}_{}", hex(bytes.as_slice())))
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn strip_cookie_prefix(s: &str) -> &str {
    let s = s.trim();
    if s.len() >= 7 && s[..7].eq_ignore_ascii_case("cookie:") {
        s[7..].trim()
    } else {
        s
    }
}

/// `ParseHeader` accepts a full F12 header block: join its `cookie:` lines.
fn collapse_cookie_lines(header: &str) -> String {
    if !header.contains('\n') {
        return strip_cookie_prefix(header).to_string();
    }
    let mut lines = Vec::new();
    for line in header.replace("\r\n", "\n").split('\n') {
        let line = line.trim();
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("cookie:") {
            let value = line[7..].trim();
            if !value.is_empty() {
                lines.push(value.to_string());
            }
        }
    }
    if lines.is_empty() {
        strip_cookie_prefix(header).to_string()
    } else {
        lines.join("; ")
    }
}

fn strip_quotes(value: &str) -> &str {
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

fn is_deletion(value: &str, attrs: &str, unix_now: i64) -> bool {
    if value.is_empty() || value.eq_ignore_ascii_case("deleted") || value == "\"\"" {
        return true;
    }
    for attribute in attrs.split(';') {
        let Some((key, raw)) = attribute.trim().split_once('=') else {
            continue;
        };
        match key.trim().to_ascii_lowercase().as_str() {
            "max-age" => {
                if let Ok(seconds) = raw.trim().parse::<i64>()
                    && seconds <= 0
                {
                    return true;
                }
            }
            "expires" => {
                let raw = strip_quotes(raw.trim());
                if let Some(expiry) = parse_http_date(raw)
                    && expiry < unix_now
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

fn unix_seconds(now: SystemTime) -> i64 {
    now.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Parses the three date shapes `net/http.ParseTime` accepts (RFC 1123, RFC 850, ANSI C),
/// plus the dashed variants gsb handles. Returns Unix seconds.
fn parse_http_date(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    let mut parts = raw.split_whitespace();
    let mut first = parts.next()?;
    if first.ends_with(',') {
        // RFC 1123 ("Mon, 02 Jan 2006 ...") or RFC 850 ("Monday, 02-Jan-06 ...").
        first = parts.next()?;
    }
    // ANSI C: "Mon Jan  2 15:04:05 2006" — weekday, month, day, clock, year.
    if !first.contains('-') && !first.chars().next()?.is_ascii_digit() {
        let month_token = if is_weekday(first) {
            parts.next()?
        } else {
            first
        };
        let month = month_number(month_token)?;
        let day = parts.next()?.parse::<u32>().ok()?;
        let (hour, minute, second) = parse_clock(parts.next()?)?;
        let year = parts.next()?.parse::<i32>().ok()?;
        return Some(to_unix(year, month, day, hour, minute, second));
    }
    let (day, month, year) = if let Some((day, rest)) = first.split_once('-') {
        // RFC 850: day-Mon-year, where the year is part of the same token
        // ("02-Jan-06" / "02-Jan-2006").
        let (month, year) = rest.split_once('-')?;
        let month = month_number(month)?;
        let year = year.parse::<i32>().ok()?;
        (day.parse::<u32>().ok()?, month, normalize_year(year))
    } else {
        let day = first.parse::<u32>().ok()?;
        let month = month_number(parts.next()?)?;
        let year = parts.next()?.parse::<i32>().ok()?;
        (day, month, normalize_year(year))
    };
    let (hour, minute, second) = parse_clock(parts.next()?)?;
    Some(to_unix(year, month, day, hour, minute, second))
}

fn is_weekday(value: &str) -> bool {
    value.get(..3).is_some_and(|prefix| {
        matches!(
            prefix.to_ascii_lowercase().as_str(),
            "mon" | "tue" | "wed" | "thu" | "fri" | "sat" | "sun"
        )
    })
}

fn normalize_year(year: i32) -> i32 {
    if year < 100 {
        if year < 70 { 2000 + year } else { 1900 + year }
    } else {
        year
    }
}

fn parse_clock(value: &str) -> Option<(u32, u32, u32)> {
    let mut parts = value.split(':');
    let hour = parts.next()?.parse().ok()?;
    let minute = parts.next()?.parse().ok()?;
    let second = parts.next()?.parse().ok()?;
    Some((hour, minute, second))
}

fn month_number(value: &str) -> Option<u32> {
    let value = value.get(..3)?.to_ascii_lowercase();
    Some(match value.as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    })
}

fn to_unix(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> i64 {
    let days = days_from_civil(year, month, day);
    days * 86_400 + hour as i64 * 3_600 + minute as i64 * 60 + second as i64
}

/// Howard Hinnant's days-from-civil algorithm.
fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year } as i64;
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let month = month as i64;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Clamps a rotation interval to [60 s, 1 h], defaulting to 9 minutes (`rotate.go:45`).
pub fn clamp_rotate_interval(next: Option<Duration>, default: Option<Duration>) -> Duration {
    let mut value = next.or(default).unwrap_or(Duration::from_secs(9 * 60));
    if value.is_zero() {
        value = Duration::from_secs(9 * 60);
    }
    value.clamp(Duration::from_secs(60), Duration::from_secs(3600))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const FULL: &str = "SID=s1; HSID=h1; SSID=ss1; APISID=a1; SAPISID=sap1; OSID=o1; __Secure-OSID=so1; __Secure-1PSID=p1; __Secure-1PAPISID=pa1; __Secure-3PSID=p3; __Secure-3PAPISID=pa3; __Secure-1PSIDTS=t1; __Secure-3PSIDTS=t3; SIDCC=c1; __Secure-1PSIDCC=c2; __Secure-3PSIDCC=c3; NID=n1; AEC=ae1; LSID=l1; __Host-1PLSID=hp1; __Host-3PLSID=hp3; __Host-GAPS=hg1; ACCOUNT_CHOOSER=ac1";

    #[test]
    fn parses_all_essential_cookies_in_canonical_order() {
        let jar = Jar::parse(&format!("Cookie: {FULL}"));
        assert_eq!(jar.len(), 23);
        assert_eq!(jar.header(), FULL);
        assert_eq!(jar.names()[0], "SID");
        assert_eq!(jar.names()[5], "OSID");
    }

    #[test]
    fn a_17_cookie_subset_is_accepted_and_keeps_what_is_present() {
        // The M0 spike's working jar: 23 minus AEC, LSID, __Host-*, ACCOUNT_CHOOSER.
        let subset = FULL
            .split("; ")
            .filter(|pair| {
                !matches!(
                    pair.split('=').next(),
                    Some(
                        "AEC"
                            | "LSID"
                            | "__Host-1PLSID"
                            | "__Host-3PLSID"
                            | "__Host-GAPS"
                            | "ACCOUNT_CHOOSER"
                    )
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        let jar = Jar::parse(&subset);
        assert_eq!(jar.len(), 17);
        assert!(jar.require_core().is_ok());
        assert_eq!(jar.header(), subset);
    }

    #[test]
    fn missing_core_group_is_reported_without_values() {
        let jar = Jar::parse("SID=s1; SAPISID=sap1; __Secure-1PSID=p1");
        let error = jar.require_core().unwrap_err();
        assert_eq!(error.kind, Kind::Auth);
        assert_eq!(error.code.as_deref(), Some("missing_core_cookies"));
        assert!(error.message.contains("OSID or __Secure-OSID"));
        assert!(!error.message.contains("s1"));
        assert!(!error.message.contains("sap1"));
    }

    #[test]
    fn multiline_cookie_headers_and_quotes_are_understood() {
        let raw = "GET /app HTTP/2\nHost: gemini.google.com\ncookie: SID=\"s2\"; SAPISID=s1\ncookie: OSID=o1; __Secure-1PSID=p1\nAccept: */*";
        let jar = Jar::parse(raw);
        assert_eq!(jar.get("SID"), Some("s2"));
        assert_eq!(jar.get("SAPISID"), Some("s1"));
        assert_eq!(jar.get("OSID"), Some("o1"));
        assert!(jar.require_core().is_ok());
    }

    #[test]
    fn unknown_cookies_are_not_emitted() {
        let jar = Jar::parse("SID=s1; SAPISID=sap1; OSID=o1; __Secure-1PSID=p1; TRACKER=x");
        assert_eq!(jar.len(), 4);
        assert!(!jar.header().contains("TRACKER"));
    }

    #[test]
    fn set_cookie_absorbs_values_and_honours_every_deletion_marker() {
        let mut jar = Jar::parse(FULL);
        let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let changed = jar.absorb_set_cookie(
            &[
                "__Secure-1PSIDTS=fresh; Path=/; Secure; HttpOnly".to_string(),
                "SIDCC=; Max-Age=0; Path=/".to_string(),
                "__Secure-1PSIDCC=deleted; Path=/".to_string(),
                "__Secure-3PSIDCC=\"\"; Path=/".to_string(),
                "NID=n2; Expires=Thu, 01 Jan 1970 00:00:00 GMT".to_string(),
                "AEC=still-here; Expires=Fri, 01 Jan 2100 00:00:00 GMT".to_string(),
                "UNKNOWN=ignored".to_string(),
            ],
            now,
        );
        assert!(changed);
        assert_eq!(jar.get("__Secure-1PSIDTS"), Some("fresh"));
        for removed in ["SIDCC", "__Secure-1PSIDCC", "__Secure-3PSIDCC", "NID"] {
            assert_eq!(jar.get(removed), None, "{removed} should be deleted");
        }
        assert_eq!(jar.get("AEC"), Some("still-here"));
        assert!(!jar.header().contains("UNKNOWN"));
    }

    #[test]
    fn rfc850_and_ansi_dates_are_understood() {
        assert_eq!(
            parse_http_date("Monday, 02-Jan-06 15:04:05 GMT"),
            Some(1_136_214_245)
        );
        assert_eq!(
            parse_http_date("Mon Jan  2 15:04:05 2006"),
            Some(1_136_214_245)
        );
    }

    #[test]
    fn expired_and_future_expires_are_compared_to_now() {
        let mut jar = Jar::parse(FULL);
        let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000); // 2027-01-15
        jar.absorb_set_cookie(
            &[
                "NID=n2; Expires=Wed, 01 Jan 2025 00:00:00 GMT".to_string(),
                "AEC=ae2; Expires=Mon, 01 Jan 2029 00:00:00 GMT".to_string(),
            ],
            now,
        );
        assert_eq!(jar.get("NID"), None);
        assert_eq!(jar.get("AEC"), Some("ae2"));
    }

    #[test]
    fn deletion_only_is_not_a_rotation() {
        let now = UNIX_EPOCH;
        let set_cookies = vec!["SIDCC=; Max-Age=0".to_string()];
        assert!(!Jar::has_essential_update(&set_cookies, now));
        assert!(Jar::has_essential_update(&["SIDCC=new".to_string()], now));
    }

    #[test]
    fn rotate_interval_clamps_to_minute_and_hour() {
        assert_eq!(
            clamp_rotate_interval(None, None),
            Duration::from_secs(9 * 60)
        );
        assert_eq!(
            clamp_rotate_interval(Some(Duration::from_secs(5)), None),
            Duration::from_secs(60)
        );
        assert_eq!(
            clamp_rotate_interval(Some(Duration::from_secs(7200)), None),
            Duration::from_secs(3600)
        );
        assert_eq!(
            clamp_rotate_interval(None, Some(Duration::from_secs(20 * 60))),
            Duration::from_secs(20 * 60)
        );
        assert_eq!(
            clamp_rotate_interval(Some(Duration::ZERO), None),
            Duration::from_secs(9 * 60)
        );
    }

    #[test]
    fn credential_round_trips_raw_and_json_secrets() {
        let raw = Secret::new(b"SID=s1; SAPISID=sap1; OSID=o1; __Secure-1PSID=p1".to_vec());
        let cred = Credential::from_secret(&raw).unwrap();
        assert!(cred.jar.require_core().is_ok());
        assert_eq!(
            cred.to_secret().expose_str(),
            Some("SID=s1; SAPISID=sap1; OSID=o1; __Secure-1PSID=p1")
        );

        let json = br#"{"kind":"gemini-web","name":"main","email":"a@b.test","cookies":"SID=s1; SAPISID=sap1; OSID=o1; __Secure-1PSID=p1","at":"tok","fSid":"fs","bl":"build","authUser":2,"custom":42}"#;
        let cred = Credential::from_secret(&Secret::new(json.to_vec())).unwrap();
        assert_eq!(cred.email.as_deref(), Some("a@b.test"));
        assert_eq!(cred.auth_user, 2);
        assert_eq!(cred.bl_override.as_deref(), Some("build"));
        assert_eq!(cred.tokens.as_ref().map(|t| t.at.as_str()), Some("tok"));
        let saved: serde_json::Value = serde_json::from_slice(cred.to_secret().expose()).unwrap();
        assert_eq!(saved["custom"], 42);
        assert_eq!(saved["email"], "a@b.test");
        assert_eq!(
            saved["cookies"],
            "SID=s1; SAPISID=sap1; OSID=o1; __Secure-1PSID=p1"
        );
        assert_eq!(saved["at"], "tok");
    }

    #[test]
    fn sapisid_hash_matches_the_documented_google_scheme() {
        let jar = Jar::parse("SAPISID=sap1");
        let got = sapisid_hash(&jar, "https://gemini.google.com", 1_700_000_000).unwrap();
        // echo -n "1700000000 sap1 https://gemini.google.com" | sha1sum
        assert_eq!(
            got,
            "SAPISIDHASH 1700000000_fa9228810464948e78a3ad2bfa20fe191f511be4"
        );
        assert_eq!(sapisid_hash(&Jar::default(), "x", 1), None);
    }

    #[test]
    fn debug_never_prints_values() {
        let jar = Jar::parse("SID=super-secret; SAPISID=also-secret");
        let text = format!("{jar:?}");
        assert!(!text.contains("super-secret"));
        assert!(!text.contains("also-secret"));
        assert!(text.contains("SID"));
    }
}
