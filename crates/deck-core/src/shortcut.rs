//! Keyboard and mouse shortcuts.
//!
//! The canonical text, also the serde form, is the modifiers in the order Ctrl, Alt, Shift, Meta
//! and then the trigger: "Ctrl+Shift+F9", "Meta+Space", "Mouse4". It is the same on every OS; use
//! [`Shortcut::display_for`] or [`Shortcut::parts_for`] for what a person should see.

use crate::keys::{Key, Modifiers, MouseButton};
use crate::platform::Platform;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// What completes a shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Trigger {
    /// A key.
    Key(Key),
    /// A mouse button.
    Mouse(MouseButton),
}

impl From<Key> for Trigger {
    fn from(key: Key) -> Self {
        Self::Key(key)
    }
}

impl From<MouseButton> for Trigger {
    fn from(button: MouseButton) -> Self {
        Self::Mouse(button)
    }
}

impl fmt::Display for Trigger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Key(key) => key.fmt(f),
            Self::Mouse(button) => button.fmt(f),
        }
    }
}

/// Modifiers held while a key or mouse button is pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Shortcut {
    /// The modifiers that must be held.
    pub modifiers: Modifiers,
    /// The key or button that fires it.
    pub trigger: Trigger,
}

/// Text that is not a shortcut.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseShortcutError {
    /// Nothing but white space.
    #[error("the shortcut is empty")]
    Empty,
    /// Only modifiers, such as "Ctrl+Shift".
    #[error("{0:?} has modifiers but no key")]
    NoTrigger(String),
    /// Something before the last "+" is not a modifier.
    #[error("{0:?} is not a modifier; use Ctrl, Alt, Shift or Meta")]
    UnknownModifier(String),
    /// The last part is not a key or mouse button.
    #[error("{0:?} is not a known key or mouse button")]
    UnknownTrigger(String),
}

/// Why a shortcut must not be registered for the whole desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidGlobalShortcut {
    /// It would swallow ordinary typing.
    #[error("{0} is used for typing; add Ctrl, Alt or Meta")]
    Typing(Shortcut),
    /// It would swallow a key every window needs, such as Enter or the arrows.
    #[error("{0} is needed by every window; add Ctrl, Alt or Meta")]
    Navigation(Shortcut),
    /// It would swallow ordinary clicks.
    #[error("{0} is needed for clicking; add Ctrl, Alt or Meta")]
    Click(Shortcut),
    /// The trigger is itself a modifier.
    #[error("{0} is only a modifier; add another key")]
    ModifierOnly(Shortcut),
    /// The system never passes it on.
    #[error("{0} is reserved by the system")]
    Reserved(Shortcut),
}

/// The modifier a name stands for. "CmdOrCtrl" depends on the platform.
pub(crate) fn parse_modifier(name: &str, platform: Platform) -> Option<Modifiers> {
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "ctrl" | "control" | "ctl" | "⌃" => Modifiers::CTRL,
        "shift" | "⇧" => Modifiers::SHIFT,
        "alt" | "option" | "opt" | "⌥" => Modifiers::ALT,
        "meta" | "super" | "win" | "windows" | "cmd" | "command" | "logo" | "⌘" => {
            Modifiers::META
        }
        "cmdorctrl" | "commandorcontrol" | "mod" | "primary" => match platform {
            Platform::MacOs => Modifiers::META,
            Platform::Linux | Platform::Windows => Modifiers::CTRL,
        },
        _ => return None,
    })
}

impl Shortcut {
    /// A shortcut from its parts.
    pub fn new(modifiers: Modifiers, trigger: impl Into<Trigger>) -> Self {
        Self {
            modifiers,
            trigger: trigger.into(),
        }
    }

    /// The key, unless a mouse button triggers it.
    pub fn key(self) -> Option<Key> {
        match self.trigger {
            Trigger::Key(key) => Some(key),
            Trigger::Mouse(_) => None,
        }
    }

    /// The mouse button, unless a key triggers it.
    pub fn mouse(self) -> Option<MouseButton> {
        match self.trigger {
            Trigger::Key(_) => None,
            Trigger::Mouse(button) => Some(button),
        }
    }

