//! Typing with the keys of a US keyboard, for text that the active layout has on the same keys.

use super::text::Keys;
use crate::error::{InputError, Result};
use crate::layouts;
use deck_core::keys::Key;
use deck_layout::{Layout, Level, Out};
use std::time::Duration;

/// The key and whether Shift is needed for a character on the US layout.
pub(super) fn us_key(character: char) -> Option<(Key, bool)> {
    let lower = character.to_ascii_lowercase();
    if lower.is_ascii_alphanumeric() {
        // The keysyms of the US layout are the ASCII codes.
        return Key::from_keysym(u32::from(lower)).map(|key| (key, character != lower));
    }
    Some(match character {
        '\n' => (Key::Enter, false),
        '\t' => (Key::Tab, false),
        ' ' => (Key::Space, false),
        '!' => (Key::Digit1, true),
        '@' => (Key::Digit2, true),
        '#' => (Key::Digit3, true),
        '$' => (Key::Digit4, true),
        '%' => (Key::Digit5, true),
        '^' => (Key::Digit6, true),
        '&' => (Key::Digit7, true),
        '*' => (Key::Digit8, true),
        '(' => (Key::Digit9, true),
        ')' => (Key::Digit0, true),
        '-' => (Key::Minus, false),
        '_' => (Key::Minus, true),
        '=' => (Key::Equal, false),
        '+' => (Key::Equal, true),
        '[' => (Key::BracketLeft, false),
        '{' => (Key::BracketLeft, true),
        ']' => (Key::BracketRight, false),
        '}' => (Key::BracketRight, true),
        '\\' => (Key::Backslash, false),
        '|' => (Key::Backslash, true),
        ';' => (Key::Semicolon, false),
        ':' => (Key::Semicolon, true),
        '\'' => (Key::Quote, false),
        '"' => (Key::Quote, true),
        '`' => (Key::Backquote, false),
        '~' => (Key::Backquote, true),
        ',' => (Key::Comma, false),
        '<' => (Key::Comma, true),
        '.' => (Key::Period, false),
        '>' => (Key::Period, true),
        '/' => (Key::Slash, false),
        '?' => (Key::Slash, true),
        _ => return None,
    })
}

/// Types ASCII text by pressing keys.
pub(super) fn type_text(text: &str, delay: Duration, keys: &mut dyn Keys) -> Result<()> {
    let mut shifted = false;
    let mut result = Ok(());
    for character in text.chars() {
        let Some((key, shift)) = us_key(character) else {
            result = Err(InputError::Untypeable { character });
            break;
        };
        if shift != shifted {
            result = keys.press(Key::ShiftLeft, shift);
            if result.is_err() {
                break;
            }
            shifted = shift;
        }
        result = keys.press(key, true).and_then(|()| keys.press(key, false));
        if result.is_err() {
            break;
        }
        std::thread::sleep(delay);
    }
    if shifted {
        result = result.and(keys.press(Key::ShiftLeft, false));
    }
    result
}

/// Fails unless the active layout types this text with the keys of a US keyboard. The name of a layout
/// does not tell: KDE leaves the variant out, so that Dvorak is "us" as well, and most layouts have the
/// letters or the digits where the US one has them.
pub(super) fn check_active(text: &str) -> Result<(), String> {
    let read = || -> Result<Option<Layout>> {
        let layouts = layouts::open()?;
        let Some(index) = layouts.active()? else {
            return Ok(None);
        };
        Ok(layouts.list()?.into_iter().nth(index))
    };
    match read() {
        Ok(Some(layout)) if types(&layout, text) => Ok(()),
        Ok(Some(layout)) => Err(format!("the active layout is {}", layout.name)),
        Ok(None) => Err("the desktop does not tell the active layout".into()),
        Err(error) => Err(error.to_string()),
    }
}

