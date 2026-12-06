//! Reading per-account state out of `accounts.meta`. Never a secret: tokens stay in
//! [`ob_core::Secret`].

use serde_json::Value;

pub(crate) fn session_id(meta: &Value) -> Option<&str> {
    meta.get("session_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// Effective per-account auto-ad switch. Missing means on; the provider-wide toggle is
/// applied by the caller.
pub(crate) fn auto_ad(meta: &Value) -> bool {
    match meta.get("auto_ad") {
        Some(Value::Bool(on)) => *on,
        Some(Value::String(state)) => !matches!(
            state.trim().to_ascii_lowercase().as_str(),
            "off" | "false" | "0" | "none"
        ),
        _ => true,
    }
}

/// `meta.ad_context = "none"` turns off the `x-ad-context` header for that account.
pub(crate) fn ad_context_enabled(meta: &Value) -> bool {
    !meta
        .get("ad_context")
        .and_then(Value::as_str)
        .is_some_and(|mode| mode.eq_ignore_ascii_case("none"))
}

pub(crate) fn last_ad_reported_ms(meta: &Value) -> i64 {
    meta.get("last_ad_reported_at")
        .and_then(Value::as_i64)
        .filter(|value| *value > 0)
        .unwrap_or(0)
}

pub(crate) fn max_inflight(meta: &Value) -> Option<usize> {
    meta.get("max_inflight")
        .and_then(Value::as_u64)
        .map(|value| value as usize)
}

/// Whether an account is known to hold paid credits. Credit-only models are only offered
/// when this is explicitly positive; unknown counts as no credits (fail closed).
pub(crate) fn has_credits(meta: &Value) -> bool {
    ["credit_credits", "remaining_credits_today", "credits"]
        .iter()
        .any(|field| match meta.get(*field) {
            Some(Value::Number(number)) => number.as_f64().is_some_and(|value| value > 0.0),
            Some(Value::String(text)) => text.trim().parse::<f64>().is_ok_and(|value| value > 0.0),
            _ => false,
        })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use serde_json::json;

    #[test]
    fn auto_ad_defaults_on_and_honours_string_switches() {
        assert!(auto_ad(&json!({})));
        assert!(auto_ad(&json!({"auto_ad": true})));
        assert!(!auto_ad(&json!({"auto_ad": false})));
        assert!(!auto_ad(&json!({"auto_ad": "off"})));
        assert!(auto_ad(&json!({"auto_ad": "on"})));
    }

    #[test]
    fn credits_are_positive_only() {
        assert!(!has_credits(&json!({})));
        assert!(!has_credits(&json!({"credits": 0})));
        assert!(has_credits(&json!({"credits": 5})));
        assert!(has_credits(&json!({"remaining_credits_today": 2.5})));
        assert!(!has_credits(&json!({"remaining_credits_today": "0"})));
    }

    #[test]
    fn session_and_context_readers() {
        assert_eq!(session_id(&json!({"session_id": " s-1 "})), Some("s-1"));
        assert_eq!(session_id(&json!({"session_id": ""})), None);
        assert!(ad_context_enabled(&json!({})));
        assert!(!ad_context_enabled(&json!({"ad_context": "none"})));
        assert_eq!(last_ad_reported_ms(&json!({"last_ad_reported_at": 42})), 42);
    }
}