    /// Parses like [`FromStr`], resolving "CmdOrCtrl" for `platform` instead of the current one.
    pub fn parse_for(text: &str, platform: Platform) -> Result<Self, ParseShortcutError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(ParseShortcutError::Empty);
        }
        // A final "+" is the key itself when it follows a separator: "+", "Ctrl++".
        let (modifiers, trigger) = match text.strip_suffix('+') {
            Some("") => ("", "+"),
            Some(rest) => match rest.trim_end().strip_suffix('+') {
                Some(modifiers) => (modifiers, "+"),
                None => return Err(ParseShortcutError::NoTrigger(text.to_owned())),
            },
            None => text.rsplit_once('+').unwrap_or(("", text)),
        };
        let mut set = Modifiers::NONE;
        if !modifiers.trim().is_empty() {
            for name in modifiers.split('+') {
                set |= parse_modifier(name, platform)
                    .ok_or_else(|| ParseShortcutError::UnknownModifier(name.trim().to_owned()))?;
            }
        } else if text.trim_start().starts_with('+') && text != "+" {
            return Err(ParseShortcutError::UnknownModifier(String::new()));
        }
        // "Ctrl" alone is an unfinished shortcut, while "ControlLeft" names a key.
        if parse_modifier(trigger, platform).is_some() {
            return Err(ParseShortcutError::NoTrigger(text.to_owned()));
        }
        let trigger = match (trigger.parse::<Key>(), trigger.parse::<MouseButton>()) {
            (Ok(key), _) => Trigger::Key(key),
            (_, Ok(button)) => Trigger::Mouse(button),
            _ => {
                return Err(ParseShortcutError::UnknownTrigger(
                    trigger.trim().to_owned(),
                ));
            }
        };
        Ok(Self::new(set, trigger))
    }

    /// The text to show on `platform`: "⌃⇧F9" on macOS, "Win+Space" on Windows, "Super+Space" on
    /// Linux.
    pub fn display_for(self, platform: Platform) -> String {
        let separator = match platform {
            Platform::MacOs => "",
            Platform::Linux | Platform::Windows => "+",
        };
        self.parts_for(platform).join(separator)
    }

    /// The keycaps to draw on `platform`, in the order that platform writes them.
    pub fn parts_for(self, platform: Platform) -> Vec<String> {
        const CTRL: Modifiers = Modifiers::CTRL;
        const ALT: Modifiers = Modifiers::ALT;
        const SHIFT: Modifiers = Modifiers::SHIFT;
        const META: Modifiers = Modifiers::META;
        let names = match platform {
            Platform::MacOs => [(CTRL, "⌃"), (ALT, "⌥"), (SHIFT, "⇧"), (META, "⌘")],
            Platform::Windows => [
                (META, "Win"),
                (CTRL, "Ctrl"),
                (ALT, "Alt"),
                (SHIFT, "Shift"),
            ],
            Platform::Linux => [
                (META, "Super"),
                (CTRL, "Ctrl"),
                (ALT, "Alt"),
                (SHIFT, "Shift"),
            ],
        };
        names
            .into_iter()
            .filter(|(modifier, _)| self.modifiers.contains(*modifier))
            .map(|(_, name)| name.to_owned())
            .chain([match self.trigger {
                Trigger::Key(key) => key_label(key, platform).to_owned(),
                Trigger::Mouse(button) => button.label(),
            }])
            .collect()
    }

    /// The form the XDG GlobalShortcuts portal wants as a preferred trigger, such as
    /// "CTRL+SHIFT+a" or "LOGO+space". `None` for mouse buttons, which the format cannot express.
    ///
    /// The order is the one in the shortcuts specification's examples.
    pub fn to_portal_accelerator(self) -> Option<String> {
        let key = self.key()?;
        let mut text = String::new();
        for (modifier, name) in [
            (Modifiers::CTRL, "CTRL+"),
            (Modifiers::ALT, "ALT+"),
            (Modifiers::SHIFT, "SHIFT+"),
            (Modifiers::META, "LOGO+"),
        ] {
            if self.modifiers.contains(modifier) {
                text.push_str(name);
            }
        }
        text.push_str(key.portal_name());
        Some(text)
    }

    /// Reads the portal form. The NUM modifier is ignored.
    pub fn from_portal_accelerator(text: &str) -> Option<Self> {
        let mut parts = text.rsplit('+');
        let key = parts.next()?;
        let mut set = Modifiers::NONE;
        for name in parts {
            set |= match name {
                "CTRL" => Modifiers::CTRL,
                "ALT" => Modifiers::ALT,
                "SHIFT" => Modifiers::SHIFT,
                "LOGO" => Modifiers::META,
                "NUM" => Modifiers::NONE,
                _ => return None,
            };
        }
        Key::from_portal_name(key).map(|key| Self::new(set, key))
    }

    /// Whether the shortcut can be claimed for the whole desktop without breaking other programs,
    /// and why not.
    ///
    /// Function, media, launch and lock-style keys and the extra mouse buttons work alone;
    /// everything else needs Ctrl, Alt or Meta, because Shift alone still types or selects.
    pub fn is_valid_global(self) -> Result<(), InvalidGlobalShortcut> {
        use InvalidGlobalShortcut::*;
        let shift_at_most = Modifiers::SHIFT.contains(self.modifiers);
        match self.trigger {
            Trigger::Key(key) if key.as_modifier().is_some() => Err(ModifierOnly(self)),
            Trigger::Key(Key::Delete)
                if self.modifiers.contains(Modifiers::CTRL | Modifiers::ALT) =>
            {
                Err(Reserved(self))
            }
            Trigger::Key(key) if shift_at_most && key.is_typing() => Err(Typing(self)),
            Trigger::Key(
                Key::Up
                | Key::Down
                | Key::Left
                | Key::Right
                | Key::Home
                | Key::End
                | Key::PageUp
                | Key::PageDown
                | Key::Insert
                | Key::Delete
                | Key::Backspace
                | Key::Enter
                | Key::NumpadEnter
                | Key::Tab
                | Key::Escape
                | Key::CapsLock
                | Key::NumLock
                | Key::Menu
                | Key::Lang1
                | Key::Lang2,
            ) if shift_at_most => Err(Navigation(self)),
            Trigger::Mouse(MouseButton::Left | MouseButton::Right | MouseButton::Middle)
                if shift_at_most =>
            {
                Err(Click(self))
            }
            _ => Ok(()),
        }
    }
}

