//! What of the keys is kept, and when it is forgotten. The keys themselves are in the
//! [vault](crate::vault); this has the rules.
//!
//! What is kept has to be exactly what stands before the cursor, one character for each key. So
//! everything that could change the text or move the cursor in another way clears it.

use crate::levels::Press;
use crate::vault::{Keys, Slot};
use deck_core::keys::{Key, Modifiers, MouseButton};
use deck_core::platform::Platform;
use deck_core::shortcut::Shortcut;
use deck_layout::{Cycle, Table};

/// Without typing, everything is forgotten after so many milliseconds.
pub(crate) const IDLE: u64 = 10_000;
/// Each key is forgotten after so long, whatever was typed since.
pub(crate) const OLDEST: u64 = 60_000;
/// How long ago the shortcut of the fix may have been pressed.
const PARKED: u64 = 1_000;
/// A key that is held for longer may have been repeated by the app.
const HOLD: u64 = 200;
/// A new layout that comes so soon after a key may have been there before the key.
const RACE: u64 = 50;

/// The rules for one series of keys. Without `Debug`, as it can hold a key.
#[derive(Default)]
pub(crate) struct Buffer {
    /// When the last key was typed.
    last: Option<u64>,
    /// A shortcut was pressed after the last key: the one of the fix, or another.
    parked: Option<Parked>,
    /// The keys were not typed by the user but by the last fix.
    again: Option<Again>,
    /// The key that repeats if it stays down.
    held: Option<Held>,
    /// Alt was pressed, and nothing since.
    lone_alt: bool,
}

/// A key that is down. Which letter it is stays in the vault, as this is in ordinary memory.
#[derive(Clone, Copy)]
struct Held {
    is_backspace: bool,
    at: u64,
}

impl Held {
    /// Whether it is this key. A letter is the last one among the keys for as long as it is held: each
    /// key that follows takes its place here, and whatever takes it from there ends this as well.
    fn is(self, keys: &Keys, key: Key) -> bool {
        match self.is_backspace {
            true => key == Key::Backspace,
            false => keys.as_slice().last().is_some_and(|slot| slot.is(key)),
        }
    }
}

#[derive(Clone, Copy)]
struct Parked {
    shortcut: Shortcut,
    /// It cannot have changed the text, whoever got it.
    is_harmless: bool,
    at: u64,
}

/// What the next press of the shortcut goes on with.
#[derive(Clone)]
pub(crate) struct Again {
    /// The layouts, by their places. The original one is the last.
    pub(crate) cycle: Cycle<usize>,
}

/// A key that went down.
pub(crate) struct Pressed<'a> {
    pub(crate) key: Key,
    pub(crate) press: Press,
    /// Without the key itself.
    pub(crate) modifiers: Modifiers,
    /// Of the active layout, and its place.
    pub(crate) table: Option<&'a Table>,
    pub(crate) layout: u8,
    pub(crate) now: u64,
}

/// What came before the fix was asked for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Seen {
    /// The key of its shortcut.
    Shortcut,
    /// Nothing. Its key may still come.
    Nothing,
}

/// Whether one of `triggers` is run by what was pressed. Mouse buttons run whatever else is held, and some
/// systems do so with keys too, without naming those modifiers.
pub(crate) fn may_run(triggers: &[Shortcut], pressed: Shortcut) -> bool {
    (triggers.iter())
        .any(|it| it.trigger == pressed.trigger && pressed.modifiers.contains(it.modifiers))
}

impl Buffer {
    pub(crate) fn clear(&mut self, keys: &mut Keys) {
        keys.clear();
        // A lone Alt goes on, as it is not about the text.
        *self = Self {
            lone_alt: self.lone_alt,
            ..Self::default()
        };
    }

