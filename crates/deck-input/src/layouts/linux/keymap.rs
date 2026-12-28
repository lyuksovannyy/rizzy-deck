//! Layouts out of an XKB keymap.

use super::super::dead::mark_of_keysym;
use crate::error::{InputError, Result};
use deck_core::keys::Key;
use deck_layout::{Kind, Layout, LayoutId, Level, Out, Table, XkbLayout};
use xkbcommon::xkb;

const SERVICE: &str = "the keymap";

/// The most layouts that one keymap holds.
pub(super) const MAX_GROUPS: usize = 4;

/// What XKB makes a keymap from. The layouts and variants of one keymap are separated by commas.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Names {
    pub rules: String,
    pub model: String,
    pub layouts: Vec<String>,
    /// One for each layout; it can be empty.
    pub variants: Vec<String>,
    pub options: String,
}

/// The number that keymaps have for a key.
pub(super) fn keycode(key: Key) -> xkb::Keycode {
    xkb::Keycode::new(u32::from(key.to_evdev()) + 8)
}

fn context() -> xkb::Context {
    let mut context = xkb::Context::new(xkb::CONTEXT_NO_ENVIRONMENT_NAMES);
    // It writes to the standard error output otherwise.
    context.set_log_level(xkb::LogLevel::Critical);
    context
}

/// Reads the keymap of a compositor.
pub(super) fn parse(text: String) -> Result<xkb::Keymap> {
    let (format, flags) = (xkb::KEYMAP_FORMAT_TEXT_V1, xkb::KEYMAP_COMPILE_NO_FLAGS);
    xkb::Keymap::new_from_string(&context(), text, format, flags)
        .ok_or_else(|| InputError::service(SERVICE, "it cannot be read"))
}

/// Makes a keymap as the desktop does.
pub(super) fn compile(names: &Names) -> Result<xkb::Keymap> {
    let lists = [&names.layouts, &names.variants].map(|list| list.join(","));
    let texts = [&names.rules, &names.model, &lists[0], &lists[1]];
    // The library ends the program on a zero byte. An empty layout would be the default one.
    let is_broken = texts.iter().any(|text| text.contains('\0')) || names.options.contains('\0');
    if is_broken || names.layouts.iter().any(String::is_empty) {
        return Err(InputError::service(SERVICE, "it has no proper names"));
    }
    let [rules, model, layouts, variants] = texts.map(String::as_str);
    let options = Some(names.options.clone());
    let flags = xkb::KEYMAP_COMPILE_NO_FLAGS;
    xkb::Keymap::new_from_names(&context(), rules, model, layouts, variants, options, flags)
        .ok_or_else(|| {
            let hint = "the files of xkeyboard-config do not have it";
            InputError::service(SERVICE, format!("no layout \"{layouts}\": {hint}"))
        })
}

/// What each key types in the first layout without a modifier, by evdev code.
pub(super) fn keysyms(keymap: &xkb::Keymap) -> Vec<(u16, u32)> {
    let one = |key: Key| match keymap.key_get_syms_by_level(keycode(key), 0, 0) {
        [keysym] => Some((key.to_evdev(), keysym.raw())),
        _ => None,
    };
    Key::all().filter_map(one).collect()
}

/// All layouts of a keymap.
pub(super) fn layouts(keymap: &xkb::Keymap) -> Vec<Layout> {
    let groups = 0..keymap.num_layouts();
    groups.map(|group| layout(keymap, group)).collect()
}

/// The layout with this number in the keymap.
fn layout(keymap: &xkb::Keymap, group: u32) -> Layout {
    let name = match keymap.layout_get_name(group) {
        "" => format!("Layout {}", group + 1),
        name => name.to_owned(),
    };
    // The name is not translated, unlike the one that the desktop shows.
    let known = XkbLayout::by_name(&name);
    Layout {
        id: known
            .as_ref()
            .map_or_else(|| LayoutId::new(&name), XkbLayout::id),
        languages: known.map(|known| known.languages).unwrap_or_default(),
        kind: Kind::Table(table(keymap, group)),
        name,
    }
}

