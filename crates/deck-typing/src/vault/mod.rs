//! Where everything that was typed is kept: memory that is locked, left out of crash dumps and
//! overwritten.
//!
//! It is in a few blocks with one owner each: the [ring](ring()) between the source and the worker, what
//! the source reads from the system, the [`Typed`] buffers, and the [`Job`] of a fix. Each is a
//! [`Protected`]. If the system refuses one of them, nothing is read at all.
//!
//! Outside of the blocks a key exists only in the registers and on the stack of the code that works on
//! it, one at a time, and in texts that are overwritten while a layout is chosen.

#[expect(unsafe_code, reason = "asks the system for protected memory")]
mod memory;
mod ring;

#[cfg(all(test, windows))]
pub(crate) use memory::make_room_for_tests;
pub(crate) use memory::{Blank, Protected};
pub(crate) use ring::{RingReader, RingWriter, ring};

use deck_core::keys::Key;
use deck_input::Stroke;
use deck_layout::{Level, TypedKey};
use zeroize::Zeroize;

/// How many keys are remembered at most.
pub(crate) const MOST: usize = 200;

/// Fails to compile if one of these can be printed. A type with `Debug` has two ways to be asked, which
/// the compiler cannot decide between.
macro_rules! cannot_be_printed {
    ($($type:ty),* $(,)?) => {
        const _: () = {
            trait OneWay<Way> { const IS: () = (); }
            impl<T: ?Sized> OneWay<()> for T {}
            struct Debugs;
            impl<T: ?Sized + std::fmt::Debug> OneWay<Debugs> for T {}
            struct Displays;
            impl<T: ?Sized + std::fmt::Display> OneWay<Displays> for T {}
            $(let () = <$type as OneWay<_>>::IS;)*
        };
    };
}

cannot_be_printed!(
    Code,
    Slot,
    Keys,
    Typed,
    Job,
    crate::source::Input,
    crate::levels::Press
);
cannot_be_printed!(RingWriter, RingReader, Protected<Typed>, Protected<Job>);

/// A key that was pressed. It has no `Debug`, so nothing that holds one can be printed either.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Code(u16);

impl Code {
    pub(crate) const NONE: Self = Self(0);

    /// Of a key that [`Key`] may not have.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) const fn raw(code: u16) -> Self {
        Self(code)
    }

    pub(crate) fn key(self) -> Option<Key> {
        Key::from_evdev(self.0)
    }
}

impl From<Key> for Code {
    fn from(key: Key) -> Self {
        // Never 0, which no key has.
        Self(key.to_evdev())
    }
}

/// One key that was typed, or is to be typed.
#[derive(Clone, Copy)]
#[repr(C)]
pub(crate) struct Slot {
    code: Code,
    flags: u8,
    /// Its place among the layouts.
    pub(crate) layout: u8,
    _spare: u32,
    /// When, in milliseconds of the [`Clock`](crate::clock::Clock).
    pub(crate) at: u64,
}

const SHIFT: u8 = 1;
const ALT_GR: u8 = 2;
const CAPS_LOCK: u8 = 4;

impl Slot {
    const BLANK: Self = Self {
        code: Code::NONE,
        flags: 0,
        layout: 0,
        _spare: 0,
        at: 0,
    };

    pub(crate) fn new(key: Key, level: Level, caps_lock: bool, layout: u8, at: u64) -> Self {
        let flag = |on, flag| if on { flag } else { 0 };
        Self {
            code: key.into(),
            flags: flag(level.shift(), SHIFT)
                | flag(level.alt_gr(), ALT_GR)
                | flag(caps_lock, CAPS_LOCK),
            layout,
            _spare: 0,
            at,
        }
    }

    /// A key that is to be pressed, if Caps Lock is as it is now.
    pub(crate) fn of(stroke: Stroke, caps_lock: bool) -> Self {
        let level = Level::new(stroke.shift, stroke.alt_gr);
        Self::new(stroke.key, level, caps_lock, 0, 0)
    }

    pub(crate) fn is(&self, key: Key) -> bool {
        self.code == key.into()
    }

    pub(crate) fn typed(&self) -> TypedKey {
        TypedKey {
            // Only a blank one has no key, and those are not among the entries.
            key: self.code.key().unwrap_or(Key::Space),
            level: Level::new(self.flags & SHIFT != 0, self.flags & ALT_GR != 0),
            caps_lock: self.flags & CAPS_LOCK != 0,
        }
    }

    pub(crate) fn stroke(&self) -> Stroke {
        let typed = self.typed();
        Stroke {
            key: typed.key,
            shift: typed.level.shift(),
            alt_gr: typed.level.alt_gr(),
        }
    }
}

impl Zeroize for Slot {
    fn zeroize(&mut self) {
        self.code.0.zeroize();
        self.flags.zeroize();
        self.layout.zeroize();
        self._spare.zeroize();
        self.at.zeroize();
    }
}

/// Keys in the order they were typed. What is not among them any more is overwritten.
#[repr(C)]
pub(crate) struct Keys {
    len: usize,
    slots: [Slot; MOST],
}

