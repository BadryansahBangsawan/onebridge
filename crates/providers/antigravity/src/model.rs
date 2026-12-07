//! Antigravity model ids: the effort-suffixed tier ids Cloud Code serves (PRD §5.6.1).
//!
//! The backend answers 404 for ids that carry 9router's `(level)` notation; the tier is already
//! encoded in the id, so the suffix is stripped here and never reaches the wire.

/// Variants that differ per reasoning tier. A bare family id resolves to its default tier.
const TIERED: &[(&str, &str)] = &[
    ("gemini-4-carbon", "gemini-4-carbon-high"),
    ("gemini-4-argon", "gemini-4-argon-high"),
    ("gemini-4-hydrogen", "gemini-4-hydrogen-high"),
    ("gemini-4-neon", "gemini-4-neon-high"),
    ("gemini-3.8-flash", "gemini-3.8-flash-medium"),
    ("gemini-3.7-flash", "gemini-3.7-flash-tiered"),
    ("gemini-3.6-flash", "gemini-3.6-flash-tiered"),
    ("gemini-3.5-flash", "gemini-3.8-flash-medium"),
    ("claude-sonnet-5-5", "claude-sonnet-5-5-medium"),
    ("claude-opus-5-5", "claude-opus-5-5-medium"),
];

/// Explicit ids and aliases the backend serves.
const DIRECT: &[(&str, &str)] = &[
    ("gemini-default", "gemini-3.8-flash-medium"),
    ("gemini-3-flash", "gemini-3.8-flash-high"),
    ("gemini-3-flash-agent", "gemini-3.8-flash-high"),
    ("gemini-3.8-flash-agent", "gemini-3.8-flash-high"),
    ("gemini-3.8-flash-thinking", "gemini-3.8-flash-high"),
    ("gemini-3-pro-high", "gemini-pro-agent"),
    ("gemini-3.1-pro", "gemini-pro-agent"),
    ("gemini-3.1-pro-high", "gemini-pro-agent"),
    ("gemini-3-pro-low", "gemini-3.1-pro-low"),
];

pub fn split_suffix(model: &str) -> (String, Option<String>) {
    let model = model.trim().to_ascii_lowercase();
    if let Some(index) = model.find('(')
        && model.ends_with(')')
    {
        let base = model[..index].trim().to_string();
        let inner = model[index + 1..model.len() - 1].trim().to_string();
        let suffix = (!inner.is_empty()).then_some(inner);
        return (base, suffix);
    }
    (model, None)
}

/// `xhigh`/`max` fold onto high, `minimal` onto low.
pub fn tier(level: &str) -> String {
    match level.trim().to_ascii_lowercase().as_str() {
        "xhigh" | "max" => "high".to_string(),
        "minimal" => "low".to_string(),
        other => other.to_string(),
    }
}

/// The id of `family-tier`, when the family serves one id per tier.
pub fn tier_variant(family: &str, tier: &str) -> Option<String> {
    let candidate = format!("{family}-{tier}");
    if let Some((_, resolved)) = DIRECT.iter().find(|(id, _)| *id == candidate) {
        return Some((*resolved).to_string());
    }
    for (known_family, default_resolved) in TIERED {
        if family == *known_family || candidate == *known_family || candidate == *default_resolved {
            if default_resolved.ends_with("-tiered") {
                return Some((*default_resolved).to_string());
            }
            if matches!(tier, "low" | "medium" | "high") {
                let upstream_base = default_resolved
                    .strip_suffix("-high")
                    .or_else(|| default_resolved.strip_suffix("-medium"))
                    .or_else(|| default_resolved.strip_suffix("-low"))
                    .unwrap_or(default_resolved);
                return Some(format!("{upstream_base}-{tier}"));
            }
            return Some((*default_resolved).to_string());
        }
    }
    None
}

/// Resolves a model id to the one Cloud Code serves.
pub fn resolve(model: &str) -> String {
    for (id, resolved) in DIRECT {
        if model == *id {
            return (*resolved).to_string();
        }
    }
    for (id, resolved) in TIERED {
        if model == *id || model == *resolved {
            return (*resolved).to_string();
        }
    }
    model.to_string()
}

/// Catalogue ids that are not user-callable chat models.
const NON_CHAT: &[&str] = &[
    "gemini-3-pro-image-preview",
    "gemini-3.1-flash-image",
    "gemini-3.1-flash-tts-preview",
    "gemini-2.5-flash-preview-tts",
    "tab_flash_lite_preview",
    "tab_jump_flash_lite_preview",
];

/// Ids the upstream still advertises but now refuses.
const RETIRED: &[&str] = &[
    "gemini-3-pro-preview",
    "gemini-3.1-pro",
    "gemini-3.6-flash-high",
    "gemini-3.6-flash-medium",
    "gemini-3.6-flash-low",
    "gemini-3-flash-agent",
    "gemini-3.5-flash",
    "gemini-3.5-flash-extra-low",
    "gemini-3.5-flash-low",
    "gemini-3.5-flash-high",
    "gemini-3.5-flash-medium",
    "gemini-3.5-flash-preview",
    "gemini-2.5-pro",
    "gemini-2.5-flash-thinking",
    "gemini-2.5-flash",
    "gemini-2.5-flash-lite",
    "gemini-2.5-computer-use-preview-10-2025",
];

/// Whether a catalogue id is a user-callable chat model. Blocklist, not allow-list: a new id
/// stays callable until it proves otherwise (9router `providers/antigravity_models.go`).
pub fn discoverable(id: &str) -> bool {
    let id = id.trim();
    if id.is_empty() || NON_CHAT.contains(&id) || RETIRED.contains(&id) {
        return false;
    }
    if id.starts_with("chat_") || id.starts_with("tab_") {
        return false;
    }
    let lower = id.to_ascii_lowercase();
    for token in [
        "image",
        "imagen",
        "audio",
        "tts",
        "embedding",
        "embed",
        "video",
        "veo",
    ] {
        if lower == token
            || lower.starts_with(&format!("{token}-"))
            || lower.ends_with(&format!("-{token}"))
            || lower.contains(&format!("-{token}-"))
        {
            return false;
        }
    }
    true
}
