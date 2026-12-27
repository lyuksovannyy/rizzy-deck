//! Ready-made layouts, for tests that need any layouts at all.
//!
//! They are what `xkbcli compile-keymap` of xkeyboard-config 2.49 gives.

use crate::{Kind, Language, Layout, LayoutId, Level, Out, Table};
use deck_core::keys::Key;

/// The keys of the rows below, in the order of their characters. The space bar is added to all.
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
    Key::IntlBackslash,
];

/// Dead keys are written with this in front of their mark.
const DEAD: char = '\u{25cc}';
/// The key gives nothing on this level.
const NONE: &str = "∅";

/// English (US), id `us`.
pub fn us() -> Layout {
    layout(
        "us",
        "English (US)",
        "en",
        [
            r#"` 1 2 3 4 5 6 7 8 9 0 - = q w e r t y u i o p [ ] a s d f g h j k l ; ' \ z x c v b n m , . / <"#,
            r#"~ ! @ # $ % ^ & * ( ) _ + Q W E R T Y U I O P { } A S D F G H J K L : " | Z X C V B N M < > ? >"#,
            r#"∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ |"#,
            r#"∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ¦"#,
        ],
    )
}

/// English (US, intl., with dead keys), id `us(intl)`.
pub fn us_intl() -> Layout {
    layout(
        "us(intl)",
        "English (US, intl., with dead keys)",
        "en",
        [
            r#"◌̀ 1 2 3 4 5 6 7 8 9 0 - = q w e r t y u i o p [ ] a s d f g h j k l ; ◌́ \ z x c v b n m , . / \"#,
            r#"◌̃ ! @ # $ % ◌̂ & * ( ) _ + Q W E R T Y U I O P { } A S D F G H J K L : ◌̈ | Z X C V B N M < > ? |"#,
            r#"` ¡ ² ³ ¤ € ¼ ½ ¾ ‘ ’ ¥ × ä å é ® þ ü ú í ó ö « » á ß ð ë g h ï œ ø ¶ ' ¬ æ · © v b ñ µ ç ◌̇ ¿ \"#,
            r#"~ ¹ ◌̋ ◌̄ £ ◌̧ ^ ◌̛ ◌̨ ◌̆ ◌̊ ◌̣ ÷ Ä Å É ™ Þ Ü Ú Í Ó Ö “ ” Á § Ð Ë G H Ï Œ Ø ° " ¦ Æ ◌̵ ¢ V B Ñ ± Ç ◌̌ ◌̉ |"#,
        ],
    )
}

/// Dutch, id `nl`.
pub fn nl() -> Layout {
    layout(
        "nl",
        "Dutch",
        "nl",
        [
            r#"@ 1 2 3 4 5 6 7 8 9 0 / ° q w e r t y u i o p ◌̈ * a s d f g h j k l + ◌́ < z x c v b n m , . - ]"#,
            r#"§ ! " # $ % & _ ( ) ' ? ◌̃ Q W E R T Y U I O P ◌̂ | A S D F G H J K L ± ◌̀ > Z X C V B N M ; : = ["#,
            r#"¬ ¹ ² ³ ¼ ½ ¾ £ { } ° \ ◌̧ @ ſ € ¶ þ ÿ ü ï ò ¶ ~ ◌̃ á ß ð ª ŋ ħ ◌̉ ĸ ł ◌́ ' ◌̀ « » ¢ “ ” ñ μ ¸ · ∅ |"#,
            r#"¬ ¡ ⅛ £ $ ⅜ ⅝ ⅞ [ ] ™ ¿ ◌̨ Ω § ¢ ® Þ ¥ Ü Ï Ò Þ ^ ◌̄ Á ẞ Ð ª Ŋ Ħ ◌̛ & Ł ◌̋ ` ◌̆ < > © ‘ ’ Ñ º « » ◌̇ ¦"#,
        ],
    )
}

