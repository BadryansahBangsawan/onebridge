//! Per-key model access (spec `docs/specs/key-model-access.md`), with the rules of 9router's
//! key allowlist (`internal/handlers/chat/access.go`, `internal/providers/modelpattern.go`):
//! - an empty list allows every model;
//! - an entry is an exact id compared case-insensitively, `*` matching any run of characters
//!   (`/` included);
//! - `!x` or `-x` denies, and a list of deny entries only allows everything else;
//! - a deny always wins over an allow.

use ob_router::{CatalogEntry, Target};

/// Most entries one key may hold.
pub const MAX_ENTRIES: usize = 200;
/// Longest entry, in characters.
pub const MAX_ENTRY_CHARS: usize = 200;

/// Whether a key with `patterns` may call a model known by any of `candidates`.
pub fn allowed(patterns: &[String], candidates: &[String]) -> bool {
    let mut allows = Vec::new();
    let mut denies = Vec::new();
    for pattern in patterns {
        let pattern = pattern.trim();
        if pattern.is_empty() {
            continue;
        }
        match deny_term(pattern) {
            Some(term) => denies.push(term),
            None => allows.push(pattern),
        }
    }
    if denies
        .iter()
        .any(|deny| candidates.iter().any(|name| matches(deny, name)))
    {
        return false;
    }
    allows.is_empty()
        || allows
            .iter()
            .any(|allow| candidates.iter().any(|name| matches(allow, name)))
}

/// The names a chat request is matched by: what the client typed, its `<provider>/<id>` form on
/// `/p/<provider>`, and the model the router resolved it to, all without an `@think=` suffix.
pub fn request_candidates(
    client_model: &str,
    provider_entry: Option<&str>,
    target: Option<&Target>,
) -> Vec<String> {
    let typed = strip_think(client_model);
    let mut out = vec![typed.to_string()];
    if let Some(provider) = provider_entry {
        out.push(format!("{provider}/{typed}"));
    }
    if let Some(target) = target {
        let model = strip_think(&target.model);
        out.push(match target.provider.as_str() {
            "combo" => format!("combo:{model}"),
            "auto" => format!("auto/{model}"),
            provider => format!("{provider}/{model}"),
        });
    }
    out.retain(|name| !name.is_empty());
    out.dedup();
    out
}

/// The names a listed model is matched by: its public id, its bare id and `<provider>/<id>`.
pub fn entry_candidates(entry: &CatalogEntry) -> Vec<String> {
    let mut out = vec![entry.public_id.clone(), entry.model.id.clone()];
    if entry.provider != "combo" && entry.provider != "auto" {
        out.push(format!("{}/{}", entry.provider, entry.model.id));
    }
    out.dedup();
    out
}

/// Checks a list from the admin API: entries are trimmed and case-insensitive repeats dropped
/// (first spelling kept); blank or overlong entries and lists over the limit are refused.
pub fn normalize(entries: Vec<String>) -> Result<Vec<String>, String> {
    if entries.len() > MAX_ENTRIES {
        return Err(format!(
            "allowed_models holds at most {MAX_ENTRIES} entries"
        ));
    }
    let mut out: Vec<String> = Vec::with_capacity(entries.len());
    for entry in entries {
        let entry = entry.trim();
        if entry.is_empty() {
            return Err("allowed_models entries must not be blank".to_string());
        }
        if entry.chars().count() > MAX_ENTRY_CHARS {
            return Err(format!(
                "allowed_models entries are at most {MAX_ENTRY_CHARS} characters"
            ));
        }
        if !out.iter().any(|kept| kept.eq_ignore_ascii_case(entry)) {
            out.push(entry.to_string());
        }
    }
    Ok(out)
}

/// `!x` or `-x` → `x`; a lone sigil is a model id, not a rule.
fn deny_term(entry: &str) -> Option<&str> {
    let rest = entry
        .strip_prefix('!')
        .or_else(|| entry.strip_prefix('-'))?;
    let term = rest.trim();
    (!term.is_empty()).then_some(term)
}

/// Gemini's inline effort (`gemini-4-hydrogen@think=high`) names the same model.
fn strip_think(model: &str) -> &str {
    let model = model.trim();
    match model.to_ascii_lowercase().rfind("@think=") {
        Some(index) => model[..index].trim(),
        None => model,
    }
}

