//! Google Search grounding (`internal/gemini/grounding.go`, `server/grounding.go`).
//!
//! Gemini Web attaches citations to a candidate at `candidate[2][1]`: the chunk list lives in
//! slot 2, each chunk's source list in slot 2, and each source is `[url, title, favicon,
//! snippet]`. Answers can carry the same citation on several cumulative frames, so merging is
//! keyed by URL after Google's `#:~:text=` scroll anchor is removed.

use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroundingSource {
    pub url: String,
    pub title: String,
    pub snippet: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GroundedAnswer {
    pub answer: String,
    pub sources: Vec<GroundingSource>,
}

/// Pulls the citations out of one candidate slice. A candidate without search grounding has
/// no slot 2, so the result is empty rather than an error.
pub fn from_candidate(candidate: &[Value]) -> Vec<GroundingSource> {
    let Some(holder) = jspb_field(candidate, 2).and_then(Value::as_array) else {
        return Vec::new();
    };
    let Some(chunks) = holder.get(1).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for chunk in chunks {
        let Some(chunk) = chunk.as_array() else {
            continue;
        };
        let Some(sources) = chunk.get(2).and_then(Value::as_array) else {
            continue;
        };
        for source in sources {
            let Some(source) = source.as_array() else {
                continue;
            };
            let url =
                strip_text_fragment(source.first().and_then(Value::as_str).unwrap_or_default());
            if url.is_empty() {
                continue;
            }
            out.push(GroundingSource {
                url,
                title: source
                    .get(1)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                snippet: source
                    .get(3)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            });
        }
    }
    out
}

pub fn strip_text_fragment(url: &str) -> String {
    match url.find("#:~:text=") {
        Some(index) => url[..index].to_string(),
        None => url.to_string(),
    }
}

/// Appends sources that are not already present, keyed by URL, so a citation repeated across
/// stream frames appears once.
pub fn merge(mut dst: Vec<GroundingSource>, src: Vec<GroundingSource>) -> Vec<GroundingSource> {
    for source in src {
        if !dst.iter().any(|existing| existing.url == source.url) {
            dst.push(source);
        }
    }
    dst
}

/// gsb `appendGroundingCitations`: chat answers get a numbered source list, so markdown
/// clients render links and plain-text clients still see the URL.
pub fn append_citations(text: &str, sources: &[GroundingSource]) -> String {
    if sources.is_empty() {
        return text.to_string();
    }
    let mut out = text.trim_end().to_string();
    out.push_str("\n\n---\nSources:\n");
    for (index, source) in sources.iter().enumerate() {
        let title = if source.title.trim().is_empty() {
            source.url.as_str()
        } else {
            source.title.trim()
        };
        out.push_str(&format!("{}. {title} — {}\n", index + 1, source.url));
    }
    out
}

/// gsb `formatSearchResult`: the MCP tool keeps the snippet as an indented second line.
pub fn format_search_result(text: &str, sources: &[GroundingSource]) -> String {
    if sources.is_empty() {
        return text.trim().to_string();
    }
    let mut out = text.trim().to_string();
    out.push_str("\n\n---\nSources:\n");
    for (index, source) in sources.iter().enumerate() {
        let title = if source.title.trim().is_empty() {
            source.url.as_str()
        } else {
            source.title.trim()
        };
        out.push_str(&format!("{}. {title} — {}\n", index + 1, source.url));
        if !source.snippet.trim().is_empty() {
            out.push_str(&format!("   {}\n", source.snippet.trim()));
        }
    }
    out
}

fn jspb_field(array: &[Value], index: usize) -> Option<&Value> {
    if array.is_empty() {
        return None;
    }
    if let Some(value) = array.get(index)
        && !value.is_null()
        && (index < array.len() - 1 || !value.is_object())
    {
        return Some(value);
    }
    if let Some(Value::Object(map)) = array.last() {
        return map.get(&(index + 1).to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use serde_json::json;

    fn candidate(sources: Vec<Value>) -> Vec<Value> {
        let chunk = json!([null, null, sources]);
        let grounding = json!([null, [chunk]]);
        let mut candidate = vec![Value::Null; 9];
        candidate[0] = json!("rc_1");
        candidate[1] = json!(["answer"]);
        candidate[2] = grounding;
        candidate[8] = json!([2]);
        candidate
    }

    #[test]
    fn extracts_sources_and_strips_the_text_fragment() {
        let sources = from_candidate(&candidate(vec![
            json!([
                "https://example.com/a#:~:text=hello",
                "Example A",
                "favicon",
                "snippet A"
            ]),
            json!(["https://example.com/b", "Example B", "favicon", "snippet B"]),
        ]));
        assert_eq!(sources.len(), 2);
        assert_eq!(sources[0].url, "https://example.com/a");
        assert_eq!(sources[0].title, "Example A");
        assert_eq!(sources[0].snippet, "snippet A");
        assert_eq!(sources[1].url, "https://example.com/b");
    }

    #[test]
    fn duplicates_collapse_and_a_plain_candidate_has_none() {
        let merged = merge(
            from_candidate(&candidate(vec![json!([
                "https://example.com/a#:~:text=x",
                "Example A"
            ])])),
            from_candidate(&candidate(vec![json!([
                "https://example.com/a",
                "Example A duplicate"
            ])])),
        );
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].url, "https://example.com/a");

        let mut plain = vec![Value::Null; 9];
        plain[0] = json!("rc_9");
        plain[1] = json!(["plain answer"]);
        plain[8] = json!([2]);
        assert!(from_candidate(&plain).is_empty());
    }

    #[test]
    fn citation_blocks_match_gsb() {
        let sources = vec![GroundingSource {
            url: "https://example.com/a".to_string(),
            title: "Example A".to_string(),
            snippet: "snip".to_string(),
        }];
        assert_eq!(
            append_citations("answer", &sources),
            "answer\n\n---\nSources:\n1. Example A — https://example.com/a\n"
        );
        assert_eq!(
            format_search_result("answer", &sources),
            "answer\n\n---\nSources:\n1. Example A — https://example.com/a\n   snip\n"
        );
    }
}
