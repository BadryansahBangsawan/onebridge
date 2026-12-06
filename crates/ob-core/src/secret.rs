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

    /// The last four characters, for display in admin responses.
    pub fn last4(&self) -> String {
        let s = String::from_utf8_lossy(&self.0);
        let chars: Vec<char> = s.chars().collect();
        chars[chars.len().saturating_sub(4)..].iter().collect()
    }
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