    pub(crate) fn pressed(&mut self, keys: &mut Keys, it: Pressed<'_>) {
        if it.key.as_modifier().is_some() {
            let is_alt = matches!(it.key, Key::AltLeft | Key::AltRight);
            self.lone_alt = is_alt && it.modifiers.is_empty();
            return;
        }
        self.lone_alt = false;
        if matches!(it.key, Key::CapsLock | Key::NumLock | Key::ScrollLock) {
            return;
        }
        if it.press.is_command || is_shortcut_key(it.key) {
            let mut modifiers = it.modifiers;
            if it.press.level.alt_gr() && !it.press.is_command {
                modifiers.set(Modifiers::ALT, false);
            }
            let is_harmless = is_harmless(it.key, modifiers, Platform::current());
            self.park(keys, Shortcut::new(modifiers, it.key), is_harmless, it.now);
            return;
        }
        if self.parked.is_some() || self.again.is_some() {
            self.clear(keys);
            if it.key == Key::Backspace {
                // Of the fixed text, or of one that a shortcut may have changed.
                return;
            }
        }
        if it.key == Key::Backspace {
            keys.pop();
        } else if !it.press.is_latched && gives_its_character(&it) {
            let Press {
                level, caps_lock, ..
            } = it.press;
            keys.push(Slot::new(it.key, level, caps_lock, it.layout, it.now));
        } else {
            self.clear(keys);
            return;
        }
        self.held = Some(Held {
            is_backspace: it.key == Key::Backspace,
            at: it.now,
        });
        self.last = Some(it.now);
    }

    /// A shortcut leaves the keys usable for a moment, as it may be the one that asks for the fix.
    fn park(&mut self, keys: &mut Keys, shortcut: Shortcut, is_harmless: bool, now: u64) {
        self.held = None;
        if self.parked.is_some() {
            self.clear(keys);
        } else if !keys.is_empty() {
            self.parked = Some(Parked {
                shortcut,
                is_harmless,
                at: now,
            });
        }
    }

    /// Another mouse button than the three.
    pub(crate) fn side_button(
        &mut self,
        keys: &mut Keys,
        button: MouseButton,
        modifiers: Modifiers,
        now: u64,
    ) {
        self.lone_alt = false;
        self.park(keys, Shortcut::new(modifiers, button), true, now);
    }

    /// The system repeats a key that is held. `is_counted` says that the app gets just these.
    pub(crate) fn repeated(&mut self, keys: &mut Keys, key: Key, is_counted: bool, now: u64) {
        let is_held = self.held.is_some_and(|held| held.is(keys, key));
        if key == Key::Backspace || (key.is_typing() && !is_held && self.parked.is_none()) {
            self.clear(keys);
        } else if is_held && is_counted {
            if let Some(mut last) = keys.as_slice().last().copied() {
                last.at = now;
                keys.push(last);
                self.last = Some(now);
            }
        } else if is_held {
            self.clear(keys);
        }
    }

    pub(crate) fn released(&mut self, keys: &mut Keys, key: Key, is_counted: bool, now: u64) {
        if let Some(Held { at, .. }) = self.held.filter(|held| held.is(keys, key)) {
            self.held = None;
            if !is_counted && now.saturating_sub(at) > HOLD {
                self.clear(keys);
            }
        }
        if matches!(key, Key::AltLeft | Key::AltRight) && std::mem::take(&mut self.lone_alt) {
            // It opens the menu of many apps.
            self.clear(keys);
        }
    }

    /// Another layout is active. Keys that come later carry it.
    pub(crate) fn layout_changed(&mut self, keys: &mut Keys, now: u64) {
        if self.again.is_none() && self.last.is_some_and(|at| now.saturating_sub(at) < RACE) {
            self.clear(keys);
        }
        // So it was the shortcut that switches the layout.
        self.parked = self.parked.filter(|parked| !parked.is_harmless);
    }

    /// Forgets what is too old, without waiting for another key.
    pub(crate) fn tick(&mut self, keys: &mut Keys, is_counted: bool, now: u64) {
        let is_over = |at: u64, limit| now.saturating_sub(at) >= limit;
        keys.drop_older_than(now.saturating_sub(OLDEST - 1));
        let is_idle = self.last.is_none_or(|at| is_over(at, IDLE));
        let is_late = self.parked.is_some_and(|parked| is_over(parked.at, PARKED));
        let is_held = !is_counted && self.held.is_some_and(|held| is_over(held.at, HOLD + 1));
        if keys.is_empty() || is_idle || is_late || is_held {
            self.clear(keys);
        }
    }

