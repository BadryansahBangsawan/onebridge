//! Catalog entries reported by providers (PRD §5.6.2).

use serde::{Deserialize, Serialize};

/// A capability that may be unknown: never guess.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Cap {
    Yes,
    No,
    #[default]
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Caps {
    pub tools: Cap,
    pub vision: Cap,
    pub reasoning: Cap,
    /// Provider-specific flags, e.g. FreePi `free_unlimited`, `requires_credits`.
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub flags: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Model {
    /// Upstream id, without OneBridge's provider prefix.
    pub id: String,
    pub display: Option<String>,
    pub context: Option<u32>,
    pub caps: Caps,
}