impl Blank for Keys {
    const BLANK: Self = Self {
        len: 0,
        slots: [Slot::BLANK; MOST],
    };
}

impl Keys {
    pub(crate) fn as_slice(&self) -> &[Slot] {
        &self.slots[..self.len]
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Adds one. If there is no room, the oldest goes.
    pub(crate) fn push(&mut self, slot: Slot) {
        if self.len == MOST {
            self.drop_first(1);
        }
        self.slots[self.len] = slot;
        self.len += 1;
    }

    /// Takes the last one back.
    pub(crate) fn pop(&mut self) {
        if let Some(last) = self.len.checked_sub(1) {
            self.slots[last].zeroize();
            self.len = last;
        }
    }

    pub(crate) fn drop_first(&mut self, count: usize) {
        let count = count.min(self.len);
        self.slots.copy_within(count..self.len, 0);
        self.slots[self.len - count..self.len].iter_mut().zeroize();
        self.len -= count;
    }

    /// Forgets those from before this time.
    pub(crate) fn drop_older_than(&mut self, at: u64) {
        let old = self.as_slice().iter().take_while(|slot| slot.at < at);
        let old = old.count();
        self.drop_first(old);
    }

    pub(crate) fn clear(&mut self) {
        self.slots[..self.len].iter_mut().zeroize();
        self.len = 0;
    }

    /// Moves everything to `other`, whose content goes.
    pub(crate) fn move_to(&mut self, other: &mut Self) {
        other.clear();
        other.extend(self.as_slice());
        self.clear();
    }

    pub(crate) fn extend(&mut self, slots: &[Slot]) {
        for slot in slots {
            self.push(*slot);
        }
    }
}

/// What the worker remembers.
#[repr(C)]
pub(crate) struct Typed {
    /// The last words, or what the last fix typed.
    pub(crate) live: Keys,
    /// The last words from before a window of the deck was opened.
    pub(crate) aside: Keys,
    /// What a fix has deleted and not typed again.
    pub(crate) rest: Keys,
    /// What a fix has pressed a moment ago, in case another program repeats it.
    pub(crate) pressed: Keys,
}

impl Blank for Typed {
    const BLANK: Self = Self {
        live: Keys::BLANK,
        aside: Keys::BLANK,
        rest: Keys::BLANK,
        pressed: Keys::BLANK,
    };
}

/// What a fix works on.
pub(crate) struct Job {
    pub(crate) keys: Keys,
    /// The same keys, in the form that the choice of a layout takes.
    pub(crate) typed: [TypedKey; MOST],
    /// First all the Backspaces, then the keys.
    pub(crate) strokes: [Stroke; MOST * 2],
}

impl Blank for Job {
    const BLANK: Self = Self {
        keys: Keys::BLANK,
        typed: [TypedKey {
            key: Key::A,
            level: Level::Plain,
            caps_lock: false,
        }; MOST],
        strokes: [Stroke {
            key: Key::A,
            shift: false,
            alt_gr: false,
        }; MOST * 2],
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(key: Key, at: u64) -> Slot {
        Slot::new(key, Level::Plain, false, 0, at)
    }

    fn keys(keys: &Keys) -> Vec<Key> {
        keys.as_slice().iter().map(|it| it.typed().key).collect()
    }

    #[test]
    fn a_slot_keeps_how_the_key_was_pressed() {
        for level in [Level::Plain, Level::Shift, Level::AltGr, Level::ShiftAltGr] {
            for caps_lock in [false, true] {
                let slot = Slot::new(Key::Q, level, caps_lock, 3, 9);
                let typed = slot.typed();
                assert!(typed.key == Key::Q && typed.level == level);
                assert!(typed.caps_lock == caps_lock && slot.layout == 3 && slot.at == 9);
                let stroke = slot.stroke();
                assert!(stroke.shift == level.shift() && stroke.alt_gr == level.alt_gr());
                assert!(Slot::of(stroke, true).stroke() == stroke);
            }
        }
    }

    #[test]
    fn what_is_taken_out_is_overwritten() {
        let mut typed = Protected::<Typed>::new().unwrap();
        assert!(typed.is_blank());
        for at in 0..MOST as u64 + 5 {
            typed.live.push(slot(Key::Z, at));
        }
        assert!(typed.live.as_slice().len() == MOST, "the oldest went");
        assert!(typed.live.as_slice()[0].at == 5);
        typed.live.drop_older_than(10);
        assert!(typed.live.as_slice()[0].at == 10);
        assert!(typed.live.as_slice().len() == MOST - 5);
        while !typed.live.is_empty() {
            typed.live.pop();
        }
        typed.live.pop();
        assert!(typed.is_blank());

        typed.aside.push(slot(Key::X, 1));
        for key in [Key::A, Key::B, Key::C] {
            typed.live.push(slot(key, 2));
        }
        typed.live.drop_first(1);
        let Typed { live, aside, .. } = &mut *typed;
        live.move_to(aside);
        assert!(typed.live.is_empty() && keys(&typed.aside) == [Key::B, Key::C]);
        assert!(!typed.is_blank());
        typed.aside.clear();
        assert!(typed.is_blank());
    }
}
