//! With pipes in the place of devices. Only the last test opens real ones, and only if the user asks for
//! it twice.

use super::*;
use crate::vault::{RingReader, ring};
use parking_lot::Mutex;
use std::io::Write;
use std::path::Path;

/// What a device of the kernel knows.
struct Wire {
    /// The test writes here what the kernel would send.
    end: UnixStream,
    keys: KeyBits,
    down: KeyBits,
    mask: Option<KeyBits>,
    can_mask: bool,
    light: bool,
}

#[derive(Clone)]
struct Plug(Arc<Mutex<Option<Wire>>>);

/// The reader's end of it.
struct Pipe {
    end: UnixStream,
    plug: Plug,
}

impl Pipe {
    fn wire<T>(&self, ask: impl FnOnce(&mut Wire) -> T) -> io::Result<T> {
        let mut wire = self.plug.0.lock();
        wire.as_mut()
            .map(ask)
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }
}

impl Node for Pipe {
    fn fd(&self) -> BorrowedFd<'_> {
        self.end.as_fd()
    }

    fn keys(&self) -> io::Result<KeyBits> {
        self.wire(|wire| wire.keys)
    }

    fn keys_down(&self) -> io::Result<KeyBits> {
        // As the kernel does: the events that wait are gone.
        sys::drain(&self.end);
        self.wire(|wire| wire.down)
    }

    fn mask(&self, keys: &KeyBits) -> io::Result<()> {
        self.wire(|wire| {
            if wire.can_mask {
                wire.mask = Some(*keys);
                Ok(())
            } else {
                Err(io::ErrorKind::InvalidInput.into())
            }
        })?
    }

    fn caps_lock_light(&self) -> io::Result<bool> {
        self.wire(|wire| wire.light)
    }
}

/// A computer whose devices the test plugs in.
#[derive(Clone, Default)]
struct Computer(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    plugs: Vec<(PathBuf, Plug)>,
    opened: usize,
    denied: Option<Setup>,
    /// Told when something is plugged in.
    watch: Option<UnixStream>,
}

impl Kernel for Computer {
    fn access(&self) -> devices::Access {
        devices::Access {
            result: self.0.lock().denied.clone().map_or(Ok(()), Err),
            is_settling: false,
        }
    }

    fn files(&self) -> Vec<PathBuf> {
        let state = self.0.lock();
        state.plugs.iter().map(|(path, _)| path.clone()).collect()
    }

    fn open(&self, path: &Path) -> Option<Box<dyn Node>> {
        let mut state = self.0.lock();
        let (_, plug) = state.plugs.iter().find(|(it, _)| it == path)?;
        let plug = plug.clone();
        let (ours, theirs) = UnixStream::pair().unwrap();
        theirs.set_nonblocking(true).unwrap();
        plug.0.lock().as_mut()?.end = ours;
        state.opened += 1;
        Some(Box::new(Pipe { end: theirs, plug }))
    }

    fn watch(&self) -> Option<File> {
        let (ours, theirs) = UnixStream::pair().unwrap();
        theirs.set_nonblocking(true).unwrap();
        self.0.lock().watch = Some(ours);
        Some(File::from(std::os::fd::OwnedFd::from(theirs)))
    }
}

impl Computer {
    fn plug(&self, name: &str, keys: impl IntoIterator<Item = u16>) -> Plug {
        let wire = Wire {
            end: UnixStream::pair().unwrap().0,
            keys: keys.into_iter().collect(),
            down: KeyBits::NONE,
            mask: None,
            can_mask: true,
            light: false,
        };
        let plug = Plug(Arc::new(Mutex::new(Some(wire))));
        let mut state = self.0.lock();
        state.plugs.push((name.into(), plug.clone()));
        if let Some(mut watch) = state.watch.as_ref() {
            watch.write_all(&[0]).unwrap();
        }
        plug
    }

    fn unplug(&self, name: &str) {
        let mut state = self.0.lock();
        let at = state
            .plugs
            .iter()
            .position(|(path, _)| path == Path::new(name));
        let (_, plug) = state.plugs.remove(at.unwrap());
        *plug.0.lock() = None;
    }
}

impl Plug {
    fn set(&self, change: impl FnOnce(&mut Wire)) {
        change(self.0.lock().as_mut().unwrap());
    }

