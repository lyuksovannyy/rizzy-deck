//! From characters to keys, and from keys to the characters of another layout.

use crate::{Level, Out, Table};
use deck_core::keys::Key;
use std::collections::HashMap;
use unicode_normalization::{UnicodeNormalization as _, char::compose};
use zeroize::{DefaultIsZeroes, Zeroizing};

/// One key of a text, or a character that no key gives.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unit {
    Key(Key, Level),
    Raw(char),
}

impl Default for Unit {
    fn default() -> Self {
        Self::Raw('\0')
    }
}

impl DefaultIsZeroes for Unit {}

/// What a dead key gives together with the space bar. The marks are those of common layouts.
const ACCENTS: [(char, char); 13] = [
    ('\u{300}', '`'),
    ('\u{301}', '\''),
    ('\u{302}', '^'),
    ('\u{303}', '~'),
    ('\u{304}', '¯'),
    ('\u{306}', '˘'),
    ('\u{307}', '˙'),
    ('\u{308}', '"'),
    ('\u{30a}', '°'),
    ('\u{30b}', '˝'),
    ('\u{30c}', 'ˇ'),
    ('\u{327}', '¸'),
    ('\u{328}', '˛'),
];

/// The accent alone; the mark itself if there is none.
fn accent(mark: char) -> char {
    let found = ACCENTS.iter().find(|(it, _)| *it == mark);
    found.map_or(mark, |(_, accent)| *accent)
}

fn mark_of(accent: char) -> Option<char> {
    let found = ACCENTS.iter().find(|(_, it)| *it == accent);
    // Windows and macOS give this one, Linux the straight quote.
    let acute = || (accent == '´').then_some('\u{301}');
    found.map(|(mark, _)| *mark).or_else(acute)
}

/// Which key gives a character.
pub(crate) struct Keys {
    direct: HashMap<char, (Key, Level)>,
    dead: HashMap<char, (Key, Level)>,
}

impl Keys {
    pub(crate) fn new(table: &Table) -> Self {
        // A character can be on several keys: the main block goes first, then the lowest level.
        let extra = |key| matches!(key, Key::IntlBackslash | Key::IntlRo | Key::IntlYen);
        let mut all: Vec<_> = table.iter().collect();
        all.sort_by_key(|(key, level, _)| (extra(*key), *level, *key));
        let (mut direct, mut dead) = (HashMap::new(), HashMap::new());
        for (key, level, out) in all {
            match out {
                Out::Dead(mark) => dead.entry(*mark).or_insert((key, level)),
                Out::Text(_) => match out.as_char() {
                    Some(c) => direct.entry(c).or_insert((key, level)),
                    None => continue,
                },
            };
        }
        Self { direct, dead }
    }

    /// The dead key and the letter that give a character together.
    fn with_dead(&self, c: char) -> Option<[(Key, Level); 2]> {
        let mut parts = [c].into_iter().nfd();
        let mut base = parts.next()?;
        let mut mark = parts.next()?;
        for next in parts {
            base = compose(base, mark)?;
            mark = next;
        }
        Some([*self.dead.get(&mark)?, *self.direct.get(&base)?])
    }

    /// Whether the layout gives this character, with a dead key or without.
    pub(crate) fn can_type(&self, c: char) -> bool {
        self.direct.contains_key(&c) || self.with_dead(c).is_some()
    }

    /// The keys of a word. Where a character has a key of its own and can be made with a dead key as
    /// well, `dead_first` says which one to take.
    pub(crate) fn of(&self, word: &str, dead_first: bool) -> Zeroizing<Vec<Unit>> {
        let space = (Key::Space, Level::Plain);
        // Decomposed letters take two units of each, so nothing is left behind by growing.
        let mut units = Zeroizing::new(Vec::with_capacity(2 * word.len()));
        let mut chars = word.nfc().peekable();
        while let Some(c) = chars.next() {
            let direct = || self.direct.get(&c).map(|key| [Some(*key), None]);
            let mut dead = || {
                if let Some([dead, base]) = self.with_dead(c) {
                    return Some([Some(dead), Some(base)]);
                }
                let mark = mark_of(c)?;
                let dead = *self.dead.get(&mark)?;
                // Only before a letter that takes the accent the dead key needs the space bar.
                let takes_it = |next: &char| compose(*next, mark).is_some();
                Some([
                    Some(dead),
                    chars.peek().is_some_and(takes_it).then_some(space),
                ])
            };
            let keys = if dead_first {
                dead().or_else(direct)
            } else {
                direct().or_else(dead)
            };
            match keys {
                Some(keys) => {
                    units.extend(keys.into_iter().flatten().map(|(k, l)| Unit::Key(k, l)))
                }
                None => units.push(Unit::Raw(c)),
            }
        }
        units
    }
}

/// What keys give in a layout.
pub(crate) struct Converted {
    pub(crate) text: Zeroizing<String>,
    /// How many letters have no counterpart there and stayed as they were.
    pub(crate) left: usize,
}

