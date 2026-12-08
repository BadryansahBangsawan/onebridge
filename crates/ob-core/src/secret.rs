//! Opaque secret bytes: cookies, tokens, keys. Never printed.

use std::fmt;

/// Secret bytes. `Debug` prints only the length; there is no `Display`.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Vec<u8>);

impl Secret {
    pub fn new(bytes: impl Into<Vec<u8>>) -> Self {
        Self(bytes.into())
    }

    pub fn expose(&self) -> &[u8] {
        &self.0
    }

    /// The secret as UTF-8 text, when it is text (tokens, cookie jars as JSON).
    pub fn expose_str(&self) -> Option<&str> {
        std::str::from_utf8(&self.0).ok()
    }

    /// The last four characters, for display in admin responses. A JSON credential ends in
    /// punctuation, so its hint comes from its token: the refresh token, else the access
    /// token or key, else its longest text value.
    pub fn last4(&self) -> String {
        let text = String::from_utf8_lossy(&self.0);
        if let Ok(serde_json::Value::Object(fields)) = serde_json::from_str(&text) {
            const TOKENS: [&str; 8] = [
                "refresh_token",
                "refreshToken",
                "access_token",
                "accessToken",
                "api_key",
                "apiKey",
                "token",
                "key",
            ];
            let token = TOKENS
                .iter()
                .find_map(|name| fields.get(*name).and_then(serde_json::Value::as_str))
                .or_else(|| {
                    fields
                        .values()
                        .filter_map(serde_json::Value::as_str)
                        .max_by_key(|value| value.len())
                });
            return token.map(tail4).unwrap_or_default();
        }
        tail4(&text)
    }
}

fn tail4(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    chars[chars.len().saturating_sub(4)..].iter().collect()
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Secret({} bytes)", self.0.len())
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        // Best effort: overwrite before freeing. Not a guarantee against copies.
        for b in self.0.iter_mut() {
            *b = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_secret_shows_its_last_four_characters() {
        assert_eq!(Secret::new("sk-abcdef1234").last4(), "1234");
        assert_eq!(Secret::new("ab").last4(), "ab");
    }

    #[test]
    fn a_json_credential_shows_its_token_not_its_punctuation() {
        let freecode = r#"{"clientID":"freecode-cli","accessToken":"at-9999","refreshToken":"rt-abcd","authURL":"https://auth.example/refresh"}"#;
        assert_eq!(Secret::new(freecode).last4(), "abcd");
        let antigravity = r#"{"refresh_token":"1//0g-xyz7","project_id":"p"}"#;
        assert_eq!(Secret::new(antigravity).last4(), "xyz7");
        let other = r#"{"cookie":"SID=aaaa; HSID=bbbbwxyz"}"#;
        assert_eq!(Secret::new(other).last4(), "wxyz");
    }
}
