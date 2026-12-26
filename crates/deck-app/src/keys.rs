//! Between GPUI's keystrokes and the shortcuts of `deck-core`.

use deck_core::keys::{Key, Modifiers};
use deck_core::platform::Platform;
use deck_core::shortcut::{InvalidGlobalShortcut, Shortcut};
use gpui_kit::Keystroke;

/// The characters Shift gives on a US keyboard, and the keys they are on. Some systems report the
/// character instead of the key.
const SHIFTED: [(&str, Key); 21] = [
    ("!", Key::Digit1),
    ("@", Key::Digit2),
    ("#", Key::Digit3),
    ("$", Key::Digit4),
    ("%", Key::Digit5),
    ("^", Key::Digit6),
    ("&", Key::Digit7),
    ("*", Key::Digit8),
    ("(", Key::Digit9),
    (")", Key::Digit0),
    ("_", Key::Minus),
    ("+", Key::Equal),
    ("{", Key::BracketLeft),
    ("}", Key::BracketRight),
    ("|", Key::Backslash),
    (":", Key::Semicolon),
    ("\"", Key::Quote),
    ("~", Key::Backquote),
    ("<", Key::Comma),
    (">", Key::Period),
    ("?", Key::Slash),
];

/// A key with the main modifier, Cmd on macOS and Ctrl elsewhere, for a GPUI key binding:
/// `mod_key!("k")`.
#[macro_export]
macro_rules! mod_key {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $key)
        } else {
            concat!("ctrl-", $key)
        }
    };
}

/// The shortcut a key press stands for, or `None` for a modifier alone and for keys that
/// shortcuts cannot use.
pub fn shortcut_of(keystroke: &Keystroke) -> Option<Shortcut> {
    let held = &keystroke.modifiers;
    let mut modifiers = Modifiers::new(held.control, held.shift, held.alt, held.platform);
    let shifted = SHIFTED.iter().find(|(text, _)| *text == keystroke.key);
    let key = match shifted {
        Some((_, key)) => {
            modifiers.set(Modifiers::SHIFT, true);
            *key
        }
        None => keystroke.key.parse::<Key>().ok()?,
    };
    key.as_modifier()
        .is_none()
        .then(|| Shortcut::new(modifiers, key))
}

/// Parses a shortcut of this application, where `Mod` is Cmd on macOS and Ctrl elsewhere:
/// "Mod+Shift+C".
pub fn parse(shortcut: &str) -> Option<Shortcut> {
    let modifier = match Platform::current() {
        Platform::MacOs => "Meta",
        _ => "Ctrl",
    };
    let shortcut = shortcut.replace("Mod", modifier).parse().ok();
    debug_assert!(shortcut.is_some(), "not a shortcut");
    shortcut
}

/// The same written form for a GPUI key binding: "Mod+Shift+C" is `ctrl-shift-c`, or `cmd-shift-c`
/// on macOS.
pub fn to_gpui(shortcut: &str) -> String {
    let modifier = match Platform::current() {
        Platform::MacOs => "cmd",
        _ => "ctrl",
    };
    (shortcut.replace("Mod", modifier).to_lowercase()).replace('+', "-")
}

/// Why a shortcut cannot be used from every application, with the keys named as on the keyboards of
/// `platform`.
pub fn why_not_global(error: InvalidGlobalShortcut, platform: Platform) -> String {
    let name = |shortcut: Shortcut| shortcut.display_for(platform);
    let add = || {
        let [ctrl, alt, meta] = [Modifiers::CTRL, Modifiers::ALT, Modifiers::META]
            .map(|modifier| modifier.display_for(platform));
        format!("add {ctrl}, {alt} or {meta}")
    };
    match error {
        InvalidGlobalShortcut::Typing(keys) => {
            format!("{} is used for typing; {}.", name(keys), add())
        }
        InvalidGlobalShortcut::Navigation(keys) => {
            format!("{} is needed by every window; {}.", name(keys), add())
        }
        InvalidGlobalShortcut::Click(keys) => {
            format!("{} is needed for clicking; {}.", name(keys), add())
        }
        InvalidGlobalShortcut::ModifierOnly(keys) => {
            format!("{} is only a modifier; add another key.", name(keys))
        }
        InvalidGlobalShortcut::Reserved(keys) => {
            format!("{} is reserved by the system.", name(keys))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shortcut(keystroke: &'static str) -> Option<String> {
        shortcut_of(&Keystroke::parse(keystroke).unwrap()).map(|shortcut| shortcut.to_string())
    }

    #[test]
    fn reads_keystrokes() {
        for (keystroke, expected) in [
            ("ctrl-k", "Ctrl+K"),
            ("ctrl-alt-space", "Ctrl+Alt+Space"),
            ("shift-f5", "Shift+F5"),
            ("ctrl-pageup", "Ctrl+PageUp"),
            ("ctrl-[", "Ctrl+BracketLeft"),
            ("ctrl-!", "Ctrl+Shift+Digit1"),
            ("ctrl-1", "Ctrl+Digit1"),
            ("escape", "Escape"),
        ] {
            let expected = expected.parse::<Shortcut>().unwrap().to_string();
            assert_eq!(shortcut(keystroke), Some(expected), "{keystroke}");
        }
    }

    #[test]
    fn a_modifier_alone_is_no_shortcut() {
        assert_eq!(shortcut("shift"), None);
        assert_eq!(shortcut("ctrl-ß"), None);
    }

    #[test]
    fn refusals_name_the_keys_of_the_keyboard() {
        let a = "A".parse::<Shortcut>().unwrap();
        let error = a.is_valid_global().unwrap_err();
        for (platform, expected) in [
            (
                Platform::Linux,
                "A is used for typing; add Ctrl, Alt or Super.",
            ),
            (
                Platform::Windows,
                "A is used for typing; add Ctrl, Alt or Win.",
            ),
        ] {
            assert_eq!(why_not_global(error, platform), expected);
        }
    }

    #[test]
    fn mod_is_the_main_modifier() {
        assert!(parse("Mod+Shift+C").is_some());
    }
}
