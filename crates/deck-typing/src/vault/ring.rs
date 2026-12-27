//! The way of an event from the source to the worker: a ring in [`Protected`] memory. No lock and no
//! allocation, and a slot is overwritten as soon as it is read.

use super::Code;
use super::memory::{Blank, Protected, Refused};
use crate::source::Input;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::thread::Thread;

/// How many events wait for the worker.
const SLOTS: usize = 256;

struct Ring {
    /// One [encoded](encode) event each; [`EMPTY`] after it was read.
    slots: [AtomicU32; SLOTS],
    /// How many were written, and how many of them were read. They wrap around.
    written: AtomicUsize,
    read: AtomicUsize,
    /// An event did not fit.
    overflowed: AtomicBool,
}

impl Blank for Ring {
    const BLANK: Self = Self {
        slots: [const { AtomicU32::new(EMPTY) }; SLOTS],
        written: AtomicUsize::new(0),
        read: AtomicUsize::new(0),
        overflowed: AtomicBool::new(false),
    };
}

/// A ring for one source and one worker. The source wakes `worker` for each event.
pub(crate) fn ring(worker: Thread) -> Result<(RingWriter, RingReader), Refused> {
    let ring = Arc::new(Protected::<Ring>::new()?);
    let writer = RingWriter {
        ring: ring.clone(),
        worker,
    };
    Ok((writer, RingReader(ring)))
}

/// The source's end.
pub(crate) struct RingWriter {
    ring: Arc<Protected<Ring>>,
    worker: Thread,
}

impl RingWriter {
    /// Hands an event to the worker. Takes no lock and allocates nothing, so a callback of the system
    /// may call it. If the worker is too slow, it gets [`Input::Lost`] in place of all that waits.
    pub(crate) fn push(&mut self, input: Input) {
        let ring = &**self.ring;
        let written = ring.written.load(Ordering::Relaxed);
        if written.wrapping_sub(ring.read.load(Ordering::Acquire)) < SLOTS {
            ring.slots[written % SLOTS].store(encode(input), Ordering::Relaxed);
            ring.written
                .store(written.wrapping_add(1), Ordering::Release);
        } else {
            ring.overflowed.store(true, Ordering::Release);
        }
        self.worker.unpark();
    }
}

/// The worker's end.
pub(crate) struct RingReader(Arc<Protected<Ring>>);

impl RingReader {
    /// The next event. Its slot is overwritten.
    pub(crate) fn pop(&mut self) -> Option<Input> {
        if self.0.overflowed.swap(false, Ordering::AcqRel) {
            self.clear();
            return Some(Input::Lost);
        }
        decode(self.take()?)
    }

    /// Overwrites everything that waits.
    pub(crate) fn clear(&mut self) {
        while self.take().is_some() {}
    }

    fn take(&mut self) -> Option<u32> {
        let ring = &**self.0;
        let read = ring.read.load(Ordering::Relaxed);
        if read == ring.written.load(Ordering::Acquire) {
            return None;
        }
        let slot = ring.slots[read % SLOTS].swap(EMPTY, Ordering::Relaxed);
        ring.read.store(read.wrapping_add(1), Ordering::Release);
        Some(slot)
    }
}

const EMPTY: u32 = 0;
const CLICK: u32 = 1 << 16;
const LOST: u32 = 1 << 17;
/// With the evdev code of the key in the lower 16 bits.
const KEY: u32 = 1 << 18;
const DOWN: u32 = 1 << 19;
const REPEAT: u32 = 1 << 20;
const FOREIGN: u32 = 1 << 21;
/// With the number of the button in the lower bits.
const SIDE: u32 = 1 << 22;
/// With whether it is on in the lowest bit.
const CAPS_LOCK: u32 = 1 << 23;

