//! What the keys of the user's keyboard type.
//!
//! A [`Key`] is a position, but the portal knows keys by what they type: on a French keyboard the
//! key right of Tab has to be registered as "a". The X11 server knows the layout, under Wayland
//! as well. Without one, the app may know [another way](crate::HotkeyConfig::key_map). Failing that, the
//! keys are taken to be those of a US keyboard with the usual key map of Linux. That map has no F13: a
//! shortcut with that name is on a key that no keyboard has.

use crate::types::KeyMapReader;
use deck_core::keys::Key;
use deck_core::shortcut::Shortcut;
use std::collections::BTreeMap;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::ConnectionExt as _;
use xkeysym::Keysym;

/// What the numpad does without Num Lock.
const NUMPAD: [(Key, Key); 10] = [
    (Key::Insert, Key::Numpad0),
    (Key::End, Key::Numpad1),
    (Key::Down, Key::Numpad2),
    (Key::PageDown, Key::Numpad3),
    (Key::Left, Key::Numpad4),
    (Key::Right, Key::Numpad6),
    (Key::Home, Key::Numpad7),
    (Key::Up, Key::Numpad8),
    (Key::PageUp, Key::Numpad9),
    (Key::Delete, Key::NumpadDecimal),
];

#[derive(Debug, Clone, Default)]
pub(super) struct Layout {
    /// The keysyms of the keys that differ between layouts. Empty for a US keyboard.
    differing: BTreeMap<Key, u32>,
    /// Those of all keys that have one.
    all: BTreeMap<Key, u32>,
}

impl Layout {
    /// Reads the first layout the user has set up, which the desktops use for shortcuts.
    /// `other` tells it where there is no X server.
    pub fn read(other: Option<KeyMapReader>) -> Self {
        Self::from_x11().unwrap_or_else(|error| {
            log::info!("no keyboard layout from X11: {error}");
            Self::without_x11(other)
        })
    }

    fn without_x11(other: Option<KeyMapReader>) -> Self {
        let found = other.and_then(|read| read()).filter(|it| !it.is_empty());
        found.map_or_else(
            || {
                log::info!("taking the usual keyboard layout");
                Self::usual()
            },
            Self::new,
        )
    }

    /// The one of most keyboards, with US letters.
    fn usual() -> Self {
        Self::new(Key::all().map(|key| (key.to_evdev(), key.to_linux_keysym())))
    }

    fn from_x11() -> Result<Self, Box<dyn std::error::Error>> {
        let (connection, _) = x11rb::connect(None)?;
        let (min, max) = {
            let setup = connection.setup();
            (setup.min_keycode, setup.max_keycode)
        };
        let count = max.saturating_sub(min).saturating_add(1);
        let mapping = connection.get_keyboard_mapping(min, count)?.reply()?;
        let per_key = usize::from(mapping.keysyms_per_keycode).max(1);
        let first = mapping.keysyms.chunks(per_key).filter_map(<[u32]>::first);
        // X11 counts evdev codes from 8.
        let codes = (u16::from(min)..).map(|code| code.saturating_sub(8));
        Ok(Self::new(codes.zip(first.copied())))
    }

    /// From evdev codes and keysyms.
    fn new(keys: impl IntoIterator<Item = (u16, u32)>) -> Self {
        let has_one = |(code, keysym): (u16, u32)| {
            let key = Key::from_evdev(code)?;
            (keysym != xkeysym::NO_SYMBOL.raw()).then_some((key, keysym))
        };
        let all: BTreeMap<Key, u32> = keys.into_iter().filter_map(has_one).collect();
        let differs = |(&key, &keysym): (&Key, &u32)| {
            // Letters of other scripts are left out: the desktops match those keys by their US
            // name, as they do for every program's own shortcuts.
            let is_known = if types_a_sign(key) {
                is_latin(keysym)
            } else {
                // Most Linux layouts make other keys of these: F13 is XF86Tools.
                is_extra_function_key(key) && Keysym::new(keysym).name().is_some()
            };
            (is_known && keysym != key.to_keysym()).then_some((key, keysym))
        };
        Self {
            differing: all.iter().filter_map(differs).collect(),
            all,
        }
    }