    fn raw(&self, kind: u16, code: u16, value: i32, millis: i64) {
        let event = libc::input_event {
            time: libc::timeval {
                tv_sec: millis / 1000,
                tv_usec: millis % 1000 * 1000,
            },
            type_: kind,
            code,
            value,
        };
        #[expect(unsafe_code, reason = "writes what the kernel would")]
        // SAFETY: plain numbers without gaps between them, read as bytes.
        let bytes: [u8; size_of::<libc::input_event>()] = unsafe { std::mem::transmute(event) };
        let wire = self.0.lock();
        (&wire.as_ref().unwrap().end).write_all(&bytes).unwrap();
    }

    /// As the kernel does it: what was not asked for is left out.
    fn send(&self, code: u16, value: i32, millis: i64) {
        self.set(|wire| {
            wire.down.set(code, value != 0);
        });
        let is_wanted = {
            let wire = self.0.lock();
            let mask = wire.as_ref().unwrap().mask;
            mask.is_none_or(|mask| mask.has(code))
        };
        if is_wanted {
            self.raw(EV_KEY, code, value, millis);
            self.raw(EV_SYN, SYN_REPORT, 0, millis);
        }
    }

    fn tap(&self, key: Key) {
        self.send(key.to_evdev(), 1, 0);
        self.send(key.to_evdev(), 0, 0);
    }
}

struct Desk {
    computer: Computer,
    source: Evdev,
    reader: RingReader,
}

const KEYBOARD: std::ops::RangeInclusive<u16> = 1..=127;

impl Desk {
    fn new(computer: Computer) -> Self {
        let (writer, reader) = ring(std::thread::current()).unwrap();
        let thread = Handle::start(Box::new(computer.clone()), writer)
            .ok()
            .unwrap();
        let source = Evdev {
            thread: Some(thread),
            is_reading: false,
        };
        Self {
            computer,
            source,
            reader,
        }
    }

    /// Without the desktop, which `KeySource::resume` asks as well.
    fn resume(&mut self) -> Result<Held, Setup> {
        let held = self.source.thread.as_ref().unwrap().ask(Order::Resume);
        self.source.is_reading = true;
        held.unwrap()
    }

    fn come(&mut self) -> Vec<Input> {
        self.source.catch_up();
        std::iter::from_fn(|| self.reader.pop()).collect()
    }
}

fn is_same(one: &[Input], other: &[Input]) -> bool {
    one == other
}

fn typed(key: Key) -> [Input; 2] {
    [Input::key(key, true), Input::key(key, false)]
}

#[test]
fn keys_come_while_it_reads_and_never_otherwise() {
    let computer = Computer::default();
    let keyboard = computer.plug("event0", KEYBOARD);
    let mut desk = Desk::new(computer);
    assert!(desk.come().is_empty());
    let mask = |plug: &Plug| plug.0.lock().as_ref().unwrap().mask.unwrap();
    assert!(mask(&keyboard) == KeyBits::NONE, "paused at first");
    keyboard.tap(Key::A);
    assert!(desk.come().is_empty());

    desk.resume().ok().unwrap();
    assert!(mask(&keyboard) == wanted());
    keyboard.tap(Key::B);
    assert!(is_same(&desk.come(), &typed(Key::B)));

    // What the kernel still has when it is paused is thrown away.
    for _ in 0..200 {
        keyboard.raw(EV_KEY, Key::C.to_evdev(), 1, 0);
    }
    desk.source.pause();
    desk.reader.clear();
    assert!(mask(&keyboard) == KeyBits::NONE);
    desk.resume().ok().unwrap();
    assert!(desk.come().is_empty());
    keyboard.tap(Key::D);
    assert!(is_same(&desk.come(), &typed(Key::D)));
    desk.source.stop();
    assert!(desk.source.any_key_down().is_err());
}

/// A keyboard that connects while nothing is read, as at the lock screen: what is typed between opening it
/// and setting its mask comes into the block for events.
#[test]
fn what_a_new_keyboard_sends_before_its_mask_is_wiped() {
    /// Its devices have already sent something when they are opened.
    struct Eager(Computer);

    impl Kernel for Eager {
        fn access(&self) -> devices::Access {
            self.0.access()
        }
        fn files(&self) -> Vec<PathBuf> {
            self.0.files()
        }
        fn open(&self, path: &Path) -> Option<Box<dyn Node>> {
            let node = self.0.open(path);
            let state = self.0.0.lock();
            for (_, plug) in &state.plugs {
                plug.raw(EV_KEY, Key::A.to_evdev(), 1, 0);
            }
            node
        }
        fn watch(&self) -> Option<File> {
            None
        }
    }

    let computer = Computer::default();
    computer.plug("event0", KEYBOARD);
    let (_waker, woken) = Waker::new().unwrap();
    let (_orders, inbox) = flume::unbounded();
    let (writer, mut events) = ring(std::thread::current()).unwrap();
    let memory = Protected::new().unwrap();
    let kernel = Box::new(Eager(computer));
    let mut reader = Reader::new(kernel, inbox, woken, writer, memory, Arc::default());
    reader.scan();
    assert!(reader.devices.len() == 1);
    assert!(reader.events.is_blank());
    assert!(events.pop().is_none());
}

