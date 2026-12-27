use super::{Held, Input, KeySource};
use crate::Setup;
use crate::clock::{Clock, Played};
use crate::guard::{Guard, Reporter};
use crate::vault::RingWriter;
use deck_core::keys::{Key, MouseButton};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;

/// A keyboard that a test plays, with its own clock, lock screen and password fields. Clones are the
/// same keyboard. As with a real one, what is pressed while the reader is paused or stopped never
/// arrives.
///
/// Its time stands still until [`advance`](Self::advance); only a [`Fix`](crate::Fix) that waits lets it
/// pass as well. At first the screen is not locked and no password field has the keyboard.
#[derive(Clone)]
pub struct FakeSource {
    state: Arc<Mutex<State>>,
    clock: Arc<Played>,
}

struct State {
    refuses: Option<Setup>,
    cannot_press: Option<Setup>,
    group: Option<String>,
    ring: Option<RingWriter>,
    paused: bool,
    held: Vec<Key>,
    caps_lock: bool,
    counts_repeats: bool,
    has_given_up: bool,
    starts: usize,
    stops: usize,
    pauses: usize,
    tells_lock: bool,
    locked: Option<bool>,
    /// What the guard answers about the field. `None` if it tells no fields.
    field: Option<Option<bool>>,
    /// What the input method answers. `None` if the system tells of none.
    composes: Option<Option<bool>>,
    reporter: Option<Reporter>,
}

impl State {
    fn send(&mut self, input: Input) {
        if !self.paused
            && let Some(ring) = &mut self.ring
        {
            ring.push(input);
        }
    }
}

impl Default for FakeSource {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeSource {
    /// A keyboard that may be read.
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                refuses: None,
                cannot_press: None,
                group: None,
                ring: None,
                paused: true,
                held: Vec::new(),
                caps_lock: false,
                counts_repeats: false,
                has_given_up: false,
                starts: 0,
                stops: 0,
                pauses: 0,
                tells_lock: true,
                locked: Some(false),
                field: None,
                composes: None,
                reporter: None,
            })),
            clock: Arc::default(),
        }
    }

    pub(crate) fn clock(&self) -> Clock {
        Clock::Played(self.clock.clone())
    }

    /// Lets time pass.
    pub fn advance(&self, time: Duration) {
        self.clock.advance(time.as_millis() as u64);
    }

    /// What is missing before it may be read.
    pub fn refuse(&self, setup: Option<Setup>) {
        self.state.lock().refuses = setup;
    }

    /// What is missing before the deck can press keys.
    pub fn refuse_to_press(&self, setup: Option<Setup>) {
        self.state.lock().cannot_press = setup;
    }

    /// The group through which it may be read. None at first.
    pub fn read_through(&self, group: Option<&str>) {
        self.state.lock().group = group.map(ToOwned::to_owned);
    }

    /// Whether the desktop is one that tells when the screen is locked. It is at first.
    pub fn tell_lock(&self, tells: bool) {
        self.state.lock().tells_lock = tells;
    }

    /// Locks or unlocks the screen. `None` for a desktop that does not answer any more.
    pub fn lock(&self, locked: Option<bool>) {
        let reporter = {
            let mut state = self.state.lock();
            state.locked = locked;
            state.reporter.clone()
        };
        // Without the lock: it takes that of the reader.
        if let Some(reporter) = reporter {
            reporter.locked(locked);
        }
    }

    /// Makes the system one that tells password fields. The value is what it answers from now on; `None`
    /// if the app does not answer.
    pub fn set_field(&self, is_protected: Option<bool>) {
        self.state.lock().field = Some(is_protected);
    }

    /// Makes the system one whose input methods are asked. The value is what they answer from now on:
    /// whether one composes the text, or `None` if it does not say.
    pub fn compose(&self, composes: Option<bool>) {
        self.state.lock().composes = Some(composes);
    }

    /// Makes it one that reports each repetition of a held key, as on Windows.
    pub fn count_repeats(&self, counts: bool) {
        self.state.lock().counts_repeats = counts;
    }

    /// The system has stopped the reader too often, as macOS can.
    pub fn give_up(&self, has_given_up: bool) {
        let mut state = self.state.lock();
        state.has_given_up = has_given_up;
        state.send(Input::Lost);
    }

    /// Presses a key and holds it.
    pub fn press(&self, key: Key) {
        self.key(key, true, false, false);
    }

    /// Lets go of a key.
    pub fn release(&self, key: Key) {
        self.key(key, false, false, false);
    }

    /// Presses a key and lets it go.
    pub fn tap(&self, key: Key) {
        self.press(key);
        self.release(key);
    }

    /// The system repeats a key that is held.
    pub fn repeat(&self, key: Key) {
        self.key(key, true, true, false);
    }

    /// Another program taps a key.
    pub fn tap_foreign(&self, key: Key) {
        self.key(key, true, false, true);
        self.key(key, false, false, true);
    }

    fn key(&self, key: Key, down: bool, repeat: bool, foreign: bool) {
        let mut state = self.state.lock();
        if !foreign {
            state.held.retain(|held| *held != key);
            if down {
                state.held.push(key);
            }
            if key == Key::CapsLock && down && !repeat {
                state.caps_lock = !state.caps_lock;
            }
        }
        state.send(Input::Key {
            code: key.into(),
            down,
            repeat,
            foreign,
        });
    }

    /// Clicks a mouse button.
    pub fn click(&self, button: MouseButton) {
        self.state.lock().send(match button.number() {
            1..=3 => Input::Click,
            number => Input::Side(number),
        });
    }

    /// Events get lost, as when the reader is too slow or a device is unplugged.
    pub fn lose(&self) {
        self.state.lock().send(Input::Lost);
    }

    /// Whether what is pressed now would arrive.
    pub fn is_read(&self) -> bool {
        let state = self.state.lock();
        state.ring.is_some() && !state.paused
    }

    /// How many times the reading was started.
    pub fn starts(&self) -> usize {
        self.state.lock().starts
    }

    /// How many times the reading was stopped.
    pub fn stops(&self) -> usize {
        self.state.lock().stops
    }

    /// How many times the reading was paused.
    pub fn pauses(&self) -> usize {
        self.state.lock().pauses
    }
}