fn key_label(key: Key, platform: Platform) -> &'static str {
    match (platform, key) {
        (Platform::MacOs, Key::Enter) => "↩",
        (Platform::MacOs, Key::NumpadEnter) => "⌤",
        (Platform::MacOs, Key::Backspace) => "⌫",
        (Platform::MacOs, Key::Delete) => "⌦",
        (Platform::MacOs, Key::Escape) => "⎋",
        (Platform::MacOs, Key::Tab) => "⇥",
        (Platform::MacOs, Key::CapsLock) => "⇪",
        (Platform::MacOs, Key::Home) => "↖",
        (Platform::MacOs, Key::End) => "↘",
        (Platform::MacOs, Key::PageUp) => "⇞",
        (Platform::MacOs, Key::PageDown) => "⇟",
        (Platform::MacOs, Key::NumLock) => "⌧",
        (Platform::MacOs, Key::AltLeft) => "Left Option",
        (Platform::MacOs, Key::AltRight) => "Right Option",
        (Platform::MacOs, Key::MetaLeft) => "Left Command",
        (Platform::MacOs, Key::MetaRight) => "Right Command",
        (Platform::Windows, Key::MetaLeft) => "Left Win",
        (Platform::Windows, Key::MetaRight) => "Right Win",
        (Platform::Linux, Key::MetaLeft) => "Left Super",
        (Platform::Linux, Key::MetaRight) => "Right Super",
        _ => key.label(),
    }
}

impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.modifiers.is_empty() {
            write!(f, "{}+", self.modifiers)?;
        }
        self.trigger.fmt(f)
    }
}

impl FromStr for Shortcut {
    type Err = ParseShortcutError;

    /// Any case, any modifier order, and the aliases Control, Option, Win, Super, Cmd, Command and
    /// CmdOrCtrl (Command on macOS, Control elsewhere).
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse_for(text, Platform::current())
    }
}

impl From<Shortcut> for String {
    fn from(shortcut: Shortcut) -> Self {
        shortcut.to_string()
    }
}

