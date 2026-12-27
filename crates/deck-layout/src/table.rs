use crate::Language;
use deck_core::keys::Key;
use std::collections::BTreeMap;
use std::fmt;

/// Which layout: its code, with the variant in brackets if there is one, such as `us` or `us(intl)`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LayoutId(String);

impl LayoutId {
    /// The id for a code that has its variant already, or a system's own name for the layout.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// The id for a code and a variant, which can be empty.
    pub fn with_variant(code: &str, variant: &str) -> Self {
        if variant.is_empty() {
            Self::new(code)
        } else {
            Self(format!("{code}({variant})"))
        }
    }

    /// The text of it.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for LayoutId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A keyboard layout that is set up on this system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// Which one.
    pub id: LayoutId,
    /// The name for people, such as "English (US)".
    pub name: String,
    /// What is written with it, the most likely first. Empty if that is not known.
    pub languages: Vec<Language>,
    /// What its keys give.
    pub kind: Kind,
}

impl Layout {
    /// What its keys give; `None` for an input method.
    pub fn table(&self) -> Option<&Table> {
        match &self.kind {
            Kind::Table(table) => Some(table),
            Kind::InputMethod => None,
        }
    }
}

/// How a layout makes characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// Each key gives a certain text.
    Table(Table),
    /// A program composes the text, as for Chinese. Nothing can be converted from it or to it.
    InputMethod,
}

/// Which of the characters of a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Level {
    /// The key alone.
    Plain,
    /// With Shift.
    Shift,
    /// With AltGr, which is Option on macOS.
    AltGr,
    /// With both.
    ShiftAltGr,
}

impl Level {
    /// The level for the modifiers that are held.
    pub const fn new(shift: bool, alt_gr: bool) -> Self {
        match (shift, alt_gr) {
            (false, false) => Self::Plain,
            (true, false) => Self::Shift,
            (false, true) => Self::AltGr,
            (true, true) => Self::ShiftAltGr,
        }
    }

    /// Whether it needs Shift.
    pub const fn shift(self) -> bool {
        matches!(self, Self::Shift | Self::ShiftAltGr)
    }

    /// Whether it needs AltGr.
    pub const fn alt_gr(self) -> bool {
        matches!(self, Self::AltGr | Self::ShiftAltGr)
    }
}

/// What a key gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Out {
    /// This text, nearly always one character.
    Text(Box<str>),
    /// Nothing yet: it changes the next letter. The combining mark, such as U+0301.
    Dead(char),
}

impl Out {
    /// The character, if it gives exactly one.
    pub fn as_char(&self) -> Option<char> {
        let Self::Text(text) = self else {
            return None;
        };
        let mut chars = text.chars();
        chars.next().filter(|_| chars.next().is_none())
    }
}

/// What every typing key gives on every level, without Caps Lock. The numeric keypad is left out, as
/// it is the same in all layouts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Table(BTreeMap<(Key, Level), Out>);

impl Table {
    /// Whether a table has this key: it types something and is not on the numeric keypad.
    pub fn covers(key: Key) -> bool {
        key.is_typing() && key.to_keysym() <= 0xff
    }

    /// Says what a key gives. A key that tables do not [cover](Self::covers) is left out.
    pub fn insert(&mut self, key: Key, level: Level, out: Out) {
        if Self::covers(key) {
            self.0.insert((key, level), out);
        }
    }

    /// What a key gives; `None` if nothing.
    pub fn get(&self, key: Key, level: Level) -> Option<&Out> {
        self.0.get(&(key, level))
    }

    /// Everything the layout can type, by key.
    pub fn iter(&self) -> impl Iterator<Item = (Key, Level, &Out)> {
        self.0.iter().map(|((key, level), out)| (*key, *level, out))
    }

    /// The level that a key had, given the modifiers and Caps Lock. Caps Lock acts as Shift on keys
    /// whose two characters are the same letter, small and capital, and on no others.
    pub fn level(&self, key: Key, shift: bool, alt_gr: bool, caps_lock: bool) -> Level {
        Level::new(shift != (caps_lock && self.is_letter(key, alt_gr)), alt_gr)
    }

    /// Whether Caps Lock acts on a key: its two characters are the same letter, small and capital.
    pub(crate) fn is_letter(&self, key: Key, alt_gr: bool) -> bool {
        let char = |shift| self.get(key, Level::new(shift, alt_gr))?.as_char();
        let (Some(small), Some(capital)) = (char(false), char(true)) else {
            return false;
        };
        small != capital && capital.to_lowercase().eq([small])
    }
}

impl FromIterator<(Key, Level, Out)> for Table {
    fn from_iter<T: IntoIterator<Item = (Key, Level, Out)>>(iter: T) -> Self {
        let mut table = Self::default();
        for (key, level, out) in iter {
            table.insert(key, level, out);
        }
        table
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    #[test]
    fn ids_have_the_variant_in_brackets() {
        assert_eq!(LayoutId::with_variant("us", "intl").as_str(), "us(intl)");
        assert_eq!(LayoutId::with_variant("ru", ""), LayoutId::new("ru"));
    }

    #[test]
    fn levels_are_modifiers() {
        for shift in [false, true] {
            for alt_gr in [false, true] {
                let level = Level::new(shift, alt_gr);
                assert_eq!((level.shift(), level.alt_gr()), (shift, alt_gr));
            }
        }
    }

    #[test]
    fn caps_lock_changes_letters_only() {
        let (us, ru) = (testing::us(), testing::ru());
        let (us, ru) = (us.table().unwrap(), ru.table().unwrap());
        assert_eq!(us.level(Key::A, false, false, true), Level::Shift);
        assert_eq!(us.level(Key::A, true, false, true), Level::Plain);
        assert_eq!(us.level(Key::A, true, false, false), Level::Shift);
        // A bracket in one layout is a letter in the other.
        assert_eq!(us.level(Key::BracketLeft, false, false, true), Level::Plain);
        assert_eq!(ru.level(Key::BracketLeft, false, false, true), Level::Shift);
        assert_eq!(us.level(Key::Digit1, false, false, true), Level::Plain);
    }

    #[test]
    fn the_keypad_is_left_out() {
        let mut table = Table::default();
        for key in [Key::Numpad1, Key::NumpadAdd, Key::Enter, Key::F1] {
            table.insert(key, Level::Plain, Out::Text("1".into()));
        }
        assert_eq!(table, Table::default());
        assert!(Table::covers(Key::Space) && Table::covers(Key::IntlYen));
    }

    #[test]
    fn dead_keys_and_ligatures_are_no_character() {
        assert_eq!(Out::Text("é".into()).as_char(), Some('é'));
        assert_eq!(Out::Text("لا".into()).as_char(), None);
        assert_eq!(Out::Text("".into()).as_char(), None);
        assert_eq!(Out::Dead('\u{301}').as_char(), None);
    }
}