/// Whether the keys that type this text on a US keyboard type it with this layout, too.
fn types(layout: &Layout, text: &str) -> bool {
    text.chars().all(|character| match us_key(character) {
        // Enter and Tab are the same everywhere.
        Some((Key::Enter | Key::Tab, _)) => true,
        Some((key, shift)) => {
            let out = layout
                .table()
                .and_then(|table| table.get(key, Level::new(shift, false)));
            out.and_then(Out::as_char) == Some(character)
        }
        None => false,
    })
}

/// The major and minor version of the KWin that runs, if it tells.
pub(super) fn kwin_version() -> Option<(u32, u32)> {
    let read = || -> zbus::Result<String> {
        session_bus()?
            .call_method(
                Some("org.kde.KWin"),
                "/KWin",
                Some("org.kde.KWin"),
                "supportInformation",
                &(),
            )?
            .body()
            .deserialize()
    };
    read()
        .inspect_err(|error| log::debug!("KWin does not tell its version: {error}"))
        .ok()
        .and_then(|text| parse_kwin_version(&text))
}

fn parse_kwin_version(support_information: &str) -> Option<(u32, u32)> {
    let version = support_information
        .lines()
        .find_map(|line| line.trim().strip_prefix("KWin version:"))?;
    let mut parts = version.trim().split('.');
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

fn session_bus() -> zbus::Result<zbus::blocking::Connection> {
    zbus::blocking::connection::Builder::session()?
        .method_timeout(Duration::from_secs(1))
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_layout::testing;

    #[test]
    fn all_printable_ascii_has_a_key() {
        let mut seen = std::collections::HashSet::new();
        for character in ' '..='~' {
            let key = us_key(character).unwrap_or_else(|| panic!("no key for {character:?}"));
            assert!(seen.insert(key), "{character:?} shares {key:?}");
        }
        assert_eq!(us_key('Q'), Some((Key::Q, true)));
        assert_eq!(us_key('7'), Some((Key::Digit7, false)));
        assert_eq!(us_key('é'), None);
    }

    #[test]
    fn shift_is_held_across_capitals() {
        let mut events = Vec::new();
        type_text("aBC", Duration::ZERO, &mut |key, down| {
            events.push((key, down));
            Ok(())
        })
        .unwrap();
        assert_eq!(
            events,
            [
                (Key::A, true),
                (Key::A, false),
                (Key::ShiftLeft, true),
                (Key::B, true),
                (Key::B, false),
                (Key::C, true),
                (Key::C, false),
                (Key::ShiftLeft, false),
            ]
        );
    }

    #[test]
    fn shift_is_released_after_an_error() {
        let mut last = None;
        let result = type_text("Aé", Duration::ZERO, &mut |key, down| {
            last = Some((key, down));
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(last, Some((Key::ShiftLeft, false)));
    }

    #[test]
    fn the_keys_of_the_layout_decide() {
        let ascii: String = (' '..='~').chain(['\n', '\t']).collect();
        assert!(types(&testing::us(), &ascii));
        assert!(!types(&testing::us_intl(), "it's"), "a dead key");
        assert!(types(&testing::us_intl(), "Hello, World!"));
        assert!(!types(&testing::ru(), "Hello"));
        assert!(types(&testing::ru(), "2026 - 12\n"));
        assert!(!types(&testing::de(), "z"), "it has y there");
        assert!(!types(&testing::us(), "é"));
        assert!(!types(&testing::input_method(), "a"));
    }

    #[test]
    fn kwin_versions_are_read() {
        let text = "KWin Support Information:\n\nVersion\n=======\nKWin version: 6.8.4\n\
                    Qt Version: 6.12.1\n";
        assert_eq!(parse_kwin_version(text), Some((6, 8)));
        assert_eq!(parse_kwin_version("KWin version: 6.10.80"), Some((6, 10)));
        assert_eq!(parse_kwin_version("Qt Version: 6.12.1"), None);
        assert_eq!(parse_kwin_version("KWin version: git"), None);
    }
}