    /// When [`Self::tick`] has something to do.
    pub(crate) fn deadline(&self, keys: &Keys, is_counted: bool) -> Option<u64> {
        let oldest = keys.as_slice().first()?.at + OLDEST;
        let idle = self.last.map(|at| at + IDLE);
        let parked = self.parked.map(|parked| parked.at + PARKED);
        let held = self.held.filter(|_| !is_counted);
        let held = held.map(|held| held.at + HOLD + 1);
        [Some(oldest), idle, parked, held]
            .into_iter()
            .flatten()
            .min()
    }

    /// Whether a fix may take the keys now, and what the reader has seen of its shortcut. `None` if
    /// something else may have changed the text. `triggers` are the keys of the shortcut, if it was
    /// one.
    /// `opened_a_window` says that the last shortcut has opened a window of the deck.
    pub(crate) fn seen(&self, triggers: &[Shortcut], opened_a_window: bool) -> Option<Seen> {
        let Some(parked) = self.parked else {
            return Some(Seen::Nothing);
        };
        let is_it = match triggers {
            [] => parked.is_harmless || opened_a_window,
            // One of them did run.
            triggers => may_run(triggers, parked.shortcut),
        };
        is_it.then_some(Seen::Shortcut)
    }

    /// For the keys that are kept aside while a window of the deck is open: only the time goes on.
    pub(crate) fn set_aside(&mut self) -> Self {
        let Self { last, again, .. } = std::mem::take(self);
        Self {
            last,
            again,
            ..Self::default()
        }
    }

    /// What the next press goes on with, if the keys are those of a fix.
    pub(crate) fn again(&self) -> Option<&Again> {
        self.again.as_ref()
    }

    /// Alt was pressed, and nothing since.
    pub(crate) fn has_lone_alt(&self) -> bool {
        self.lone_alt
    }

    /// The keys are the ones that were taken for a fix, which has changed nothing. `again` and
    /// `replayed`, the time of the last fix, are for keys that a fix has typed.
    pub(crate) fn kept(&mut self, keys: &Keys, again: Option<Again>, replayed: Option<u64>) {
        let typed = keys.as_slice().last().map(|key| key.at);
        *self = Self {
            last: if again.is_some() { replayed } else { typed },
            again,
            ..Self::default()
        };
    }

    /// The keys are now what a fix has typed.
    pub(crate) fn fixed(&mut self, again: Again, now: u64) {
        *self = Self {
            last: Some(now),
            again: Some(again),
            ..Self::default()
        };
    }
}

/// Whether the key is one that shortcuts use alone.
fn is_shortcut_key(key: Key) -> bool {
    matches!(key, Key::Pause)
        || (Key::F1..=Key::F24).contains(&key)
        || (Key::MediaPlayPause..=Key::BrightnessDown).contains(&key)
}

/// Whether a shortcut leaves the text alone, even if it is not one of the deck: with Meta it belongs to
/// the desktop, and with Ctrl+Alt nothing edits. On macOS Meta is the key that copies and pastes.
fn is_harmless(key: Key, modifiers: Modifiers, platform: Platform) -> bool {
    let desktop = match platform {
        // Switches the layout, and writes nothing.
        Platform::MacOs => key == Key::Space && modifiers == Modifiers::CTRL,
        _ => modifiers.meta(),
    };
    is_shortcut_key(key) || desktop || modifiers.contains(Modifiers::CTRL.union(Modifiers::ALT))
}

