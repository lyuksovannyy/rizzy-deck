//! Typing with the keys of a US keyboard, for where the active layout is known to be US.

use super::text::Keys;
use crate::error::{InputError, Result};
use crate::session::Session;
use deck_core::keys::Key;
use std::process::Command;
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

/// The active layout as the desktop reports it, such as "us" or "us(intl)". `None` when there is no
/// way to know.
pub(super) fn active_layout(session: &Session) -> Option<String> {
    if session.is_kde() {
        kde_layout().ok()
    } else if session.is_gnome() {
        gnome_layout()
    } else {
        None
    }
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

/// KWin has the list only when more than one layout is set up; the call fails otherwise.
fn kde_layout() -> zbus::Result<String> {
    let connection = session_bus()?;
    let call = |method: &str| {
        connection.call_method(
            Some("org.kde.keyboard"),
            "/Layouts",
            Some("org.kde.KeyboardLayouts"),
            method,
            &(),
        )
    };
    let index: u32 = call("getLayout")?.body().deserialize()?;
    let list: Vec<(String, String, String)> = call("getLayoutsList")?.body().deserialize()?;
    let (name, variant, _) = list
        .into_iter()
        .nth(index as usize)
        .ok_or_else(|| zbus::Error::Failure("no active layout".into()))?;
    Ok(if variant.is_empty() {
        name
    } else {
        format!("{name}({variant})")
    })
}

fn gnome_layout() -> Option<String> {
    let read = |key: &str| {
        let output = Command::new("gsettings")
            .args(["get", "org.gnome.desktop.input-sources", key])
            .output()
            .ok()?;
        first_gnome_source(&String::from_utf8_lossy(&output.stdout))
    };
    // The most recently used one is the active one. The list is empty until the first switch.
    read("mru-sources").or_else(|| read("sources"))
}

/// The first layout of a GVariant list such as `[('xkb', 'us+intl'), ('ibus', 'mozc')]`. An input
/// method is not a layout, so it yields its name with a prefix and is never taken for US.
fn first_gnome_source(list: &str) -> Option<String> {
    let mut quoted = list.split('\'').skip(1).step_by(2);
    let (kind, name) = (quoted.next()?, quoted.next()?);
    Some(match kind {
        "xkb" => match name.split_once('+') {
            Some((layout, variant)) => format!("{layout}({variant})"),
            None => name.to_owned(),
        },
        _ => format!("{kind}:{name}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn kwin_versions_are_read() {
        let text = "KWin Support Information:\n\nVersion\n=======\nKWin version: 6.8.4\n\
                    Qt Version: 6.12.1\n";
        assert_eq!(parse_kwin_version(text), Some((6, 8)));
        assert_eq!(parse_kwin_version("KWin version: 6.10.80"), Some((6, 10)));
        assert_eq!(parse_kwin_version("Qt Version: 6.12.1"), None);
        assert_eq!(parse_kwin_version("KWin version: git"), None);
    }

    #[test]
    fn gnome_sources_are_read() {
        let first = |list| first_gnome_source(list);
        assert_eq!(first("[('xkb', 'us'), ('xkb', 'ru')]\n").unwrap(), "us");
        assert_eq!(first("[('xkb', 'us+intl')]").unwrap(), "us(intl)");
        assert_eq!(first("[('ibus', 'mozc-jp')]").unwrap(), "ibus:mozc-jp");
        assert_eq!(first("@a(ss) []"), None);
    }
}
