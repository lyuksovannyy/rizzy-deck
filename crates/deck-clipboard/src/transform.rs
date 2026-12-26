//! Simple changes to a text on its way into another application.

use crate::error::{ClipboardError, Result};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};

/// A change to a text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Transform {
    /// Without the space around it.
    Trim,
    /// IN CAPITALS.
    Upper,
    /// in small letters.
    Lower,
    /// Every Word With A Capital.
    Title,
    /// All lines as one, with a space between them.
    JoinLines,
    /// As a part of a web address.
    UrlEncode,
    /// Back from [`Transform::UrlEncode`].
    UrlDecode,
    /// JSON with one value per line.
    PrettyJson,
}

impl Transform {
    /// Every one, in the order of the menu.
    pub const ALL: [Self; 8] = [
        Self::Trim,
        Self::Upper,
        Self::Lower,
        Self::Title,
        Self::JoinLines,
        Self::UrlEncode,
        Self::UrlDecode,
        Self::PrettyJson,
    ];

    /// What a menu calls it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Trim => "Trimmed",
            Self::Upper => "UPPERCASE",
            Self::Lower => "lowercase",
            Self::Title => "Title Case",
            Self::JoinLines => "One Line",
            Self::UrlEncode => "URL-Encoded",
            Self::UrlDecode => "URL-Decoded",
            Self::PrettyJson => "Pretty JSON",
        }
    }

    /// A name for code and settings.
    pub fn id(self) -> &'static str {
        match self {
            Self::Trim => "trim",
            Self::Upper => "upper",
            Self::Lower => "lower",
            Self::Title => "title",
            Self::JoinLines => "join-lines",
            Self::UrlEncode => "url-encode",
            Self::UrlDecode => "url-decode",
            Self::PrettyJson => "pretty-json",
        }
    }

    /// Changes the text. JSON that is none and escapes that are none are errors.
    pub fn apply(self, text: &str) -> Result<String> {
        Ok(match self {
            Self::Trim => text.trim().to_owned(),
            Self::Upper => text.to_uppercase(),
            Self::Lower => text.to_lowercase(),
            Self::Title => title_case(text),
            Self::JoinLines => {
                let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
                lines.collect::<Vec<_>>().join(" ")
            }
            Self::UrlEncode => {
                // What RFC 3986 calls unreserved.
                const ESCAPED: &AsciiSet = &NON_ALPHANUMERIC
                    .remove(b'-')
                    .remove(b'.')
                    .remove(b'_')
                    .remove(b'~');
                utf8_percent_encode(text, ESCAPED).to_string()
            }
            Self::UrlDecode => percent_decode_str(text)
                .decode_utf8()
                .map_err(|_| ClipboardError::Transform("this is not URL-encoded text".to_owned()))?
                .into_owned(),
            Self::PrettyJson => {
                // The reason of the parser names the line and column, and quotes nothing.
                let value: serde_json::Value = serde_json::from_str(text).map_err(|error| {
                    ClipboardError::Transform(format!(
                        "this is not JSON (line {}, column {})",
                        error.line(),
                        error.column()
                    ))
                })?;
                format!("{value:#}")
            }
        })
    }
}

fn title_case(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut in_word = false;
    for c in text.chars() {
        if in_word {
            result.extend(c.to_lowercase());
        } else {
            result.extend(c.to_uppercase());
        }
        // An apostrophe is inside a word: "Don't".
        in_word = c.is_alphanumeric() || (in_word && matches!(c, '\'' | '’'));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_are_changed_as_named() {
        for (transform, text, expected) in [
            (Transform::Trim, "  a b \n", "a b"),
            (Transform::Upper, "straße", "STRASSE"),
            (Transform::Lower, "ÄB", "äb"),
            (Transform::Title, "don't PANIC, ok-go", "Don't Panic, Ok-Go"),
            (Transform::JoinLines, "a\n  b\r\n\nc ", "a b c"),
            (Transform::UrlEncode, "a b&c/ä~", "a%20b%26c%2F%C3%A4~"),
            (Transform::UrlDecode, "a%20b%26c%2F%C3%A4", "a b&c/ä"),
            (
                Transform::PrettyJson,
                r#"{"b":1,"a":[]}"#,
                "{\n  \"b\": 1,\n  \"a\": []\n}",
            ),
        ] {
            assert_eq!(transform.apply(text).unwrap(), expected, "{transform:?}");
        }
    }

    #[test]
    fn what_does_not_fit_is_an_error_that_quotes_nothing() {
        let error = Transform::PrettyJson.apply("hunter2").unwrap_err();
        assert!(!error.to_string().contains("hunter2"));
        assert!(Transform::UrlDecode.apply("%ff").is_err());
    }

    #[test]
    fn names_are_unique() {
        for (index, one) in Transform::ALL.iter().enumerate() {
            for other in &Transform::ALL[index + 1..] {
                assert_ne!(one.id(), other.id());
                assert_ne!(one.name(), other.name());
            }
        }
    }
}
