//! What the keys of the user's keyboard type.
//!
//! A [`Key`] is a position, but the portal knows keys by what they type: on a French keyboard the
//! key right of Tab has to be registered as "a". The X11 server knows the layout, under Wayland
//! as well. Without one, the keys are taken to be those of a US keyboard.

use deck_core::keys::Key;
use deck_core::shortcut::Shortcut;
use std::collections::BTreeMap;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::ConnectionExt as _;
use xkeysym::Keysym;

/// The keysyms of the keys that differ between layouts. Empty for a US keyboard.
#[derive(Debug, Clone, Default)]
pub(super) struct Layout(BTreeMap<Key, u32>);

impl Layout {
    /// Reads the first layout the user has set up, which the desktops use for shortcuts.
    pub fn read() -> Self {
        Self::from_x11().unwrap_or_else(|error| {
            log::debug!("no keyboard layout from X11, using US names: {error}");
            Self::default()
        })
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
        let differs = |(code, keysym): (u16, u32)| {
            let key = Key::from_evdev(code)?;
            // Letters of other scripts are left out: the desktops match those keys by their US
            // name, as they do for every program's own shortcuts.
            let is_known = if types_a_sign(key) {
                is_latin(keysym)
            } else {
                // Most Linux layouts make other keys of these: F13 is XF86Tools.
                is_extra_function_key(key)
                    && keysym != xkeysym::NO_SYMBOL.raw()
                    && Keysym::new(keysym).name().is_some()
            };
            (is_known && keysym != key.to_keysym()).then_some((key, keysym))
        };
        Self(keys.into_iter().filter_map(differs).collect())
    }

    /// A shortcut as the portal wants it. `None` for mouse buttons.
    pub fn to_portal(&self, shortcut: Shortcut) -> Option<String> {
        let us = shortcut.to_portal_accelerator()?;
        let name = (shortcut.key())
            .and_then(|key| self.0.get(&key))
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

    /// The key with this name in the keymap, such as "eacute" or "XF86Tools". In any case, as
    /// Hyprland takes them.
    pub fn key_named(&self, name: &str) -> Option<Key> {
        let named = |key: &Key| {
            let keysym = self.0.get(key).copied().unwrap_or_else(|| key.to_keysym());
            name_of(keysym).is_some_and(|known| known.eq_ignore_ascii_case(name))
        };
        Key::all().find(named)
    }

    fn key_typing(&self, keysym: u32) -> Option<Key> {
        let differing = self.0.iter().find(|(_, typed)| **typed == keysym);
        differing.map(|(key, _)| *key).or_else(|| {
            Key::all().find(|key| {
                types_a_sign(*key) && key.to_keysym() == keysym && !self.0.contains_key(key)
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
        assert!(us.0.is_empty());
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
        assert_eq!(layout.key_named("xf86tools"), Some(Key::F13));
        assert_eq!(layout.key_named("F24"), Some(Key::F24));
        assert_eq!(layout.key_named("Prior"), Some(Key::PageUp));
        assert_eq!(layout.key_named("nothing"), None);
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