impl TryFrom<String> for Shortcut {
    type Error = ParseShortcutError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

/// Serde for `Option<Shortcut>` that writes "" for `None`.
///
/// TOML has no null, so without this a shortcut the user cleared would come back as the default.
/// Use `#[serde(with = "deck_core::shortcut::optional")]` on settings fields.
pub mod optional {
    use super::Shortcut;
    use serde::{Deserialize as _, Deserializer, Serialize as _, Serializer, de::Error as _};

    /// Writes the canonical text, or "".
    pub fn serialize<S: Serializer>(
        shortcut: &Option<Shortcut>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        shortcut
            .map(String::from)
            .unwrap_or_default()
            .serialize(serializer)
    }

    /// Reads a shortcut, or `None` from "" and null.
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Shortcut>, D::Error> {
        match Option::<String>::deserialize(deserializer)? {
            Some(text) if !text.trim().is_empty() => {
                text.parse().map(Some).map_err(D::Error::custom)
            }
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL: Modifiers = Modifiers::CTRL;
    const ALT: Modifiers = Modifiers::ALT;
    const SHIFT: Modifiers = Modifiers::SHIFT;
    const META: Modifiers = Modifiers::META;

    fn parse(text: &str) -> Shortcut {
        text.parse().unwrap_or_else(|e| panic!("{text:?}: {e}"))
    }

    #[test]
    fn parses_names_aliases_and_any_order() {
        for (text, modifiers, trigger) in [
            ("Ctrl+Shift+F9", CTRL | SHIFT, Key::F9.into()),
            ("Cmd+Space", META, Key::Space.into()),
            ("Super+K", META, Key::K.into()),
            ("Mouse4", Modifiers::NONE, MouseButton::Back.into()),
            (
                "shift+control+mouse 7",
                CTRL | SHIFT,
                MouseButton::Other(7).into(),
            ),
            (
                " win + option + pgup ",
                META | ALT,
                Trigger::Key(Key::PageUp),
            ),
            ("Ctrl+Ctrl+a", CTRL, Key::A.into()),
            ("Ctrl++", CTRL, Key::Equal.into()),
            ("Ctrl + +", CTRL, Key::Equal.into()),
            ("+", Modifiers::NONE, Key::Equal.into()),
            ("Ctrl+-", CTRL, Key::Minus.into()),
            ("ControlRight", Modifiers::NONE, Key::ControlRight.into()),
        ] {
            assert_eq!(parse(text), Shortcut::new(modifiers, trigger), "{text:?}");
        }
    }

    #[test]
    fn cmd_or_ctrl_follows_the_platform() {
        let parse = |p| Shortcut::parse_for("CmdOrCtrl+C", p).unwrap().modifiers;
        assert_eq!(parse(Platform::MacOs), META);
        assert_eq!(parse(Platform::Windows), CTRL);
        assert_eq!(parse(Platform::Linux), CTRL);
    }

    #[test]
    fn parse_errors_say_what_is_wrong() {
        use ParseShortcutError::*;
        for (text, error) in [
            ("", Empty),
            ("  ", Empty),
            ("Ctrl", NoTrigger("Ctrl".into())),
            ("Ctrl+Shift", NoTrigger("Ctrl+Shift".into())),
            ("Ctrl+", NoTrigger("Ctrl+".into())),
            ("A+B", UnknownModifier("A".into())),
            ("+A", UnknownModifier("".into())),
            ("Ctrl++A", UnknownModifier("".into())),
            ("Ctrl+Foo", UnknownTrigger("Foo".into())),
            ("Mouse0", UnknownTrigger("Mouse0".into())),
        ] {
            assert_eq!(text.parse::<Shortcut>(), Err(error), "{text:?}");
        }
    }

    #[test]
    fn canonical_text_round_trips_for_every_trigger() {
        let mouse = (1..=16)
            .filter_map(MouseButton::from_number)
            .map(Trigger::from);
        for trigger in Key::all().map(Trigger::from).chain(mouse) {
            for modifiers in [Modifiers::NONE, CTRL | ALT | SHIFT | META] {
                let shortcut = Shortcut::new(modifiers, trigger);
                assert_eq!(parse(&shortcut.to_string()), shortcut);
                let json = serde_json::to_string(&shortcut).unwrap();
                assert_eq!(serde_json::from_str::<Shortcut>(&json).unwrap(), shortcut);
            }
        }
        assert_eq!(
            parse("super+shift+alt+ctrl+k").to_string(),
            "Ctrl+Alt+Shift+Meta+K"
        );
    }

    #[test]
    fn display_follows_the_platform() {
        let shortcut = parse("Ctrl+Shift+Meta+Enter");
        assert_eq!(shortcut.display_for(Platform::MacOs), "⌃⇧⌘↩");
        assert_eq!(
            shortcut.display_for(Platform::Windows),
            "Win+Ctrl+Shift+Enter"
        );
        assert_eq!(
            shortcut.display_for(Platform::Linux),
            "Super+Ctrl+Shift+Enter"
        );
        assert_eq!(
            parse("Ctrl+NumpadAdd").parts_for(Platform::Linux),
            ["Ctrl", "Num +"]
        );
        assert_eq!(parse("Mouse4").parts_for(Platform::MacOs), ["Mouse 4"]);
    }

    #[test]
    fn portal_form_matches_the_specification() {
        for (text, portal) in [
            ("A", "a"),
            ("Ctrl+Shift+A", "CTRL+SHIFT+a"),
            ("Ctrl+Alt+Enter", "CTRL+ALT+Return"),
            ("Super+Space", "LOGO+space"),
            ("MediaPlayPause", "XF86AudioPlay"),
            ("Alt+[", "ALT+bracketleft"),
        ] {
            let shortcut = parse(text);
            assert_eq!(shortcut.to_portal_accelerator().as_deref(), Some(portal));
            assert_eq!(Shortcut::from_portal_accelerator(portal), Some(shortcut));
        }
        assert_eq!(parse("Ctrl+Mouse4").to_portal_accelerator(), None);
        let with_num = Shortcut::from_portal_accelerator("NUM+CTRL+a");
        assert_eq!(with_num, Some(parse("Ctrl+A")));
        for bad in ["", "CTRL+", "Ctrl+a", "+a", "CTRL+nope"] {
            assert_eq!(Shortcut::from_portal_accelerator(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn global_validity_has_a_reason() {
        use InvalidGlobalShortcut::*;
        for ok in [
            "F1",
            "Shift+F5",
            "MediaPlayPause",
            "PrintScreen",
            "Pause",
            "Mouse4",
            "Mouse9",
            "Ctrl+A",
            "Alt+Space",
            "Meta+Left",
            "Ctrl+MouseLeft",
            "Ctrl+Delete",
        ] {
            assert_eq!(parse(ok).is_valid_global(), Ok(()), "{ok}");
        }
        let reason = |text| parse(text).is_valid_global().unwrap_err();
        assert!(matches!(reason("A"), Typing(_)));
        assert!(matches!(reason("Shift+1"), Typing(_)));
        assert!(matches!(reason("Numpad5"), Typing(_)));
        assert!(matches!(reason("Enter"), Navigation(_)));
        assert!(matches!(reason("Shift+Left"), Navigation(_)));
        assert!(matches!(reason("MouseLeft"), Click(_)));
        assert!(matches!(reason("Ctrl+ShiftLeft"), ModifierOnly(_)));
        assert!(matches!(reason("Ctrl+Alt+Delete"), Reserved(_)));
        assert_eq!(
            reason("a").to_string(),
            "A is used for typing; add Ctrl, Alt or Meta"
        );
    }

    #[test]
    fn a_cleared_shortcut_survives_toml() {
        #[derive(Serialize, Deserialize, PartialEq, Debug)]
        #[serde(default)]
        struct Config {
            #[serde(with = "optional")]
            toggle: Option<Shortcut>,
        }
        impl Default for Config {
            fn default() -> Self {
                Self {
                    toggle: Some(Shortcut::new(Modifiers::ALT, Key::Space)),
                }
            }
        }
        for config in [Config { toggle: None }, Config::default()] {
            let text = toml::to_string(&config).unwrap();
            assert_eq!(toml::from_str::<Config>(&text).unwrap(), config);
        }
        assert_eq!(toml::from_str::<Config>("").unwrap(), Config::default());
        assert!(toml::from_str::<Config>("toggle = 'Ctrl+'").is_err());
    }
}
