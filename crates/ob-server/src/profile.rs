//! Provider profile (v0.1.21): an avatar (a template, the letter or an uploaded image) and a
//! colour per provider.
//!
//! Stored only in new settings keys, so an older binary runs against the same database:
//! `provider.<id>.profile` holds `{avatar, color, image: {mime, hash}}` (small, read with every
//! provider list) and `provider.<id>.avatar_image` holds `{mime, data}` (base64 bytes, read
//! only when the image is served).

use base64::Engine as _;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Upload cap (contract: 256 KB).
pub(crate) const MAX_IMAGE_BYTES: usize = 256 * 1024;

pub(crate) const TEMPLATES: [&str; 12] = [
    "neko", "kitsune", "usagi", "kuma", "kero", "robo", "hantu", "slime", "tako", "fukuro", "kumo",
    "saboten",
];

pub(crate) fn profile_key(id: &str) -> String {
    format!("provider.{id}.profile")
}

pub(crate) fn image_key(id: &str) -> String {
    format!("provider.{id}.avatar_image")
}

/// The image type from its first bytes. The client's Content-Type is never trusted: SVG,
/// HTML, GIF and anything else answer `None`.
pub(crate) fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// `#RRGGBB` only.
pub(crate) fn valid_color(color: &str) -> bool {
    color.len() == 7
        && color.starts_with('#')
        && color[1..].bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn valid_avatar(avatar: &str) -> bool {
    avatar == "letter" || avatar == "upload" || TEMPLATES.contains(&avatar)
}

/// A short content hash for the `?v=` cache buster.
pub(crate) fn short_hash(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest[..6]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) fn encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub(crate) fn decode(text: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(text).ok()
}

/// The `profile` object of a provider's JSON from its stored setting.
pub(crate) fn json(id: &str, stored: Option<&Value>) -> Value {
    let stored = stored.filter(|value| value.is_object());
    let hash = stored
        .and_then(|value| value.get("image")?.get("hash")?.as_str())
        .map(str::to_string);
    let mut avatar = stored
        .and_then(|value| value.get("avatar")?.as_str())
        .filter(|avatar| valid_avatar(avatar))
        .unwrap_or("letter");
    if avatar == "upload" && hash.is_none() {
        avatar = "letter";
    }
    let color = stored
        .and_then(|value| value.get("color")?.as_str())
        .filter(|color| valid_color(color));
    json!({
        "avatar": avatar,
        "color": color,
        "image_url": hash.map(|hash| format!("/api/admin/providers/{id}/avatar?v={hash}")),
    })
}