impl KeySource for FakeSource {
    fn access(&self) -> Result<(), Setup> {
        self.state.lock().refuses.clone().map_or(Ok(()), Err)
    }

    fn can_press(&self) -> Result<(), Setup> {
        self.state.lock().cannot_press.clone().map_or(Ok(()), Err)
    }

    fn group(&self) -> Option<String> {
        self.state.lock().group.clone()
    }

    fn start(&mut self, ring: RingWriter) -> Result<(), Setup> {
        KeySource::access(self)?;
        let mut state = self.state.lock();
        state.starts += 1;
        state.ring = Some(ring);
        state.paused = true;
        state.has_given_up = false;
        Ok(())
    }

    fn pause(&mut self) {
        let mut state = self.state.lock();
        state.paused = true;
        state.pauses += 1;
    }

    fn resume(&mut self) -> Result<Held, Setup> {
        KeySource::access(self)?;
        let mut state = self.state.lock();
        state.paused = false;
        let modifiers = state.held.iter().filter(|key| key.as_modifier().is_some());
        Ok(Held {
            modifiers: modifiers.copied().collect(),
            caps_lock: Some(state.caps_lock),
        })
    }

    fn stop(&mut self) {
        let mut state = self.state.lock();
        state.stops += 1;
        state.ring = None;
    }

    fn any_key_down(&self) -> Result<bool, Setup> {
        Ok(!self.state.lock().held.is_empty())
    }

    fn caps_lock(&self) -> Option<bool> {
        Some(self.state.lock().caps_lock)
    }

    fn check(&self) -> Result<(), Setup> {
        KeySource::access(self)
    }

    fn has_given_up(&self) -> bool {
        self.state.lock().has_given_up
    }

    fn counts_repeats(&self) -> bool {
        self.state.lock().counts_repeats
    }
}

impl Guard for FakeSource {
    fn access(&self) -> Result<(), Setup> {
        match self.state.lock().tells_lock {
            true => Ok(()),
            false => Err(Setup::LockUnknown),
        }
    }

    fn tells_fields(&self) -> bool {
        self.state.lock().field.is_some()
    }

    fn start(&mut self, reporter: Reporter) -> Result<(), Setup> {
        self.state.lock().reporter = Some(reporter);
        self.refresh();
        Ok(())
    }

    fn refresh(&mut self) {
        let locked = self.state.lock().locked;
        self.lock(locked);
    }

    fn ask_field(&mut self, ticket: u64) {
        let (reporter, field) = {
            let state = self.state.lock();
            (state.reporter.clone(), state.field)
        };
        if let (Some(reporter), Some(field)) = (reporter, field) {
            reporter.field(ticket, field);
        }
    }

    fn tells_input_methods(&self) -> bool {
        self.state.lock().composes.is_some()
    }

    fn composes(&mut self) -> Option<bool> {
        self.state.lock().composes.unwrap_or(Some(false))
    }

    fn stop(&mut self) {
        self.state.lock().reporter = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::ring;

    #[test]
    fn only_what_is_pressed_while_reading_arrives() {
        let keyboard = FakeSource::new();
        let mut source = keyboard.clone();
        let (writer, mut reader) = ring(std::thread::current()).unwrap();
        keyboard.tap(Key::A);
        KeySource::start(&mut source, writer).unwrap();
        keyboard.tap(Key::A);
        assert!(!keyboard.is_read() && reader.pop().is_none(), "paused");

        keyboard.press(Key::ShiftLeft);
        let held = source.resume().unwrap();
        assert!(held.modifiers == [Key::ShiftLeft]);
        assert!(keyboard.is_read());
        keyboard.press(Key::B);
        keyboard.click(MouseButton::Left);
        keyboard.click(MouseButton::Back);
        assert!(reader.pop() == Some(Input::key(Key::B, true)));
        assert!(reader.pop() == Some(Input::Click));
        assert!(reader.pop() == Some(Input::Side(4)));

        KeySource::stop(&mut source);
        keyboard.release(Key::B);
        assert!(reader.pop().is_none());
        assert_eq!((keyboard.starts(), keyboard.stops()), (1, 1));
    }

    #[test]
    fn held_keys_are_known_while_paused() {
        let keyboard = FakeSource::new();
        keyboard.press(Key::ControlLeft);
        keyboard.repeat(Key::ControlLeft);
        keyboard.tap_foreign(Key::A);
        assert_eq!(keyboard.any_key_down(), Ok(true));
        keyboard.release(Key::ControlLeft);
        assert_eq!(keyboard.any_key_down(), Ok(false));
    }

    #[test]
    fn a_refused_keyboard_does_not_start() {
        let mut keyboard = FakeSource::new();
        keyboard.refuse(Some(Setup::InputMonitoring));
        let (writer, _reader) = ring(std::thread::current()).unwrap();
        let started = KeySource::start(&mut keyboard, writer);
        assert_eq!(started, Err(Setup::InputMonitoring));
        assert_eq!(keyboard.starts(), 0);
    }
}