fn table(keymap: &xkb::Keymap, group: u32) -> Table {
    let modifiers = Modifiers::new(keymap);
    let mut state = xkb::State::new(keymap);
    let mut table = Table::default();
    for level in [Level::Plain, Level::Shift, Level::AltGr, Level::ShiftAltGr] {
        state.update_mask(modifiers.mask(level), 0, 0, 0, 0, group);
        for key in Key::all().filter(|key| Table::covers(*key)) {
            let code = keycode(key);
            // A key without further characters gives the usual one with AltGr as well. That is not a
            // character of its own, so the table leaves it out, except for the space bar, on which
            // AltGr often stays down by mistake.
            let has_level = !level.alt_gr()
                || key == Key::Space
                || state.mod_index_is_consumed(code, modifiers.alt_gr);
            if let Some(out) = has_level.then(|| out(state.key_get_syms(code))).flatten() {
                table.insert(key, level, out);
            }
        }
    }
    table
}

/// What the keysyms of a key type.
fn out(keysyms: &[xkb::Keysym]) -> Option<Out> {
    if let [keysym] = keysyms
        && let Some(mark) = mark_of_keysym(keysym.raw())
    {
        return Some(Out::Dead(mark));
    }
    let text: String = keysyms
        .iter()
        .filter_map(|keysym| char_of(*keysym))
        .collect();
    (!text.is_empty()).then(|| Out::Text(text.into()))
}

/// The character of a keysym. `None` for keys that do something, such as Backspace.
pub(super) fn char_of(keysym: xkb::Keysym) -> Option<char> {
    char::from_u32(xkb::keysym_to_utf32(keysym)).filter(|character| !character.is_control())
}

/// Where a keymap has the modifiers.
#[derive(Clone, Copy)]
pub(super) struct Modifiers {
    pub shift: xkb::ModIndex,
    pub alt_gr: xkb::ModIndex,
    pub caps_lock: xkb::ModIndex,
    /// Ctrl, Alt and Meta, with which a key is a command.
    pub command: [xkb::ModIndex; 3],
}

impl Modifiers {
    pub fn new(keymap: &xkb::Keymap) -> Self {
        // Every keymap has these eight.
        let index = |name| keymap.mod_get_index(name);
        Self {
            shift: index(xkb::MOD_NAME_SHIFT),
            alt_gr: index(xkb::MOD_NAME_ISO_LEVEL3_SHIFT),
            caps_lock: index(xkb::MOD_NAME_CAPS),
            command: [xkb::MOD_NAME_CTRL, xkb::MOD_NAME_ALT, xkb::MOD_NAME_LOGO].map(index),
        }
    }

    fn mask(self, level: Level) -> xkb::ModMask {
        let bit = |is_on: bool, index: xkb::ModIndex| if is_on { mod_bit(index) } else { 0 };
        bit(level.shift(), self.shift) | bit(level.alt_gr(), self.alt_gr)
    }
}

/// The bit of a modifier in a mask.
pub(super) fn mod_bit(index: xkb::ModIndex) -> xkb::ModMask {
    1u32.checked_shl(index).unwrap_or(0)
}

/// Three layouts as a compositor sends them: `xkbcli compile-keymap --layout us,ru,nl`. It is made of
/// xkeyboard-config, whose licence is `deck-layout/data/LICENSE-XKB.txt`.
#[cfg(test)]
pub(super) const SAVED: &str = include_str!("us-ru-nl.xkb");

#[cfg(test)]
mod tests {
    use super::*;
    use deck_layout::testing;