    /// Every shortcut that a desktop cannot tell from this one, itself first. Desktops go by what a key
    /// types: on most layouts F20 and the microphone key are both XF86AudioMicMute. For KDE, the numpad
    /// types the same as the other keys, with Num Lock and without. It does no harm that not every
    /// desktop takes all of these for one: this is about keys that the deck presses.
    pub fn alike(&self, shortcut: Shortcut, with_numpad: bool) -> Vec<Shortcut> {
        let Some(own) = shortcut.key().filter(|key| key.as_modifier().is_none()) else {
            return vec![shortcut];
        };
        let types = |key: Key| {
            let keysym = self.keysym_of(key);
            // As far as the numpad types characters, its keysyms are in the order of ASCII.
            let sign = match key.to_keysym() {
                keysym @ (0xffaa..=0xffb9 | 0xffbd) => keysym - 0xff80,
                _ => keysym,
            };
            let without_lock = NUMPAD.iter().find(|(_, numpad)| *numpad == key);
            let without_lock = without_lock.map_or(keysym, |(other, _)| self.keysym_of(*other));
            match with_numpad {
                true => [keysym, sign, without_lock],
                false => [keysym; 3],
            }
        };
        let ours = types(own);
        let is_alike = |key: &Key| {
            *key != own
                && (types(*key).iter())
                    .any(|it| *it != xkeysym::NO_SYMBOL.raw() && ours.contains(it))
        };
        let others = Key::all().filter(is_alike);
        std::iter::once(own)
            .chain(others)
            .map(|key| Shortcut::new(shortcut.modifiers, key))
            .collect()
    }

    /// Whether the layout makes another key of this function key, which the desktops have a word for in
    /// the user's language.
    pub fn is_renamed(&self, key: Key) -> bool {
        is_extra_function_key(key) && self.differing.contains_key(&key)
    }

    /// That word, as X11 has it: "Tools" for F13.
    pub fn word_for(&self, key: Key) -> Option<String> {
        let keysym = self.differing.get(&key).filter(|_| self.is_renamed(key))?;
        let name = name_of(*keysym)?;
        Some(name.strip_prefix("XF86").unwrap_or(&name).to_owned())
    }

    fn keysym_of(&self, key: Key) -> u32 {
        (self.all.get(&key).copied()).unwrap_or_else(|| key.to_keysym())
    }

    /// A shortcut as the portal wants it. `None` for mouse buttons.
    pub fn to_portal(&self, shortcut: Shortcut) -> Option<String> {
        let us = shortcut.to_portal_accelerator()?;
        let name = (shortcut.key())
            .and_then(|key| self.differing.get(&key))
            .and_then(|&keysym| name_of(keysym));
        let Some(name) = name else {
            return Some(us);
        };
        let modifiers = us.rfind('+').map_or("", |plus| &us[..=plus]);
        Some(format!("{modifiers}{name}"))
    }

    /// Understands the desktop's wording of a shortcut, as far as it is like ours.
    pub fn parse(&self, text: &str) -> Option<Shortcut> {
        let text = text.trim();
        let last = text.chars().next_back()?;
        let before = &text[..text.len() - last.len_utf8()];
        if before.is_empty() || before.trim_end().ends_with('+') {
            // A single sign. In which position it is depends on the layout.
            let sign = last.to_lowercase().next().unwrap_or(last);
            if let Some(key) = self.key_typing(u32::from(sign)) {
                let mut shortcut: Shortcut = format!("{before}F1").parse().ok()?;
                shortcut.trigger = key.into();
                return Some(shortcut);
            }
        }
        text.parse().ok()
    }

    /// The keys with this name in the keymap, such as "eacute" or "XF86Tools". In any case, as
    /// Hyprland takes them.
    pub fn keys_named(&self, name: &str) -> Vec<Key> {
        let named = |key: &Key| {
            let differing = self.differing.get(key).copied();
            let keysym = differing.unwrap_or_else(|| key.to_keysym());
            name_of(keysym).is_some_and(|known| known.eq_ignore_ascii_case(name))
        };
        Key::all().filter(named).collect()
    }