/// Reads the keys in `to`. A key that gives nothing there keeps what it gives in `from`.
pub(crate) fn read(units: &[Unit], from: &Table, to: &Table) -> Converted {
    let mut text = Zeroizing::new(String::with_capacity(8 * units.len() + 8));
    let mut left = 0;
    let mut dead = None;
    for unit in units {
        let mut keep = |c: char| {
            left += usize::from(c.is_alphabetic());
            c
        };
        let c = match *unit {
            Unit::Raw(c) => keep(c),
            Unit::Key(key, level) => match (to.get(key, level), from.get(key, level)) {
                (Some(Out::Dead(mark)), _) => {
                    text.extend(dead.replace(*mark).map(accent));
                    continue;
                }
                (Some(out), _) if out.as_char().is_some() => out.as_char().unwrap_or_default(),
                (Some(Out::Text(several)), _) => {
                    text.extend(dead.take().map(accent));
                    text.push_str(several);
                    continue;
                }
                (None, Some(Out::Dead(mark))) => keep(accent(*mark)),
                (None, Some(Out::Text(own))) => {
                    text.extend(dead.take().map(accent));
                    own.chars().for_each(|c| text.push(keep(c)));
                    continue;
                }
                (None, None) => continue,
            },
        };
        match dead.take() {
            None => text.push(c),
            Some(mark) if c == ' ' => text.push(accent(mark)),
            Some(mark) => match compose(c, mark) {
                Some(both) => text.push(both),
                None => text.extend([accent(mark), c]),
            },
        }
    }
    text.extend(dead.map(accent));
    Converted { text, left }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Layout, testing::*};

    fn convert(text: &str, from: &Layout, to: &Layout, dead_first: bool) -> String {
        let (from, to) = (from.table().unwrap(), to.table().unwrap());
        read(&Keys::new(from).of(text, dead_first), from, to)
            .text
            .to_string()
    }

    fn there(text: &str, from: &Layout, to: &Layout) -> String {
        convert(text, from, to, false)
    }

    #[test]
    fn the_same_keys_in_another_layout() {
        let all = [us(), us_intl(), nl(), ru(), ua(), de()];
        let [us, _, nl, ru, ua, de] = &all;
        for (text, from, to, expected) in [
            ("Ghbdtn", us, ru, "Привет"),
            ("цукудв!", ru, nl, "wereld!"),
            ("ghbdsn", us, ua, "привіт"),
            ("привіт", ua, ru, "привыт"),
            ("yeit", us, de, "zeit"),
            // A character that is on no key, and one whose key gives nothing here.
            ("漢d", us, ru, "漢в"),
            ("œd", &all[1], ru, "œв"),
        ] {
            assert_eq!(there(text, from, to), expected);
        }
    }

    #[test]
    fn there_and_back_is_the_same() {
        let all = [us(), ru(), ua()];
        for from in &all {
            for to in &all {
                for text in ["ghbdtn", "GhBdTn", "привет", "123", "a,b.c"] {
                    let keys = Keys::new(from.table().unwrap());
                    if text.chars().all(|c| keys.can_type(c)) {
                        assert_eq!(there(&there(text, from, to), to, from), text);
                    }
                }
            }
        }
    }

    #[test]
    fn dead_keys_give_accents() {
        let (us, intl, nl) = (us(), us_intl(), nl());
        // The quote of a US keyboard is a dead key on a Dutch one.
        assert_eq!(there("'e'en", &us, &nl), "één");
        assert_eq!(there("één", &nl, &us), "'e'en");
        assert_eq!(there("' ", &us, &nl), "'");
        assert_eq!(there("'", &us, &nl), "'");
        assert_eq!(there("'t", &us, &nl), "'t");
        assert_eq!(there("''", &us, &nl), "''");
        // On a key of its own, and with a dead key.
        assert_eq!(there("ü", &nl, &us), "ü");
        assert_eq!(convert("ü", &nl, &us, true), "[u");
        assert_eq!(there("ü", &nl, &intl), "ú");
        // The same letter with its accent as a second character.
        assert_eq!(convert("u\u{308}", &nl, &us, true), "[u");
        assert_eq!(there("ế", &nl, &us), "ế");
    }

    #[test]
    fn an_accent_alone_needs_the_space_bar() {
        let (intl, ru) = (us_intl(), ru());
        assert_eq!(convert("'", &intl, &ru, true), "э");
        assert_eq!(convert("'e", &intl, &ru, true), "э у");
        assert_eq!(convert("'t", &intl, &ru, true), "эе");
    }

    #[test]
    fn letters_without_a_counterpart_are_counted() {
        let (us, ru) = (us(), ru());
        let (us, ru) = (us.table().unwrap(), ru.table().unwrap());
        let read = read(&Keys::new(us).of("é漢d1€", false), us, ru);
        assert_eq!((read.text.as_str(), read.left), ("é漢в1€", 2));
    }

    #[test]
    fn the_main_block_goes_first() {
        let us = us();
        let keys = Keys::new(us.table().unwrap());
        assert!(keys.direct[&'<'] == (Key::Comma, Level::Shift));
        assert!(keys.direct[&'|'] == (Key::Backslash, Level::Shift));
    }
}