#[test]
fn a_kernel_without_masks_gets_its_devices_closed() {
    let computer = Computer::default();
    let keyboard = computer.plug("event0", KEYBOARD);
    keyboard.set(|wire| wire.can_mask = false);
    let mut desk = Desk::new(computer);
    assert!(desk.come().is_empty());
    // Nobody reads the other end any more.
    let is_closed = |plug: &Plug| {
        let wire = plug.0.lock();
        let mut end = &wire.as_ref().unwrap().end;
        end.write_all(&[0; 24]).is_err()
    };
    assert!(is_closed(&keyboard));
    desk.resume().ok().unwrap();
    keyboard.tap(Key::B);
    assert!(is_same(&desk.come(), &typed(Key::B)));
    desk.source.pause();
    assert!(is_closed(&keyboard));
}

#[test]
fn held_keys_are_asked_for_when_it_begins() {
    let computer = Computer::default();
    let keyboard = computer.plug("event0", KEYBOARD);
    let mut desk = Desk::new(computer);
    desk.come();
    keyboard.send(Key::ShiftRight.to_evdev(), 1, 0);
    keyboard.send(Key::X.to_evdev(), 1, 0);
    keyboard.set(|wire| wire.light = true);
    assert!(desk.source.any_key_down() == Ok(true), "paused");
    let held = desk.resume().ok().unwrap();
    // Which other key it is stays there.
    assert!(held.modifiers == [Key::ShiftRight] && held.caps_lock == Some(true));
    assert!(desk.source.any_key_down() == Ok(true));
    keyboard.send(Key::ShiftRight.to_evdev(), 0, 0);
    desk.come();
    assert!(desk.source.any_key_down() == Ok(true));
    keyboard.send(Key::X.to_evdev(), 0, 0);
    desk.come();
    assert!(desk.source.any_key_down() == Ok(false));
}

#[test]
fn a_key_on_two_devices_counts_once() {
    let computer = Computer::default();
    let keyboard = computer.plug("event0", KEYBOARD);
    let remapped = computer.plug("event1", KEYBOARD);
    let mut desk = Desk::new(computer);
    desk.resume().ok().unwrap();
    let code = Key::A.to_evdev();
    let mut all = Vec::new();
    for (device, value) in [
        (&keyboard, 1),
        (&remapped, 1),
        (&keyboard, 0),
        (&remapped, 0),
    ] {
        device.send(code, value, 0);
        all.extend(desk.come());
        assert!(desk.source.any_key_down() == Ok(all.len() == 1));
    }
    assert!(is_same(&all, &typed(Key::A)));
}

#[test]
fn repetitions_are_marked() {
    let computer = Computer::default();
    let keyboard = computer.plug("event0", KEYBOARD);
    let mut desk = Desk::new(computer);
    desk.resume().ok().unwrap();
    keyboard.send(Key::A.to_evdev(), 1, 0);
    keyboard.send(Key::A.to_evdev(), 2, 0);
    let come = desk.come();
    assert!(come.len() == 2 && come[0] == Input::key(Key::A, true));
    assert!(matches!(
        come[1],
        Input::Key {
            repeat: true,
            down: true,
            ..
        }
    ));
}

#[test]
fn lost_events_and_lost_devices_are_told() {
    let computer = Computer::default();
    let keyboard = computer.plug("event0", KEYBOARD);
    let mut desk = Desk::new(computer);
    desk.resume().ok().unwrap();
    keyboard.raw(EV_SYN, SYN_DROPPED, 0, 0);
    // The rest of what was cut off.
    keyboard.raw(EV_KEY, Key::A.to_evdev(), 1, 0);
    keyboard.raw(EV_SYN, SYN_REPORT, 0, 0);
    assert!(is_same(&desk.come(), &[Input::Lost]));
    keyboard.tap(Key::B);
    assert!(is_same(&desk.come(), &typed(Key::B)));

    keyboard.send(Key::C.to_evdev(), 1, 0);
    desk.come();
    desk.computer.unplug("event0");
    let start = Instant::now();
    let mut come = Vec::new();
    while come.is_empty() && start.elapsed() < PATIENCE {
        come = desk.come();
    }
    assert!(is_same(&come, &[Input::Lost]));
    assert!(desk.source.any_key_down() == Ok(false));
}