    fn key_typing(&self, keysym: u32) -> Option<Key> {
        let differing = self.differing.iter().find(|(_, typed)| **typed == keysym);
        differing.map(|(key, _)| *key).or_else(|| {
            Key::all().find(|key| {
                types_a_sign(*key) && key.to_keysym() == keysym && !self.differing.contains_key(key)
            })
        })
    }
}

/// What X11 calls a keysym.
fn name_of(keysym: u32) -> Option<String> {
    // The crate names them like the C macros: XK_eacute, XF86XK_Tools.
    let name = Keysym::new(keysym).name()?;
    Some(match name.strip_prefix("XF86XK_") {
        Some(name) => format!("XF86{name}"),
        None => name.trim_start_matches("XK_").to_owned(),
    })
}

/// Letters, digits and punctuation; not the numpad and not Space.
fn types_a_sign(key: Key) -> bool {
    matches!(key.to_keysym(), 0x21..=0xff)
}

/// F13 to F24.
fn is_extra_function_key(key: Key) -> bool {
    matches!(key.to_keysym(), 0xffca..=0xffd5)
}

/// Latin-1 keysyms are the characters themselves.
fn is_latin(keysym: u32) -> bool {
    matches!(keysym, 0x21..=0x7e | 0xa1..=0xff)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(text: &str) -> Shortcut {
        text.parse().unwrap()
    }

    #[test]
    fn a_us_keyboard_needs_no_changes() {
        let us = Layout::new([(16, u32::from(b'q')), (30, u32::from(b'a'))]);
        assert!(us.differing.is_empty());
        assert_eq!(us.to_portal(keys("Ctrl+Q")).as_deref(), Some("CTRL+q"));
        assert_eq!(us.to_portal(keys("Mouse4")), None);
        for text in ["Ctrl+Alt+Shift+F9", "Meta+K", "Ctrl++", "PgUp", "Meta+,"] {
            assert_eq!(us.parse(text), text.parse().ok(), "{text}");
        }
        assert_eq!(us.parse(""), None);
        assert_eq!(us.parse("Press <Control>k"), None);
    }

    #[test]
    fn keys_are_named_by_what_they_type() {
        // AZERTY: Q and A trade places, and the digits need Shift.
        let azerty = [(16, 'a'), (30, 'q'), (2, '&'), (3, 'é'), (59, 'x')];
        let azerty = Layout::new(azerty.map(|(code, sign)| (code, u32::from(sign))));
        let portal = |text| azerty.to_portal(keys(text)).unwrap();
        assert_eq!(portal("Ctrl+Q"), "CTRL+a");
        assert_eq!(portal("Ctrl+Shift+1"), "CTRL+SHIFT+ampersand");
        assert_eq!(portal("Meta+2"), "LOGO+eacute");
        assert_eq!(portal("Alt+F1"), "ALT+F1");
        assert_eq!(azerty.parse("Ctrl+A"), Some(keys("Ctrl+Q")));
        assert_eq!(azerty.parse("Meta+É"), Some(keys("Meta+2")));
        assert_eq!(azerty.parse("Ctrl+S"), Some(keys("Ctrl+S")));
    }

    #[test]
    fn extra_function_keys_are_what_the_layout_makes_of_them() {
        // XF86Tools, as in most layouts; an unknown code; F24 left as it is.
        let layout = Layout::new([(183, 0x1008_ff81), (184, 0), (194, 0xffd5)]);
        let portal = |text| layout.to_portal(keys(text)).unwrap();
        assert_eq!(portal("Ctrl+F13"), "CTRL+XF86Tools");
        assert_eq!(portal("F14"), "F14");
        assert_eq!(portal("F24"), "F24");
        assert_eq!(layout.keys_named("xf86tools"), [Key::F13]);
        assert_eq!(layout.keys_named("F24"), [Key::F24]);
        assert_eq!(layout.keys_named("Prior"), [Key::PageUp]);
        assert_eq!(layout.keys_named("nothing"), []);
        assert!(layout.is_renamed(Key::F13) && !layout.is_renamed(Key::F14));
    }

    #[test]
    fn without_an_x_server_the_names_are_those_of_the_usual_key_map() {
        let usual = Layout::usual();
        let portal = |text| usual.to_portal(keys(text)).unwrap();
        for (keys, expected) in [
            ("F12", "F12"),
            ("F13", "XF86Tools"),
            ("Ctrl+F15", "CTRL+XF86Launch6"),
            ("F18", "XF86Launch9"),
            ("F19", "F19"),
            ("F20", "XF86AudioMicMute"),
            ("F21", "XF86TouchpadToggle"),
            ("F22", "XF86TouchpadOn"),
            ("F23", "XF86TouchpadOff"),
            ("F24", "F24"),
            ("Ctrl+Q", "CTRL+q"),
        ] {
            assert_eq!(portal(keys), expected);
        }
        assert_eq!(usual.word_for(Key::F15).as_deref(), Some("Launch6"));
        assert_eq!(usual.word_for(Key::F19), None);
    }

    /// With the option "Use F13-F24 as usual function keys", F13 is F13.
    #[test]
    fn without_an_x_server_the_key_map_of_the_session_counts() {
        let trigger = |read| Layout::without_x11(read).to_portal(keys("F13")).unwrap();
        assert_eq!(trigger(Some(|| Some(vec![(183, 0xffca)]))), "F13");
        assert_eq!(
            trigger(Some(|| Some(vec![(183, 0x1008_ff81)]))),
            "XF86Tools"
        );
        // Nothing found.
        assert_eq!(trigger(Some(|| None)), "XF86Tools");
        assert_eq!(trigger(Some(|| Some(Vec::new()))), "XF86Tools");
        assert_eq!(trigger(None), "XF86Tools");
    }

    #[test]
    fn keys_that_type_the_same_are_one_for_the_desktop() {
        // F20 is XF86AudioMicMute, as in most layouts.
        let layout = Layout::new([(190, 0x1008_ffb2), (2, u32::from(b'1')), (79, 0xff9c)]);
        let alike = |text, with_numpad| {
            let all = layout.alike(keys(text), with_numpad).into_iter();
            all.map(|it| it.to_string()).collect::<Vec<_>>()
        };
        assert_eq!(alike("F20", false), ["F20", "MicMute"]);
        assert_eq!(alike("Ctrl+MicMute", true), ["Ctrl+MicMute", "Ctrl+F20"]);
        assert_eq!(alike("F13", true), ["F13"]);
        assert_eq!(alike("Mouse4", true), ["Mouse4"]);
        assert_eq!(alike("Ctrl+1", false), ["Ctrl+1"]);
        assert_eq!(alike("Ctrl+1", true), ["Ctrl+1", "Ctrl+Numpad1"]);
        // With Num Lock and without.
        assert_eq!(
            alike("Ctrl+Numpad1", true),
            ["Ctrl+Numpad1", "Ctrl+1", "Ctrl+End"]
        );
        assert_eq!(alike("Meta+-", true), ["Meta+Minus", "Meta+NumpadSubtract"]);
        assert_eq!(
            layout.keys_named("XF86AudioMicMute"),
            [Key::F20, Key::MicMute]
        );
    }

    #[test]
    fn letters_of_other_scripts_keep_their_us_name() {
        // Cyrillic_shorti, on a Russian layout.
        let russian = Layout::new([(16, 0x6ca)]);
        assert_eq!(russian.to_portal(keys("Ctrl+Q")).as_deref(), Some("CTRL+q"));
    }

    #[test]
    #[ignore = "needs an X server"]
    fn reads_the_layout_of_the_session() {
        let layout = Layout::from_x11().unwrap();
        println!("differs from US: {layout:?}");
        assert_eq!(layout.parse("Ctrl+F9"), Some(keys("Ctrl+F9")));
    }
}