fn encode(input: Input) -> u32 {
    match input {
        Input::Click => CLICK,
        Input::Lost => LOST,
        Input::Side(button) => SIDE | u32::from(button),
        Input::CapsLock(on) => CAPS_LOCK | u32::from(on),
        Input::Key {
            code,
            down,
            repeat,
            foreign,
        } => {
            let flags = [(down, DOWN), (repeat, REPEAT), (foreign, FOREIGN)];
            let flags = flags.map(|(on, flag)| if on { flag } else { 0 });
            KEY | u32::from(code.0) | flags[0] | flags[1] | flags[2]
        }
    }
}

fn decode(slot: u32) -> Option<Input> {
    match slot {
        EMPTY => None,
        CLICK => Some(Input::Click),
        _ if slot & SIDE != 0 => Some(Input::Side((slot & 0xff) as u8)),
        _ if slot & CAPS_LOCK != 0 => Some(Input::CapsLock(slot & 1 != 0)),
        // A code that is no key cannot be written; if it were there, something would be lost.
        _ if slot & KEY == 0 => Some(Input::Lost),
        _ => Some(Input::Key {
            code: Code((slot & 0xffff) as u16),
            down: slot & DOWN != 0,
            repeat: slot & REPEAT != 0,
            foreign: slot & FOREIGN != 0,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::keys::Key;

    fn press(key: Key) -> Input {
        Input::key(key, true)
    }

    /// `Input` has no `Debug`, so no `assert_eq`.
    fn is_next(reader: &mut RingReader, expected: Option<Input>) -> bool {
        reader.pop() == expected
    }

    #[test]
    fn every_event_comes_out_as_it_went_in() {
        let (mut writer, mut reader) = ring(std::thread::current()).unwrap();
        assert!(is_next(&mut reader, None));
        for key in Key::all() {
            for bits in 0..8 {
                let input = Input::Key {
                    code: key.into(),
                    down: bits & 1 != 0,
                    repeat: bits & 2 != 0,
                    foreign: bits & 4 != 0,
                };
                writer.push(input);
                assert!(is_next(&mut reader, Some(input)));
            }
        }
        let others = [
            Input::Click,
            Input::Lost,
            Input::Side(16),
            Input::CapsLock(true),
            Input::CapsLock(false),
        ];
        for input in others {
            writer.push(input);
            assert!(is_next(&mut reader, Some(input)));
        }
        assert!(is_next(&mut reader, None));
    }

    #[test]
    fn a_full_ring_is_a_loss() {
        let (mut writer, mut reader) = ring(std::thread::current()).unwrap();
        for _ in 0..=SLOTS {
            writer.push(press(Key::A));
        }
        assert!(is_next(&mut reader, Some(Input::Lost)));
        assert!(is_next(&mut reader, None), "what came before is worthless");
        writer.push(press(Key::B));
        assert!(is_next(&mut reader, Some(press(Key::B))));
    }

    #[test]
    fn slots_are_overwritten_once_read() {
        let (mut writer, mut reader) = ring(std::thread::current()).unwrap();
        for _ in 0..10 {
            writer.push(press(Key::A));
        }
        reader.pop();
        reader.clear();
        let slots = &reader.0.slots;
        assert!(slots.iter().all(|it| it.load(Ordering::Relaxed) == EMPTY));
    }

    #[test]
    fn events_wake_the_worker_in_order() {
        let (ready, is_ready) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let (writer, mut reader) = ring(std::thread::current()).unwrap();
            ready.send(writer).unwrap();
            let mut expected = Key::all().cycle();
            let mut seen = 0;
            while seen < 1_000 {
                match reader.pop() {
                    Some(input) => {
                        assert!(input == press(expected.next().unwrap()));
                        seen += 1;
                    }
                    None => std::thread::park(),
                }
            }
        });
        let mut writer = is_ready.recv().unwrap();
        for (index, key) in Key::all().cycle().take(1_000).enumerate() {
            // Never more than fits.
            while index - writer.ring.read.load(Ordering::Acquire) >= SLOTS {
                std::thread::yield_now();
            }
            writer.push(press(key));
        }
        worker.join().unwrap();
    }
}