/// Whole-string, case-insensitive match where `*` stands for any run of characters.
fn matches(pattern: &str, name: &str) -> bool {
    let pattern = pattern.trim().to_lowercase();
    let name = name.trim().to_lowercase();
    if pattern.is_empty() || name.is_empty() {
        return false;
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == name;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if name.len() < first.len() + last.len() || !name.starts_with(first) || !name.ends_with(last) {
        return false;
    }
    let mut rest = &name[first.len()..name.len() - last.len()];
    for middle in &parts[1..parts.len() - 1] {
        match rest.find(middle) {
            Some(index) => rest = &rest[index + middle.len()..],
            None => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn list(entries: &[&str]) -> Vec<String> {
        entries.iter().map(|entry| entry.to_string()).collect()
    }

    fn may(patterns: &[&str], name: &str) -> bool {
        allowed(&list(patterns), &list(&[name]))
    }

    #[test]
    fn an_empty_list_allows_every_model() {
        assert!(may(&[], "gemini/gemini-4-carbon"));
        assert!(may(&["  "], "gemini/gemini-4-carbon"));
    }

    #[test]
    fn exact_entries_match_whole_ids_case_insensitively() {
        assert!(may(&["Gemini/Gemini-4-Carbon"], "gemini/gemini-4-carbon"));
        assert!(!may(&["gemini/gemini-4"], "gemini/gemini-4-carbon"));
        assert!(!may(
            &["gemini/gemini-4-carbon"],
            "gemini/gemini-4-carbon-x"
        ));
    }

    #[test]
    fn a_star_spans_slashes_and_the_rest_is_literal() {
        assert!(may(&["gemini/*"], "gemini/gemini-4-carbon"));
        assert!(may(&["*carbon*"], "gemini/gemini-4-carbon"));
        assert!(may(&["*"], "freepi/glm-5.3-flash"));
        assert!(may(&["g*4*n"], "gemini/gemini-4-carbon"));
        assert!(!may(&["gemini/*"], "freepi/gemini-4"));
        assert!(
            !may(&["gemini.4"], "gemini-4"),
            "a dot is not a regex wildcard"
        );
        assert!(!may(&["a*a"], "a"), "prefix and suffix must not overlap");
    }

    #[test]
    fn deny_entries_win_and_alone_allow_everything_else() {
        assert!(!may(&["!gemini/*"], "gemini/gemini-4-carbon"));
        assert!(may(&["!gemini/*"], "freepi/glm-5.3-flash"));
        assert!(may(&["-gemini/gemini-4-neon"], "gemini/gemini-4-carbon"));
        assert!(!may(
            &["gemini/*", "!gemini/gemini-4-neon"],
            "gemini/gemini-4-neon"
        ));
        assert!(
            !may(&["!*"], "anything/at-all"),
            "the stored deny-all denies all"
        );
        assert!(may(&["!"], "!"), "a lone sigil is a model id");
    }

    #[test]
    fn any_candidate_name_may_match_and_any_denied_name_refuses() {
        let names = list(&["free", "freelane/big-pickle"]);
        assert!(allowed(&list(&["freelane/*"]), &names));
        assert!(!allowed(&list(&["!freelane/*"]), &names));
    }

    #[test]
    fn request_candidates_cover_the_typed_the_provider_and_the_resolved_name() {
        let target = Target {
            provider: "gemini".into(),
            model: "gemini-4-carbon@think=high".into(),
        };
        assert_eq!(
            request_candidates("carbon@think=high", Some("gemini"), Some(&target)),
            list(&["carbon", "gemini/carbon", "gemini/gemini-4-carbon"])
        );
        let combo = Target {
            provider: "combo".into(),
            model: "pair".into(),
        };
        assert_eq!(
            request_candidates("combo:pair", None, Some(&combo)),
            list(&["combo:pair"])
        );
        let auto = Target {
            provider: "auto".into(),
            model: "fast".into(),
        };
        assert_eq!(
            request_candidates("auto/fast", None, Some(&auto)),
            list(&["auto/fast"])
        );
    }

    #[test]
    fn normalize_trims_dedupes_and_refuses_bad_lists() {
        assert_eq!(
            normalize(list(&[" a/b ", "A/B", "c"])).unwrap(),
            list(&["a/b", "c"])
        );
        assert!(normalize(list(&[""])).is_err());
        assert!(normalize(vec!["x".repeat(201)]).is_err());
        assert!(
            normalize(vec!["é".repeat(200)]).is_ok(),
            "the limit counts characters"
        );
        assert!(normalize((0..201).map(|n| n.to_string()).collect()).is_err());
    }
}
