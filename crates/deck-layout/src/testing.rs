//! Ready-made layouts, for tests that need any layouts at all.

use crate::{Kind, Language, Layout, LayoutId, Level, Out, Table};
use deck_core::keys::Key;

/// The keys of the rows below, in the order of their characters.
const KEYS: [Key; 48] = [
    Key::Backquote,
    Key::Digit1,
    Key::Digit2,
    Key::Digit3,
    Key::Digit4,
    Key::Digit5,
    Key::Digit6,
    Key::Digit7,
    Key::Digit8,
    Key::Digit9,
    Key::Digit0,
    Key::Minus,
    Key::Equal,
    Key::Q,
    Key::W,
    Key::E,
    Key::R,
    Key::T,
    Key::Y,
    Key::U,
    Key::I,
    Key::O,
    Key::P,
    Key::BracketLeft,
    Key::BracketRight,
    Key::A,
    Key::S,
    Key::D,
    Key::F,
    Key::G,
    Key::H,
    Key::J,
    Key::K,
    Key::L,
    Key::Semicolon,
    Key::Quote,
    Key::Backslash,
    Key::Z,
    Key::X,
    Key::C,
    Key::V,
    Key::B,
    Key::N,
    Key::M,
    Key::Comma,
    Key::Period,
    Key::Slash,
    Key::Space,
];

/// English (US), id `us`.
pub fn us() -> Layout {
    layout(
        "us",
        "English (US)",
        "en",
        r"`1234567890-=qwertyuiop[]asdfghjkl;'\zxcvbnm,./ ",
        r#"~!@#$%^&*()_+QWERTYUIOP{}ASDFGHJKL:"|ZXCVBNM<>? "#,
    )
}

/// Russian, id `ru`.
pub fn ru() -> Layout {
    layout(
        "ru",
        "Russian",
        "ru",
        r"ё1234567890-=йцукенгшщзхъфывапролджэ\ячсмитьбю. ",
        r#"Ё!"№;%:?*()_+ЙЦУКЕНГШЩЗХЪФЫВАПРОЛДЖЭ/ЯЧСМИТЬБЮ, "#,
    )
}

/// A Chinese input method, id `pinyin`.
pub fn input_method() -> Layout {
    Layout {
        id: LayoutId::new("pinyin"),
        name: "Pinyin".into(),
        languages: Language::parse("zh").into_iter().collect(),
        kind: Kind::InputMethod,
    }
}

fn layout(id: &str, name: &str, language: &str, plain: &str, shift: &str) -> Layout {
    let level = |level, row: &str| {
        assert_eq!(row.chars().count(), KEYS.len(), "{id}, {level:?}");
        let outs: Vec<_> = row
            .chars()
            .map(|c| Out::Text(c.to_string().into()))
            .collect();
        KEYS.into_iter()
            .zip(outs)
            .map(move |(key, out)| (key, level, out))
    };
    Layout {
        id: LayoutId::new(id),
        name: name.into(),
        languages: Language::parse(language).into_iter().collect(),
        kind: Kind::Table(
            level(Level::Plain, plain)
                .chain(level(Level::Shift, shift))
                .collect::<Table>(),
        ),
    }
}
