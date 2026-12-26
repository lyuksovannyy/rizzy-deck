//! Which languages are written with a layout.

use crate::convert::Keys;
use crate::{Language, Layout, LayoutId, data};

/// The letters without which a language cannot be written. Letters that are often left out, such as
/// the `é` of Dutch, are not among them.
const ALPHABETS: &[(&str, &str)] = &[
    ("de", "abcdefghijklmnopqrstuvwxyzäöüß"),
    ("en", "abcdefghijklmnopqrstuvwxyz"),
    ("nl", "abcdefghijklmnopqrstuvwxyz"),
    ("ru", "абвгдежзийклмнопрстуфхцчшщъыьэюяё"),
    ("uk", "абвгґдеєжзиіїйклмнопрстуфхцчшщьюя"),
];

/// Adds the languages of the user's locales. One that no layout has goes to the end of the list of
/// every layout that can type its whole alphabet: with a Dutch locale and only a US and a Russian
/// keyboard, Dutch is written with the US one.
///
/// Backends call this after the system told the languages of each layout. What the user has set in
/// [`Context::languages`](crate::Context::languages) goes before both.
pub fn add_locales(layouts: &mut [Layout], locales: &[Language]) {
    for language in locales {
        let alphabet = ALPHABETS.iter().find(|(code, _)| *code == language.code());
        let has_it = |layout: &Layout| layout.languages.contains(language);
        let (Some((_, alphabet)), false) = (alphabet, layouts.iter().any(has_it)) else {
            continue;
        };
        for layout in &mut *layouts {
            let keys = layout.table().map(Keys::new);
            if keys.is_some_and(|keys| alphabet.chars().all(|c| keys.can_type(c))) {
                layout.languages.push(language.clone());
            }
        }
    }
}

/// A layout that Linux desktops offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XkbLayout {
    /// The code, such as `us`.
    pub code: &'static str,
    /// The variant, such as `intl`. Empty if there is none.
    pub variant: &'static str,
    /// The name, which a keymap has as the name of the group, such as "English (US)".
    pub name: &'static str,
    /// What is written with it, the most likely first.
    pub languages: Vec<Language>,
}

impl XkbLayout {
    /// The layout with this name. Not the name that a desktop shows, which can be translated.
    pub fn by_name(name: &str) -> Option<Self> {
        Self::all().find(|it| it.name == name)
    }

    /// The layout with this code and variant, which can be empty.
    pub fn by_code(code: &str, variant: &str) -> Option<Self> {
        Self::all().find(|it| it.code == code && it.variant == variant)
    }

    /// The id, such as `us(intl)`.
    pub fn id(&self) -> LayoutId {
        LayoutId::with_variant(self.code, self.variant)
    }

    fn all() -> impl Iterator<Item = Self> {
        data::XKB.lines().filter_map(|line| {
            let mut fields = line.split('\t');
            let (code, variant) = (fields.next()?, fields.next()?);
            Some(Self {
                code,
                variant,
                name: fields.next()?,
                languages: (fields.next()?.split(' ').filter_map(Language::parse)).collect(),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;

    fn codes(layout: &Layout) -> Vec<&str> {
        layout.languages.iter().map(Language::code).collect()
    }

    fn locales(codes: &str) -> Vec<Language> {
        codes.split(' ').filter_map(Language::parse).collect()
    }

    #[test]
    fn a_locale_goes_to_the_layouts_that_can_type_it() {
        let mut layouts = [us(), ru(), input_method()];
        add_locales(&mut layouts, &locales("en_US nl_NL.UTF-8 ru_RU nl C"));
        assert_eq!(codes(&layouts[0]), ["en", "nl"]);
        assert_eq!(codes(&layouts[1]), ["ru"]);
        assert_eq!(codes(&layouts[2]), ["zh"]);
    }

    #[test]
    fn a_language_that_has_a_layout_goes_nowhere_else() {
        let mut layouts = [us(), ru(), nl()];
        add_locales(&mut layouts, &locales("nl"));
        assert_eq!(codes(&layouts[0]), ["en"]);
    }

    #[test]
    fn dead_keys_count_as_typing_a_letter() {
        let mut layouts = [us(), us_intl()];
        add_locales(&mut layouts, &locales("de uk xx"));
        assert_eq!(codes(&layouts[0]), ["en"]);
        assert_eq!(codes(&layouts[1]), ["en", "de"]);
    }

    #[test]
    fn every_language_with_a_table_has_an_alphabet() {
        assert!(
            ALPHABETS
                .iter()
                .map(|(code, _)| *code)
                .eq(data::CODES.iter().copied())
        );
    }

    #[test]
    fn layouts_are_found_by_the_name_of_the_group() {
        for layout in [us(), us_intl(), nl(), ru(), ua(), de()] {
            let found = XkbLayout::by_name(&layout.name).unwrap();
            assert_eq!(found.id(), layout.id);
            assert_eq!(found.languages, layout.languages);
            assert_eq!(XkbLayout::by_code(found.code, found.variant), Some(found));
        }
        assert_eq!(XkbLayout::by_name("Нидерландская"), None);
        assert!(XkbLayout::all().count() > 700);
    }
}
