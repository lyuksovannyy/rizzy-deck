//! The language tables of `data/`, written by `data/generate.py`.
//!
//! A line `words` starts the words: lines of `-10 ln(frequency)` and the words that have it, the most
//! frequent first. A line `trigrams` starts the letters: lines of two letters, a space, and for each
//! third letter that letter with its count. `^` is before a word, `$` after it.

use crate::Language;
use crate::model::Model;
use std::sync::LazyLock;

macro_rules! tables {
    ($($code:literal)*) => {
        /// The languages that have a table, by code.
        #[cfg(test)]
        pub(crate) const CODES: &[&str] = &[$($code),*];

        /// The table of a language, read when it is first asked for.
        pub(crate) fn model(language: &Language) -> Option<&'static Model> {
            match language.code() {
                $($code => {
                    static MODEL: LazyLock<Model> = LazyLock::new(|| {
                        Model::read(include_str!(concat!("../data/", $code, ".txt")))
                    });
                    Some(&MODEL)
                })*
                _ => None,
            }
        }
    };
}

tables!("de" "en" "nl" "ru" "uk");

/// Every layout of xkeyboard-config: code, variant, name and languages, between tabs.
pub(crate) const XKB: &str = include_str!("../data/xkb.txt");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_table_is_whole() {
        for code in CODES {
            let model = model(&Language::parse(code).unwrap()).unwrap();
            assert_eq!(model.size().0, 10_000, "{code}");
            assert!(model.size().1 > 4_000, "{code}");
        }
        assert!(model(&Language::parse("zh").unwrap()).is_none());
    }
}