/// Whether the key gives exactly the character that the table has for it. If not, something is on that
/// the table does not know, or it is a dead key.
fn gives_its_character(it: &Pressed<'_>) -> bool {
    let Some(table) = it.table else {
        return false;
    };
    let Press {
        level, caps_lock, ..
    } = it.press;
    let level = table.level(it.key, level.shift(), level.alt_gr(), caps_lock);
    let out = table.get(it.key, level).and_then(|out| out.as_char());
    out.is_some() && out == it.press.character
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::levels::{AltGr, Levels, TableLevels};
    use crate::source::Held;
    use crate::vault::{Protected, Typed};
    use deck_layout::Layout;
    use deck_layout::testing::{nl, ru, us};
    use std::sync::Arc;

    struct Desk {
        layouts: Arc<[Layout]>,
        layout: usize,
        levels: TableLevels,
        held: Vec<Key>,
        memory: Protected<Typed>,
        buffer: Buffer,
        now: u64,
    }

    impl Desk {
        fn new() -> Self {
            let layouts: Arc<[Layout]> = [us(), ru(), nl()].into();
            let mut levels = TableLevels::new(layouts.clone(), AltGr::Right);
            levels.resume(&Held::default(), false, 0);
            Self {
                layouts,
                layout: 0,
                levels,
                held: Vec::new(),
                memory: Protected::new().unwrap(),
                buffer: Buffer::default(),
                now: 5_000,
            }
        }

        fn down(&mut self, key: Key) {
            let modifiers = self.held.iter().copied().collect();
            let press = self.levels.press(key);
            let it = Pressed {
                key,
                press,
                modifiers,
                table: self.layouts[self.layout].table(),
                layout: self.layout as u8,
                now: self.now,
            };
            self.buffer.pressed(&mut self.memory.live, it);
            self.held.push(key);
        }

        fn up(&mut self, key: Key) {
            self.levels.release(key);
            self.held.retain(|held| *held != key);
            self.buffer
                .released(&mut self.memory.live, key, false, self.now);
        }

        fn tap(&mut self, keys: &[Key]) {
            for key in keys {
                self.down(*key);
                self.pass(30);
            }
            for key in keys.iter().rev() {
                self.up(*key);
            }
            self.pass(60);
        }

        fn type_ab(&mut self) {
            self.tap(&[Key::A]);
            self.tap(&[Key::B]);
        }

        fn pass(&mut self, millis: u64) {
            self.now += millis;
            self.buffer.tick(&mut self.memory.live, false, self.now);
        }

        fn len(&self) -> usize {
            self.memory.live.as_slice().len()
        }

        fn is_blank(&mut self) -> bool {
            self.memory.is_blank()
        }

        fn is_usable(&self, trigger: Option<&str>) -> bool {
            let triggers: Vec<_> = (trigger.into_iter())
                .map(|text| text.parse().unwrap())
                .collect();
            self.len() > 0 && self.buffer.seen(&triggers, false).is_some()
        }
    }

    #[test]
    fn letters_are_kept_and_backspace_takes_the_last() {
        let mut desk = Desk::new();
        desk.type_ab();
        desk.tap(&[Key::ShiftLeft, Key::C]);
        desk.tap(&[Key::Space]);
        assert!(desk.len() == 4);
        assert!(desk.memory.live.as_slice()[2].stroke().shift);
        desk.tap(&[Key::Backspace]);
        assert!(desk.len() == 3);
        for _ in 0..9 {
            desk.tap(&[Key::Backspace]);
        }
        assert!(desk.is_blank());
    }

    #[test]
    fn what_may_move_the_cursor_or_edit_clears() {
        for keys in [
            &[Key::Enter][..],
            &[Key::Tab],
            &[Key::Escape],
            &[Key::Left],
            &[Key::Home],
            &[Key::PageUp],
            &[Key::Delete],
            &[Key::Insert],
            &[Key::ShiftLeft, Key::Insert],
            &[Key::Menu],
            &[Key::Numpad1],
            &[Key::NumpadEnter],
            &[Key::Lang1],
            &[Key::AltLeft],
        ] {
            let mut desk = Desk::new();
            desk.type_ab();
            desk.tap(keys);
            assert!(desk.is_blank());
        }
    }

    #[test]
    fn editing_shortcuts_only_leave_it_to_a_fix_with_that_shortcut() {
        for (keys, name) in [
            ([Key::ControlLeft, Key::V], "Ctrl+V"),
            ([Key::ControlLeft, Key::A], "Ctrl+A"),
            ([Key::ControlLeft, Key::Backspace], "Ctrl+Backspace"),
            ([Key::AltLeft, Key::Backspace], "Alt+Backspace"),
        ] {
            let mut desk = Desk::new();
            desk.type_ab();
            desk.tap(&keys);
            assert!(!desk.is_usable(None));
            assert!(!desk.is_usable(Some("Pause")));
            assert!(desk.is_usable(Some(name)));
            desk.pass(1_000);
            assert!(desk.is_blank());
        }
    }

    #[test]
    fn a_shortcut_that_ran_with_more_modifiers_held_is_the_same_one() {
        for (keys, name, is_it) in [
            (&[Key::F9][..], "F9", true),
            (&[Key::ControlLeft, Key::F9], "F9", true),
            (&[Key::MetaLeft, Key::F9], "F9", true),
            (
                &[Key::ControlLeft, Key::ShiftLeft, Key::F9],
                "Ctrl+F9",
                true,
            ),
            (&[Key::ShiftLeft, Key::F9], "Ctrl+F9", false),
            (&[Key::F9], "Ctrl+F9", false),
            (&[Key::ControlLeft, Key::F9], "F10", false),
        ] {
            let mut desk = Desk::new();
            desk.type_ab();
            desk.tap(keys);
            assert!(desk.is_usable(Some(name)) == is_it);
        }
    }

    #[test]
    fn a_harmless_shortcut_parks_it_for_a_second() {
        let mut desk = Desk::new();
        desk.type_ab();
        desk.tap(&[Key::Pause]);
        assert!(desk.is_usable(None) && desk.is_usable(Some("Pause")));
        assert!(!desk.is_usable(Some("F9")), "that one was not pressed");
        desk.tap(&[Key::Pause]);
        assert!(desk.is_blank(), "two of them");

        desk.type_ab();
        desk.tap(&[Key::ControlLeft, Key::AltLeft, Key::K]);
        assert!(desk.is_usable(None));
        desk.pass(900);
        assert!(desk.is_usable(None) || desk.is_blank());
        desk.pass(200);
        assert!(desk.is_blank(), "too long ago");

        desk.type_ab();
        desk.tap(&[Key::F9]);
        desk.tap(&[Key::C]);
        assert!(desk.len() == 1, "a new word begins");
        desk.buffer
            .side_button(&mut desk.memory.live, MouseButton::Back, Modifiers::NONE, 0);
        assert!(desk.is_usable(Some("Mouse4")));
    }

    #[test]
    fn meta_belongs_to_the_desktop_but_not_on_macos() {
        let harmless = is_harmless;
        for platform in [Platform::Linux, Platform::Windows] {
            assert!(harmless(Key::Space, Modifiers::META, platform));
        }
        assert!(!harmless(Key::V, Modifiers::META, Platform::MacOs));
        assert!(harmless(Key::Space, Modifiers::CTRL, Platform::MacOs));
        assert!(!harmless(Key::V, Modifiers::CTRL, Platform::MacOs));
        assert!(!harmless(Key::Space, Modifiers::CTRL, Platform::Linux));
        assert!(!harmless(Key::V, Modifiers::CTRL, Platform::Linux));
        assert!(!harmless(Key::V, Modifiers::ALT, Platform::Linux));
        assert!(harmless(Key::F5, Modifiers::NONE, Platform::MacOs));
        for key in [Key::VolumeUp, Key::MicMute, Key::MediaNext, Key::F24] {
            assert!(is_shortcut_key(key));
        }
        for key in [Key::BrowserBack, Key::Up, Key::PrintScreen, Key::Digit9] {
            assert!(!is_shortcut_key(key));
        }
    }

    #[test]
    fn a_switch_of_the_layout_gives_it_back() {
        let mut desk = Desk::new();
        desk.type_ab();
        desk.tap(&crate::tests::NEXT_LAYOUT);
        desk.buffer.layout_changed(&mut desk.memory.live, desk.now);
        desk.layout = 1;
        desk.levels.set_layout(1);
        desk.tap(&[Key::Pause]);
        assert!(desk.is_usable(Some("Pause")));
        // The same with two modifiers alone.
        let mut desk = Desk::new();
        desk.type_ab();
        desk.tap(&[Key::AltLeft, Key::ShiftLeft]);
        desk.pass(100);
        desk.buffer.layout_changed(&mut desk.memory.live, desk.now);
        desk.layout = 1;
        desk.levels.set_layout(1);
        desk.tap(&[Key::C]);
        assert!(desk.len() == 3);
        assert!(desk.memory.live.as_slice()[2].layout == 1);
        // This one may have been there before the letter.
        desk.buffer
            .layout_changed(&mut desk.memory.live, desk.now - 61);
        assert!(desk.is_blank());
    }

    #[test]
    fn only_keys_with_one_character_count() {
        let mut desk = Desk::new();
        desk.layout = 2;
        desk.levels.set_layout(2);
        desk.type_ab();
        desk.tap(&[Key::Quote]);
        assert!(desk.is_blank(), "a dead key");
        desk.type_ab();
        // Something is on that the table does not know.
        desk.layout = 0;
        desk.tap(&[Key::Minus]);
        assert!(desk.is_blank());
    }

    #[test]
    fn a_held_key_is_repeated_by_the_app() {
        let mut desk = Desk::new();
        desk.type_ab();
        desk.down(Key::C);
        desk.pass(200);
        assert!(desk.len() == 3);
        desk.pass(1);
        assert!(desk.is_blank());
        desk.up(Key::C);

        desk.type_ab();
        desk.tap(&[Key::F9]);
        let (live, now) = (&mut desk.memory.live, desk.now);
        desk.buffer.repeated(live, Key::F9, false, now);
        assert!(desk.is_usable(Some("F9")), "a held shortcut");

        // Where the repetitions are counted they are letters.
        let mut desk = Desk::new();
        desk.down(Key::A);
        let live = &mut desk.memory.live;
        desk.buffer.repeated(live, Key::A, true, desk.now + 500);
        desk.buffer.repeated(live, Key::A, true, desk.now + 530);
        desk.buffer.released(live, Key::A, true, desk.now + 540);
        desk.buffer.tick(live, true, desk.now + 540);
        assert!(desk.len() == 3);
        let live = &mut desk.memory.live;
        desk.buffer
            .repeated(live, Key::Backspace, true, desk.now + 600);
        assert!(desk.is_blank());
    }

    #[test]
    fn a_letter_that_is_held_is_known_from_the_vault() {
        let mut desk = Desk::new();
        // One goes down before the other is let go, as when somebody types fast.
        desk.down(Key::A);
        desk.pass(100);
        desk.down(Key::B);
        desk.up(Key::A);
        desk.pass(150);
        assert!(desk.len() == 2, "only the second one counts");
        desk.up(Key::B);
        desk.pass(300);
        assert!(desk.len() == 2);
        desk.down(Key::Backspace);
        assert!(desk.len() == 1);
        // The letter before it is not the one that is held.
        desk.up(Key::A);
        assert!(desk.buffer.held.is_some_and(|held| held.is_backspace));
        desk.pass(201);
        assert!(desk.is_blank());
    }

    #[test]
    fn time_alone_forgets() {
        let mut desk = Desk::new();
        desk.type_ab();
        let deadline = desk.buffer.deadline(&desk.memory.live, false).unwrap();
        desk.pass(deadline - desk.now - 1);
        assert!(desk.len() == 2);
        desk.pass(1);
        assert!(desk.is_blank());

        // Typing on does not keep the first letters.
        desk.tap(&[Key::A]);
        let start = desk.now;
        while desk.now < start + 65_000 {
            desk.pass(5_000);
            desk.tap(&[Key::B]);
        }
        let oldest = desk.memory.live.as_slice()[0].at;
        assert!(desk.now - oldest < OLDEST);
        assert!(desk.len() == 12);
    }

    #[test]
    fn after_a_fix_only_the_shortcut_goes_on() {
        let again = || Again {
            cycle: Cycle::new([1], 0).unwrap(),
        };
        let mut desk = Desk::new();
        desk.type_ab();
        desk.buffer.fixed(again(), desk.now);
        desk.buffer.layout_changed(&mut desk.memory.live, desk.now);
        desk.tap(&[Key::Pause]);
        assert!(desk.is_usable(Some("Pause")) && desk.buffer.again().is_some());

        desk.buffer.fixed(again(), desk.now);
        desk.tap(&[Key::C]);
        assert!(desk.len() == 1 && desk.buffer.again().is_none());

        desk.buffer.fixed(again(), desk.now);
        desk.tap(&[Key::Backspace]);
        assert!(desk.is_blank() && desk.buffer.again().is_none());
    }
}