    /// Without what the layouts for tests leave out, which is characters that cannot be seen alone, and
    /// without what a keymap of one layout adds to the key next to the left Shift.
    fn comparable(layouts: Vec<Layout>) -> Vec<Layout> {
        let is_special = |key, level: Level, out: &Out| {
            let is_unseen = |character| matches!(character, '\u{ad}' | '\u{300}'..='\u{36f}');
            out.as_char().is_some_and(is_unseen) || (key == Key::IntlBackslash && level.alt_gr())
        };
        let mut layouts = layouts;
        for layout in &mut layouts {
            let Kind::Table(table) = &mut layout.kind else {
                continue;
            };
            let entries = table
                .iter()
                .filter(|(key, level, out)| !is_special(*key, *level, out));
            *table = entries
                .map(|(key, level, out)| (key, level, out.clone()))
                .collect();
        }
        layouts
    }

    #[test]
    fn a_saved_keymap_has_three_layouts() {
        let layouts = layouts(&parse(SAVED.into()).unwrap());
        let nl = layouts[2].table().unwrap();
        assert_eq!(
            nl.get(Key::IntlBackslash, Level::AltGr),
            Some(&Out::Text("|".into()))
        );
        let expected = vec![testing::us(), testing::ru(), testing::nl()];
        assert_eq!(comparable(layouts), comparable(expected));
    }

    /// The keymap is one that KWin gave out. `deck-core` has these names in a table of its own, for what
    /// a window and the desktop's shortcuts hear of the keys.
    #[test]
    fn the_extra_function_keys_are_what_deck_core_says() {
        let state = xkb::State::new(&parse(SAVED.into()).unwrap());
        for number in 13..=24 {
            let key: Key = format!("F{number}").parse().unwrap();
            let keysym = state.key_get_one_sym(keycode(key));
            assert_eq!(keysym.raw(), key.to_linux_keysym(), "{key}");
            // As GPUI passes it on.
            let name = xkb::keysym_get_name(keysym).to_lowercase();
            assert_eq!(Key::from_linux_keysym_name(&name), Some(key), "{name}");
        }
    }

    #[test]
    fn the_first_layout_says_what_the_keys_type() {
        let keysyms = keysyms(&parse(SAVED.into()).unwrap());
        let of = |key: Key| {
            let found = keysyms.iter().find(|(code, _)| *code == key.to_evdev());
            found.map(|(_, keysym)| *keysym)
        };
        assert_eq!(of(Key::Q), Some(u32::from(b'q')));
        assert_eq!(of(Key::F13), Some(Key::F13.to_linux_keysym()));
        assert_eq!(of(Key::F24), Some(Key::F24.to_keysym()));
    }

    #[test]
    fn broken_keymaps_are_errors() {
        assert!(parse(String::new()).is_err());
        assert!(parse("xkb_keymap {".into()).is_err());
    }

    #[test]
    fn names_that_the_library_cannot_take_are_errors() {
        let names = |layout: &str, options: &str| Names {
            layouts: vec![layout.into()],
            variants: vec![String::new()],
            options: options.into(),
            ..Names::default()
        };
        assert!(compile(&names("", "")).is_err());
        assert!(compile(&names("u\0s", "")).is_err());
        assert!(compile(&names("us", "\0")).is_err());
    }

    #[test]
    fn a_layout_that_nobody_knows_keeps_its_name() {
        let text = SAVED.replace("\"Dutch\"", "\"My own\"");
        let layouts = layouts(&parse(text).unwrap());
        assert_eq!(layouts[2].id.as_str(), "My own");
        assert!(layouts[2].languages.is_empty());
        assert!(layouts[2].table().is_some());
    }

    #[test]
    #[ignore = "needs the files of xkeyboard-config"]
    fn layouts_are_made_from_names() {
        for expected in [testing::us_intl(), testing::ua(), testing::de()] {
            let (code, variant) = match expected.id.as_str().split_once('(') {
                Some((code, variant)) => (code, variant.trim_end_matches(')')),
                None => (expected.id.as_str(), ""),
            };
            let names = Names {
                layouts: vec![code.into()],
                variants: vec![variant.into()],
                ..Names::default()
            };
            let found = layouts(&compile(&names).unwrap());
            assert_eq!(comparable(found), comparable(vec![expected]));
        }
    }
}