#[test]
fn new_devices_are_read_as_soon_as_they_are_there() {
    let computer = Computer::default();
    let mut desk = Desk::new(computer.clone());
    desk.resume().ok().unwrap();
    let keyboard = computer.plug("event3", KEYBOARD);
    let gamepad = computer.plug("event4", 0x130..0x13f);
    let start = Instant::now();
    let is_read = |plug: &Plug| plug.0.lock().as_ref().unwrap().mask == Some(wanted());
    while !is_read(&keyboard) && start.elapsed() < PATIENCE {
        desk.come();
    }
    keyboard.tap(Key::A);
    assert!(is_same(&desk.come(), &typed(Key::A)));
    assert!(gamepad.0.lock().as_ref().unwrap().mask.is_none());

    // One that cannot be read ends it: its keys would be missing.
    let setup = Setup::NotInGroup {
        group: "input".into(),
    };
    computer.0.lock().denied = Some(setup.clone());
    computer.plug("event5", []);
    let start = Instant::now();
    let mut come = Vec::new();
    while come.is_empty() && start.elapsed() < PATIENCE {
        come = desk.come();
    }
    assert!(is_same(&come, &[Input::Lost]));
    desk.source.pause();
    assert!(desk.resume().err() == Some(setup));
}

#[test]
fn clicks_and_taps_are_told_from_movements() {
    let computer = Computer::default();
    let mouse = computer.plug("event0", BUTTONS);
    let touchpad = computer.plug("event1", [0x110, 0x145, TOUCH]);
    let touchscreen = computer.plug("event2", [TOUCH]);
    let mut desk = Desk::new(computer);
    desk.resume().ok().unwrap();
    for (device, code, expected) in [
        (&mouse, 0x110, Input::Click),
        (&mouse, 0x111, Input::Click),
        (&mouse, 0x112, Input::Click),
        (&mouse, 0x113, Input::Side(4)),
        (&mouse, 0x114, Input::Side(5)),
        (&touchpad, TOUCH, Input::Click),
        (&touchscreen, TOUCH, Input::Click),
    ] {
        device.send(code, 1, 1_000);
        device.send(code, 0, 1_150);
        assert!(is_same(&desk.come(), &[expected]));
    }
    // The pointer is moved.
    touchpad.send(TOUCH, 1, 1_000);
    touchpad.send(TOUCH, 0, 1_201);
    assert!(desk.come().is_empty());
    assert!(desk.source.any_key_down() == Ok(false), "no key");
}

/// The rule of this crate, as text: nothing here can take a key from another program.
#[test]
fn nothing_here_grabs_a_device() {
    let sources = [include_str!("sys.rs"), include_str!("mod.rs")];
    for source in sources {
        for word in ["EVIOCGRAB", "0x90"] {
            assert!(!source.contains(word));
        }
        assert!(!source.contains(".write(true)"));
    }
}

/// Reads the real keyboard and mouse for five seconds and prints how many events came, and nothing else.
#[test]
#[ignore = "reads input devices: run only when asked by the user"]
fn real_devices_can_be_read_and_paused() {
    // Being ignored is not enough: `--ignored` alone must not read anything.
    if !super::super::may_read_here() {
        panic!("set RIZZY_DECK_READ_MY_KEYS=1 to let this test read what you type");
    }
    let mut source = Evdev::default();
    source.access().unwrap();
    let (writer, mut reader) = ring(std::thread::current()).unwrap();
    source.start(writer).unwrap();
    std::thread::sleep(Duration::from_secs(1));
    assert!(reader.pop().is_none(), "paused at first");
    assert!(source.resume().is_ok());
    std::thread::sleep(Duration::from_secs(5));
    source.pause();
    let count = std::iter::from_fn(|| reader.pop()).count();
    println!("{count} events in five seconds");
    std::thread::sleep(Duration::from_secs(2));
    assert!(reader.pop().is_none(), "paused again");
    source.stop();
}
