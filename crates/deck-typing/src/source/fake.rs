use super::{Input, KeySource};
use crate::Setup;
use crate::vault::RingWriter;
use deck_core::keys::Key;
use parking_lot::Mutex;
use std::sync::Arc;

/// A keyboard that a test plays. Clones are the same keyboard. As with a real one, what is pressed
/// while the reader is paused or stopped never arrives.
#[derive(Clone, Default)]
pub struct FakeSource(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    refuses: Option<Setup>,
    ring: Option<RingWriter>,
    paused: bool,
    held: Vec<Key>,
    starts: usize,
    stops: usize,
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

impl FakeSource {
    /// A keyboard that may be read.
    pub fn new() -> Self {
        Self::default()
    }

    /// What is missing before it may be read.
    pub fn refuse(&self, setup: Option<Setup>) {
        self.0.lock().refuses = setup;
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
        let mut state = self.0.lock();
        if !foreign {
            state.held.retain(|held| *held != key);
            if down {
                state.held.push(key);
            }
        }
        state.send(Input::Key {
            key,
            down,
            repeat,
            foreign,
        });
    }

    /// Clicks a mouse button.
    pub fn click(&self) {
        self.0.lock().send(Input::Click);
    }

    /// Events get lost, as when the reader is too slow.
    pub fn lose(&self) {
        self.0.lock().send(Input::Lost);
    }

    /// Whether what is pressed now would arrive.
    pub fn is_read(&self) -> bool {
        let state = self.0.lock();
        state.ring.is_some() && !state.paused
    }

    /// How many times the reading was started.
    pub fn starts(&self) -> usize {
        self.0.lock().starts
    }

    /// How many times the reading was stopped.
    pub fn stops(&self) -> usize {
        self.0.lock().stops
    }
}

impl KeySource for FakeSource {
    fn access(&self) -> Result<(), Setup> {
        self.0.lock().refuses.clone().map_or(Ok(()), Err)
    }

    fn start(&mut self, ring: RingWriter) -> Result<(), Setup> {
        self.access()?;
        let mut state = self.0.lock();
        state.starts += 1;
        state.ring = Some(ring);
        state.paused = true;
        Ok(())
    }

    fn pause(&mut self, paused: bool) {
        self.0.lock().paused = paused;
    }

    fn stop(&mut self) {
        let mut state = self.0.lock();
        state.stops += 1;
        state.ring = None;
    }

    fn any_key_down(&self) -> Result<bool, Setup> {
        Ok(!self.0.lock().held.is_empty())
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
        let (writer, mut reader) = ring(std::thread::current());
        keyboard.tap(Key::A);
        source.start(writer).unwrap();
        keyboard.tap(Key::A);
        assert!(!keyboard.is_read() && reader.pop().is_none(), "paused");

        source.pause(false);
        assert!(keyboard.is_read());
        keyboard.press(Key::B);
        keyboard.click();
        let press = Input::Key {
            key: Key::B,
            down: true,
            repeat: false,
            foreign: false,
        };
        assert!(reader.pop() == Some(press));
        assert!(reader.pop() == Some(Input::Click));

        source.stop();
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
        let (writer, _reader) = ring(std::thread::current());
        assert_eq!(keyboard.start(writer), Err(Setup::InputMonitoring));
        assert_eq!(keyboard.starts(), 0);
    }
}
