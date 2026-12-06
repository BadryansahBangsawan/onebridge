//! Route derivation for an instance's base URL.
//!
//! A registered base URL is a prefix, not an endpoint: an operator may type
//! `https://host`, `https://host/v1`, `https://host/api/v1`, or the full route. The rules
//! below are copied from 9router-go `internal/handlers/chat/connections_node.go:177`
//! (`ChatCompletionsURL`) and `live_catalog_anthropic_qoder.go:106` (`CompatibleNodeModelsURL`),
//! so a node moved from 9router reaches the same URL here.

const ENDPOINT_SUFFIXES: &[&str] = &[
    "/chat/completions",
    "/messages",
    "/responses",
    "/completions",
    "/chat",
    "/embeddings",
    "/api/chat",
    "/api/generate",
];

/// The chat completions route for `base_url`.
pub(crate) fn chat_completions(base_url: &str) -> String {
    let url = base_url.trim_end_matches('/');
    if url.is_empty() {
        return base_url.to_string();
    }
    if ENDPOINT_SUFFIXES.iter().any(|suffix| url.ends_with(suffix)) {
        return url.to_string();
    }
    let Some((_scheme, rest)) = url.split_once("://") else {
        return format!("{url}/v1/chat/completions");
    };
    let path = rest.split_once('/').map(|(_host, path)| path).unwrap_or("");
    let trimmed = path.trim_matches('/');
    if trimmed.is_empty() {
        return format!("{url}/v1/chat/completions");
    }
    let last = trimmed.rsplit('/').next().unwrap_or(trimmed);
    if is_version_prefix(last) {
        // Already versioned: the lane is the prefix plus the route, not a second /v1.
        return format!("{url}/chat/completions");
    }
    // A path ending in a named segment is an endpoint the operator chose.
    url.to_string()
}

/// The catalog route beside the chat route, so both sit on the same prefix.
pub(crate) fn models(base_url: &str) -> String {
    let completed = chat_completions(base_url);
    match completed.strip_suffix("/chat/completions") {
        Some(prefix) => format!("{prefix}/models"),
        None => format!("{}/models", completed.trim_end_matches('/')),
    }
}

/// `/v1`, `/v2`, `/v1beta`, …: only an API version, never an endpoint name.
fn is_version_prefix(segment: &str) -> bool {
    let Some(rest) = segment.strip_prefix('v') else {
        return false;
    };
    let digits = rest.strip_suffix("beta").unwrap_or(rest);
    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_route_follows_the_base_url_shape() {
        for (base, expected) in [
            (
                "https://api.x.test",
                "https://api.x.test/v1/chat/completions",
            ),
            (
                "https://api.x.test/",
                "https://api.x.test/v1/chat/completions",
            ),
            (
                "https://api.x.test/v1",
                "https://api.x.test/v1/chat/completions",
            ),
            (
                "https://api.x.test/v1/",
                "https://api.x.test/v1/chat/completions",
            ),
            (
                "https://api.x.test/api/v1",
                "https://api.x.test/api/v1/chat/completions",
            ),
            (
                "https://api.x.test/v1beta",
                "https://api.x.test/v1beta/chat/completions",
            ),
            (
                "https://api.x.test/v1/chat/completions",
                "https://api.x.test/v1/chat/completions",
            ),
            (
                "https://openrouter.ai/api/v1/chat/completions",
                "https://openrouter.ai/api/v1/chat/completions",
            ),
        ] {
            assert_eq!(chat_completions(base), expected, "base {base}");
        }
    }

    #[test]
    fn models_route_is_the_sibling_of_the_chat_route() {
        for (base, expected) in [
            ("https://api.x.test", "https://api.x.test/v1/models"),
            ("https://api.x.test/v1", "https://api.x.test/v1/models"),
            (
                "https://api.x.test/api/v1",
                "https://api.x.test/api/v1/models",
            ),
            (
                "https://api.x.test/v1/chat/completions",
                "https://api.x.test/v1/models",
            ),
        ] {
            assert_eq!(models(base), expected, "base {base}");
        }
    }
}
