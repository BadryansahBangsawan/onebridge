//! Gemini Web's canned failure replies (gsb `parser.go` `GeminiErrorReply`). Google answers
//! HTTP 200 with a stock apology when it rejects a turn mid-flight; gsb turns such a reply
//! into `upstream_error_reply` so the request fails over instead of returning the apology as
//! the answer. gsb's extra refusal regex is not ported: its sentences are covered by the
//! exact list below.

const EXACT_MAX_CHARS: usize = 200;
const ANYWHERE_MAX_CHARS: usize = 400;

const EXACT: &[&str] = &[
    "sorry, something went wrong. please try your request again.",
    "sorry, something went wrong. please try again.",
    "something went wrong. please try your request again.",
    "an error occurred. please try again.",
    "i encountered an error doing what you asked.",
    "i encountered an error while doing what you asked.",
    "i ran into an error while doing what you asked.",
    "i'm a language model, and i'm not designed to do that.",
    "i am a language model, and i am not designed to do that.",
    "i'm just a language model, so i can't help with that.",
    "i am just a language model, so i cannot help with that.",
    "i'm not programmed to do that.",
    "i am not programmed to do that.",
    "i'm not able to help with that, as i'm only a language model.",
    "i am not able to help with that, as i am only a language model.",
    "i'm unable to help with that, as i'm only a language model and don't have the necessary information or abilities.",
    "i'm unable to help you with that, as i'm only a language model and don't have the necessary information or abilities.",
    "i can't help with that because i'm only a language model and don't have the necessary information or abilities.",
    "i cannot help with that because i am only a language model and do not have the necessary information or abilities.",
    "i can't help you with that because i'm only a language model and don't have the ability to understand and respond.",
    "i cannot help you with that because i am only a language model and do not have the ability to understand and respond.",
    "i'm still learning how to answer this question.",
    "saya adalah model bahasa, dan saya tidak dirancang untuk itu.",
    "saya hanya model bahasa, jadi saya tidak bisa membantu terkait hal itu.",
    "saya hanya model bahasa dan tidak bisa membantu anda untuk itu.",
    "saya hanya model bahasa dan tidak dapat membantu anda untuk itu.",
    "saya tidak bisa membantu untuk itu karena saya hanya model bahasa dan tidak punya informasi atau kemampuan yang diperlukan.",
    "saya tidak bisa membantu anda karena saya hanya model bahasa dan tidak mampu memahami dan merespons hal tersebut.",
    "saya tidak bisa membantu terkait hal itu karena saya hanya model bahasa.",
    "saya tidak dapat membantu untuk itu karena saya hanya model bahasa dan tidak punya informasi atau kemampuan yang diperlukan.",
    "saya tidak dapat membantu anda karena saya hanya model bahasa dan tidak mampu memahami dan merespons hal tersebut.",
    "saya tidak dapat membantu terkait hal itu karena saya hanya model bahasa.",
    "saya tidak diprogram untuk melakukan hal itu.",
    "saya tidak diprogram untuk membantu terkait hal itu.",
    "saya masih belajar untuk menjawab pertanyaan ini.",
    "saya masih belajar, jadi saat ini saya belum bisa membantu terkait hal itu.",
    "maaf, saya belum bisa membantu terkait hal itu.",
    "maaf, saya tidak bisa membantu terkait hal itu.",
    "maaf, ada yang salah. silakan coba lagi.",
    "maaf, terjadi kesalahan. silakan coba lagi.",
];

const ANYWHERE: &[&str] = &[
    "i encountered an error doing what you asked",
    "i encountered an error while doing what you asked",
    "i ran into an error while doing what you asked",
    "i'm having a hard time fulfilling your request",
    "i am having a hard time fulfilling your request",
    "i seem to be encountering an error",
    "i seem to be having trouble",
    "saya adalah model bahasa, dan saya tidak dirancang untuk itu",
    "saya hanya model bahasa, jadi saya tidak bisa membantu",
    "saya hanya model bahasa dan tidak bisa membantu",
    "saya hanya model bahasa dan tidak dapat membantu",
    "karena saya hanya model bahasa dan tidak punya informasi atau kemampuan yang diperlukan",
    "karena saya hanya model bahasa dan tidak mampu memahami dan merespons hal tersebut",
    "saya tidak diprogram untuk melakukan hal itu",
    "i'm not programmed to do that",
    "only a language model and don't have the necessary information or abilities",
    "only a language model and don't have the ability to understand and respond",
];

/// The matched canned sentence when `text` is one of Gemini Web's silent failure replies.
pub fn error_reply(text: &str) -> Option<&'static str> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_lowercase();
    let chars = trimmed.chars().count();
    if chars <= ANYWHERE_MAX_CHARS
        && let Some(found) = ANYWHERE.iter().find(|phrase| lower.contains(*phrase))
    {
        return Some(found);
    }
    if chars > EXACT_MAX_CHARS {
        return None;
    }
    EXACT
        .iter()
        .find(|phrase| {
            let bare = phrase.trim_end_matches('.');
            lower == **phrase || lower.starts_with(bare)
        })
        .copied()
}

/// True while `text` is still the start of a stock apology, so more text could complete one.
/// A stream holds its deltas back while this or [`error_reply`] says so.
pub fn may_become_error_reply(text: &str) -> bool {
    let lower = text.trim_start().to_lowercase();
    !lower.is_empty()
        && EXACT
            .iter()
            .chain(ANYWHERE)
            .any(|phrase| phrase.starts_with(lower.as_str()))
}

#[cfg(test)]
mod tests {
    use super::{error_reply, may_become_error_reply};

    #[test]
    fn a_partial_apology_may_still_become_one() {
        assert!(may_become_error_reply("Sorry, some"));
        assert!(!may_become_error_reply("Hel"));
        assert!(!may_become_error_reply(""));
    }

    #[test]
    fn stock_apologies_are_recognised() {
        for text in [
            "Sorry, something went wrong. Please try your request again.",
            "I'm having a hard time fulfilling your request. Can I help you with something else instead?",
            "I seem to be encountering an error. Can I try something else for you?",
            "  Maaf, terjadi kesalahan. Silakan coba lagi.  ",
        ] {
            assert!(error_reply(text).is_some(), "{text}");
        }
    }

    #[test]
    fn real_answers_and_long_texts_are_not() {
        assert_eq!(error_reply("pong"), None);
        assert_eq!(error_reply(""), None);
        assert_eq!(error_reply("Sorry"), None);
        let long = format!("{} i seem to be having trouble", "word ".repeat(100));
        assert_eq!(error_reply(&long), None);
    }
}
