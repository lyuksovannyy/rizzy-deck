use std::fmt;

/// A language by its code, such as `en` or `nl`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Language(String);

impl Language {
    /// Reads a code or a locale: `nl`, `nld`, `nl-NL` and `nl_NL.UTF-8` are all Dutch. `None` if it
    /// does not start with a code of two or three letters.
    pub fn parse(text: &str) -> Option<Self> {
        let code = text.trim().split(['-', '_', '.', '@']).next()?;
        let is_code = matches!(code.len(), 2 | 3) && code.bytes().all(|b| b.is_ascii_alphabetic());
        is_code.then(|| Self(short(&code.to_ascii_lowercase()).into()))
    }

    /// The code, in lower case.
    pub fn code(&self) -> &str {
        &self.0
    }

    /// The name shown to people, in English. The code if there is no name for it here.
    pub fn name(&self) -> &str {
        match self.code() {
            "cs" => "Czech",
            "de" => "German",
            "en" => "English",
            "es" => "Spanish",
            "fi" => "Finnish",
            "fr" => "French",
            "hu" => "Hungarian",
            "it" => "Italian",
            "nl" => "Dutch",
            "pl" => "Polish",
            "pt" => "Portuguese",
            "ru" => "Russian",
            "tr" => "Turkish",
            "uk" => "Ukrainian",
            code => code,
        }
    }
}

/// The code of two letters for the languages with a [`name`](Language::name) here. Linux lists the
/// languages of a layout with three.
fn short(code: &str) -> &str {
    match code {
        "ces" => "cs",
        "deu" => "de",
        "eng" => "en",
        "spa" => "es",
        "fin" => "fi",
        "fra" => "fr",
        "hun" => "hu",
        "ita" => "it",
        "nld" => "nl",
        "pol" => "pl",
        "por" => "pt",
        "rus" => "ru",
        "tur" => "tr",
        "ukr" => "uk",
        code => code,
    }
}

/// The [`name`](Language::name).
impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locales_are_languages() {
        for text in ["nl", "NL", " nl_NL.UTF-8", "nl-BE", "nl@euro", "nld"] {
            assert_eq!(Language::parse(text).unwrap().name(), "Dutch", "{text}");
        }
        for text in ["", "C", "POSIX", "n1", "_NL"] {
            assert_eq!(Language::parse(text), None, "{text}");
        }
        assert_eq!(Language::parse("fil").unwrap().to_string(), "fil");
    }
}