/// Russian, id `ru`.
pub fn ru() -> Layout {
    layout(
        "ru",
        "Russian",
        "ru",
        [
            r#"ё 1 2 3 4 5 6 7 8 9 0 - = й ц у к е н г ш щ з х ъ ф ы в а п р о л д ж э \ я ч с м и т ь б ю . /"#,
            r#"Ё ! " № ; % : ? * ( ) _ + Й Ц У К Е Н Г Ш Щ З Х Ъ Ф Ы В А П Р О Л Д Ж Э / Я Ч С М И Т Ь Б Ю , |"#,
            r#"∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ₽ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ |"#,
            r#"∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ∅ ¦"#,
        ],
    )
}

/// Ukrainian, id `ua`.
pub fn ua() -> Layout {
    layout(
        "ua",
        "Ukrainian",
        "uk",
        [
            r#"' 1 2 3 4 5 6 7 8 9 0 - = й ц у к е н г ш щ з х ї ф і в а п р о л д ж є ґ я ч с м и т ь б ю . /"#,
            r#"ʼ ! " № ; % : ? * ( ) _ + Й Ц У К Е Н Г Ш Щ З Х Ї Ф І В А П Р О Л Д Ж Є Ґ Я Ч С М И Т Ь Б Ю , |"#,
            r#"∅ ¹ ² § $ ° < > • [ ] — ≠ ј џ ў ® ё њ ґ ∅ ∅ ∅ ∅ ъ ∅ ы ∅ ∅ ∅ ∅ ∅ љ ђ ∅ э \ ∅ ћ © ∅ ∅ ™ ∅ « » / |"#,
            r#"~ ∅ ’ ₴ € ∅ ∅ ∅ ∅ { } – ± Ј Џ Ў ∅ Ё Њ Ґ ∅ ∅ ∅ ∅ Ъ ∅ Ы ∅ ∅ ∅ ∅ ∅ Љ Ђ ∅ Э | ∅ Ћ ∅ ∅ ∅ ∅ ∅ „ “ … ¦"#,
        ],
    )
}

/// German, id `de`.
pub fn de() -> Layout {
    layout(
        "de",
        "German",
        "de",
        [
            r#"◌̂ 1 2 3 4 5 6 7 8 9 0 ß ◌́ q w e r t z u i o p ü + a s d f g h j k l ö ä # y x c v b n m , . - <"#,
            r#"° ! " § $ % & / ( ) = ? ◌̀ Q W E R T Z U I O P Ü * A S D F G H J K L Ö Ä ' Y X C V B N M ; : _ >"#,
            r#"′ ¹ ² ³ ¼ ½ ¬ { [ ] } \ ◌̧ @ ſ € ¶ ŧ ← ↓ → ø þ ◌̈ ~ æ ſ ð đ ŋ ħ ◌̣ ĸ ł ◌̋ ◌̂ ’ » « ¢ „ “ ” µ · … – |"#,
            r#"″ ¡ ⅛ £ ¤ ⅜ ⅝ ⅞ ™ ± ° ¿ ◌̨ Ω § € ® Ŧ ¥ ↑ ı Ø Þ ◌̊ ¯ Æ ẞ Ð ª Ŋ Ħ ◌̇ & Ł ◌̣ ◌̌ ◌̆ › ‹ © ‚ ‘ ’ º × ÷ — ◌̱"#,
        ],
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

fn layout(id: &str, name: &str, language: &str, rows: [&str; 4]) -> Layout {
    let levels = [Level::Plain, Level::Shift, Level::AltGr, Level::ShiftAltGr];
    let mut table = Table::default();
    for (level, row) in levels.into_iter().zip(rows) {
        assert_eq!(row.split(' ').count(), KEYS.len(), "{id}, {level:?}");
        for (key, out) in KEYS.into_iter().zip(row.split(' ')) {
            match out.strip_prefix(DEAD).and_then(|mark| mark.chars().next()) {
                Some(mark) => table.insert(key, level, Out::Dead(mark)),
                None if out != NONE => table.insert(key, level, Out::Text(out.into())),
                None => {}
            }
        }
        table.insert(Key::Space, level, Out::Text(" ".into()));
    }
    Layout {
        id: LayoutId::new(id),
        name: name.into(),
        languages: Language::parse(language).into_iter().collect(),
        kind: Kind::Table(table),
    }
}
