//! Wording that every part of the interface shares.

/// Names that are written small, also at the start of a sentence.
const SMALL: &[&str] = &["ffmpeg", "rizzy-deck"];

/// `text` as a sentence: with a capital and a full stop. Errors are written without either, so that
/// they can follow a colon.
///
/// A name that is written small, such as "ffmpeg", stays so, and a text that ends in another mark,
/// or in a colon or brace as the output of a program may, gets no full stop.
///
/// ```
/// use deck_core::text::sentence;
/// assert_eq!(sentence("no such device"), "No such device.");
/// assert_eq!(sentence("ffmpeg is missing"), "ffmpeg is missing.");
/// ```
pub fn sentence(text: &str) -> String {
    let text = text.trim();
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let is_small = SMALL.iter().any(|name| {
        let rest = text.strip_prefix(name);
        rest.is_some_and(|rest| !rest.starts_with(char::is_alphanumeric))
    });
    let mut result: String = if is_small {
        text.to_owned()
    } else {
        first.to_uppercase().chain(chars).collect()
    };
    if !result.ends_with(['.', '!', '?', '\u{2026}', ':', '}']) {
        result.push('.');
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_become_sentences() {
        for (text, expected) in [
            ("", ""),
            ("  ", ""),
            (" no such model ", "No such model."),
            ("it works!", "It works!"),
            ("wait\u{2026}", "Wait\u{2026}"),
            ("\u{e9}t\u{e9}", "\u{c9}t\u{e9}."),
            ("ffmpeg ended", "ffmpeg ended."),
            ("ffmpegs ended", "Ffmpegs ended."),
            ("rizzy-deck: it ended", "rizzy-deck: it ended."),
            ("run this:", "Run this:"),
            ("{\"error\": 1}", "{\"error\": 1}"),
        ] {
            assert_eq!(sentence(text), expected, "{text}");
        }
    }
}
