//! The keyboards and mice in `/dev/input`, for members of the group that may read them.
//!
//! They are opened for reading only and never grabbed: every other program gets each key at the same
//! time, whatever happens here. What the kernel hands over goes into protected memory and from there,
//! one event at a time, into the ring.
//!
//! While the reader is paused the kernel is asked for nothing ([`sys::mask_device`]), so what is typed
//! then never reaches this process. A kernel that cannot do that gets its devices closed instead.
//!
//! The deck's own virtual devices are left out by their name.
//!
//! The logic is tested with pipes in the place of devices. Reading a real one is left to the user, see
//! `tests.rs`.

mod devices;
#[expect(unsafe_code, reason = "calls the kernel")]
mod sys;
#[cfg(test)]
mod tests;

use super::{Held, Input, KeySource};
use crate::Setup;
use crate::levels::Levels;
use crate::vault::{Code, Protected, RingWriter};
use deck_core::keys::{Key, MouseButton};
use deck_core::platform::input_devices_allowed;
use deck_layout::Layout;
use devices::{BUTTONS, LAST_KEY, Nodes, SETTLE, TOUCH, is_touchpad, is_useful, is_users, wanted};
use flume::{Receiver, Sender};
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use sys::{EV_KEY, EV_SYN, Event, Events, KeyBits, SYN_DROPPED, SYN_REPORT, Waker};

/// A touch of a touchpad that is not longer than this is a click, in microseconds.
const TAP: u64 = 200_000;
/// How long the thread may take to do what it is told. Opening many devices takes a moment.
const PATIENCE: Duration = Duration::from_secs(10);

/// The system that has the devices. Tests have another one.
trait Kernel: Send {
    /// Whether the devices may be read, or what is missing, and whether to look again soon.
    fn access(&self) -> devices::Access;
    fn files(&self) -> Vec<PathBuf>;
    /// Opens a device if it is one to read.
    fn open(&self, path: &std::path::Path) -> Option<Box<dyn Node>>;
    /// Can be read when there may be new devices.
    fn watch(&self) -> Option<File>;
}

/// An open device.
trait Node: Send {
    fn fd(&self) -> BorrowedFd<'_>;
    fn keys(&self) -> io::Result<KeyBits>;
    fn keys_down(&self) -> io::Result<KeyBits>;
    fn mask(&self, keys: &KeyBits) -> io::Result<()>;
    fn caps_lock_light(&self) -> io::Result<bool>;
}

struct System;

impl Kernel for System {
    fn access(&self) -> devices::Access {
        Nodes::system().access()
    }

    fn files(&self) -> Vec<PathBuf> {
        Nodes::system().files()
    }

    fn open(&self, path: &std::path::Path) -> Option<Box<dyn Node>> {
        // The source is not made if this is forbidden. This is the only place that opens a device, so
        // once more.
        if !input_devices_allowed() || !super::may_read_here() {
            return None;
        }
        let file = devices::open(path).ok()?;
        let name = sys::device_name(&file).ok()?;
        is_users(&name).then(|| Box::new(file) as Box<dyn Node>)
    }

    fn watch(&self) -> Option<File> {
        sys::watch_dir(c"/dev/input").ok()
    }
}

impl Node for File {
    fn fd(&self) -> BorrowedFd<'_> {
        self.as_fd()
    }

    fn keys(&self) -> io::Result<KeyBits> {
        sys::device_keys(self)
    }

    fn keys_down(&self) -> io::Result<KeyBits> {
        sys::device_keys_down(self)
    }

    fn mask(&self, keys: &KeyBits) -> io::Result<()> {
        sys::mask_device(self, keys)
    }

    fn caps_lock_light(&self) -> io::Result<bool> {
        sys::caps_lock_light(self)
    }
}

enum Order {
    Pause(Sender<()>),
    Resume(Sender<Result<Held, Setup>>),
    CatchUp(Sender<()>),
    /// Whether any key is down, and whether Caps Lock is on. Only while paused.
    Look(Sender<(bool, Option<bool>)>),
    Stop,
}

/// The source. Its thread lives from [`KeySource::start`] to [`KeySource::stop`].
#[derive(Default)]
pub(super) struct Evdev {
    thread: Option<Handle>,
    is_reading: bool,
}

struct Handle {
    orders: Sender<Order>,
    waker: Waker,
    /// How many keys are down, while it reads.
    down: Arc<AtomicUsize>,
    thread: JoinHandle<()>,
}

impl Handle {
    fn start(kernel: Box<dyn Kernel>, ring: RingWriter) -> Result<Self, Setup> {
        let refused = |error: io::Error| Setup::from_error(&error);
        let (waker, woken) = Waker::new().map_err(refused)?;
        let (orders, inbox) = flume::unbounded();
        let down = Arc::new(AtomicUsize::new(0));
        let events = Protected::new().map_err(|_| Setup::NoProtectedMemory)?;
        let reader = Reader::new(kernel, inbox, woken, ring, events, down.clone());
        let thread = std::thread::Builder::new()
            .name("typing-evdev".into())
            .spawn(move || reader.run())
            .map_err(refused)?;
        Ok(Self {
            orders,
            waker,
            down,
            thread,
        })
    }

    /// Gives an order and waits for the answer.
    fn ask<T>(&self, order: impl FnOnce(Sender<T>) -> Order) -> Option<T> {
        let (reply, answer) = flume::bounded(1);
        self.orders.send(order(reply)).ok()?;
        self.waker.wake();
        answer.recv_timeout(PATIENCE).ok()
    }

    fn stop(self) {
        let _ = self.orders.send(Order::Stop);
        self.waker.wake();
        let _ = self.thread.join();
    }
}

impl KeySource for Evdev {
    fn access(&self) -> Result<(), Setup> {
        Nodes::system().access().result
    }

    fn group(&self) -> Option<String> {
        Nodes::system().group()
    }

    fn can_press(&self) -> Result<(), Setup> {
        let Err(error) = deck_input::simulate::linux::uinput::check_access() else {
            return Ok(());
        };
        // An X server takes keys without it.
        let has = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
        let is_wayland = has("WAYLAND_DISPLAY")
            || std::env::var("XDG_SESSION_TYPE").is_ok_and(|kind| kind == "wayland");
        match has("DISPLAY") && !is_wayland {
            true => Ok(()),
            false => Err(Setup::cannot_press(&error)),
        }
    }

    fn start(&mut self, ring: RingWriter) -> Result<(), Setup> {
        self.stop();
        self.thread = Some(Handle::start(Box::new(System), ring)?);
        Ok(())
    }

    fn pause(&mut self) {
        self.is_reading = false;
        if let Some(thread) = &self.thread
            && thread.ask(Order::Pause).is_none()
        {
            // It does not answer, so nobody knows what it still does.
            self.stop();
        }
    }

    fn resume(&mut self) -> Result<Held, Setup> {
        let gone = || Setup::System("The thread that reads the keyboard has ended.".to_owned());
        let mut held = (self.thread.as_ref())
            .and_then(|thread| thread.ask(Order::Resume))
            .ok_or_else(gone)??;
        self.is_reading = true;
        // The desktop knows better than the light of the keyboard.
        held.caps_lock = desktop_caps_lock().or(held.caps_lock);
        Ok(held)
    }

    fn catch_up(&mut self) {
        if let Some(thread) = &self.thread {
            thread.ask(Order::CatchUp);
        }
    }

    fn stop(&mut self) {
        self.is_reading = false;
        if let Some(thread) = self.thread.take() {
            thread.stop();
        }
    }

    fn any_key_down(&self) -> Result<bool, Setup> {
        let gone = || Setup::System("The keyboard is not read.".to_owned());
        let thread = self.thread.as_ref().ok_or_else(gone)?;
        if self.is_reading {
            return Ok(thread.down.load(Ordering::SeqCst) > 0);
        }
        let (is_down, _) = thread.ask(Order::Look).ok_or_else(gone)?;
        Ok(is_down)
    }

    fn caps_lock(&self) -> Option<bool> {
        desktop_caps_lock()
    }

    fn levels(&self, _layouts: &Arc<[Layout]>) -> Result<Box<dyn Levels>, Setup> {
        // With the desktop's own keymap, so that its options count.
        let state = deck_input::layouts::linux::KeyState::open();
        let state = state.map_err(|_| Setup::LayoutUnknown)?;
        Ok(Box::new(state))
    }
}

/// Whether Caps Lock is on, from a desktop that tells.
fn desktop_caps_lock() -> Option<bool> {
    deck_input::layouts::linux::caps_lock().ok().flatten()
}

struct Device {
    path: PathBuf,
    node: Box<dyn Node>,
    is_touchpad: bool,
    /// The keys that are down, while it is read.
    down: Protected<KeyBits>,
    /// When it was touched.
    touched: Option<u64>,
    /// Events were lost. Until the next report, those that come are of no use.
    is_dropping: bool,
}

/// The thread's side.
struct Reader {
    kernel: Box<dyn Kernel>,
    orders: Receiver<Order>,
    woken: UnixStream,
    watch: Option<File>,
    ring: RingWriter,
    events: Protected<Events>,
    devices: Vec<Device>,
    is_reading: bool,
    down: Arc<AtomicUsize>,
    /// A device cannot be read any more, so that what is counted would be wrong.
    failed: Option<Setup>,
    /// When to look at a new device again.
    look_again: Option<Instant>,
    /// A device was closed that is to be opened again.
    is_missing: bool,
}

impl Reader {
    fn new(
        kernel: Box<dyn Kernel>,
        orders: Receiver<Order>,
        woken: UnixStream,
        ring: RingWriter,
        events: Protected<Events>,
        down: Arc<AtomicUsize>,
    ) -> Self {
        Self {
            watch: kernel.watch(),
            kernel,
            orders,
            woken,
            ring,
            events,
            devices: Vec::new(),
            is_reading: false,
            down,
            failed: None,
            look_again: None,
            is_missing: false,
        }
    }

    fn run(mut self) {
        self.scan();
        loop {
            let mut files = vec![self.woken.as_fd()];
            files.extend(self.watch.as_ref().map(AsFd::as_fd));
            let first = files.len();
            files.extend(self.devices.iter().map(|device| device.node.fd()));
            let wait = (self.look_again).map(|at| at.saturating_duration_since(Instant::now()));
            let Ok(ready) = sys::poll(&files, wait) else {
                return;
            };
            let has_news = first > 1 && ready[1];
            let is_woken = ready[0];
            // Input first: it is older than an order.
            for index in (0..self.devices.len()).rev() {
                if ready[first + index] {
                    self.read(index);
                }
            }
            if has_news && let Some(watch) = &self.watch {
                sys::drain(watch);
            }
            if has_news || self.look_again.is_some_and(|at| at <= Instant::now()) {
                self.scan();
            }
            if is_woken {
                sys::drain(&self.woken);
                if !self.obey() {
                    return;
                }
            }
        }
    }

    /// Does what was ordered. False to stop.
    fn obey(&mut self) -> bool {
        loop {
            match self.orders.try_recv() {
                Ok(Order::Pause(reply)) => {
                    self.pause();
                    let _ = reply.send(());
                }
                Ok(Order::Resume(reply)) => {
                    let _ = reply.send(self.resume());
                }
                Ok(Order::CatchUp(reply)) => {
                    for index in (0..self.devices.len()).rev() {
                        self.read(index);
                    }
                    let _ = reply.send(());
                }
                Ok(Order::Look(reply)) => {
                    let _ = reply.send(self.look());
                }
                Err(flume::TryRecvError::Empty) => return true,
                Ok(Order::Stop) | Err(flume::TryRecvError::Disconnected) => return false,
            }
        }
    }

    /// Asks the kernel for nothing, and throws away what it still has.
    fn pause(&mut self) {
        self.is_reading = false;
        let mut index = 0;
        while index < self.devices.len() {
            if self.quiet(index) {
                index += 1;
            } else {
                // Closing it is the other way to get nothing. It is opened again for the next reading.
                self.devices.remove(index);
                self.is_missing = true;
            }
        }
        self.events.wipe();
        self.down.store(0, Ordering::SeqCst);
    }

    /// False if the device cannot be kept quiet.
    fn quiet(&mut self, index: usize) -> bool {
        let device = &mut self.devices[index];
        device.down.wipe();
        device.touched = None;
        device.is_dropping = false;
        if device.node.mask(&KeyBits::NONE).is_err() {
            return false;
        }
        // The mask only counts for new events.
        let is_empty = loop {
            match self.events.read(device.node.fd()) {
                Ok(0) => break true,
                Ok(_) => {}
                Err(_) => break false,
            }
        };
        // They would stay until the next time that something is read.
        self.events.wipe();
        is_empty
    }

    fn resume(&mut self) -> Result<Held, Setup> {
        self.pause();
        // Before the scan: a device that cannot be kept quiet only stays open while it is read.
        self.is_reading = true;
        // Otherwise `watch` tells what is new, and looking takes a moment in which nothing is read.
        if self.is_missing || self.failed.is_some() || self.watch.is_none() {
            self.scan();
        }
        if let Some(setup) = self.failed.clone() {
            self.pause();
            return Err(setup);
        }
        let mut held = Held::default();
        for index in (0..self.devices.len()).rev() {
            if !self.listen(index) {
                self.devices.remove(index);
            }
        }
        for device in &self.devices {
            for key in device.down.codes().filter_map(Key::from_evdev) {
                if key.as_modifier().is_some() && !held.modifiers.contains(&key) {
                    held.modifiers.push(key);
                }
            }
            let light = device.node.caps_lock_light().ok();
            held.caps_lock = held.caps_lock.max(light);
        }
        self.count();
        Ok(held)
    }

    /// Asks a device for its events, from now on. False if it is gone.
    fn listen(&mut self, index: usize) -> bool {
        let device = &mut self.devices[index];
        // First the mask, then what is down: the question also throws away the events until then, so that
        // no key is missed or counted twice. A kernel before 4.4 has no mask and sends everything, of
        // which only the wanted ones are looked at.
        let _ = device.node.mask(&wanted());
        let Ok(down) = device.node.keys_down() else {
            return false;
        };
        *device.down = down.and(&keyboard());
        true
    }

    /// Whether a key is down, and the light of Caps Lock. Asks the kernel, as nothing is read.
    fn look(&self) -> (bool, Option<bool>) {
        let nodes = || self.devices.iter().map(|device| &device.node);
        let is_down = nodes().any(|node| {
            let down = node.keys_down();
            // If it does not answer, nobody knows.
            down.map_or(true, |down| down.and(&keyboard()) != KeyBits::NONE)
        });
        let light = nodes().filter_map(|node| node.caps_lock_light().ok()).max();
        (is_down, light)
    }

    /// Opens new devices.
    fn scan(&mut self) {
        self.is_missing = false;
        for path in self.kernel.files() {
            if self.devices.iter().any(|device| device.path == path) {
                continue;
            }
            let Some(node) = self.kernel.open(&path) else {
                continue;
            };
            let keys = node.keys().unwrap_or(KeyBits::NONE);
            if !is_useful(&keys) {
                continue;
            }
            let Ok(down) = Protected::new() else {
                self.failed = Some(Setup::NoProtectedMemory);
                self.ring.push(Input::Lost);
                return;
            };
            self.devices.push(Device {
                path,
                node,
                is_touchpad: is_touchpad(&keys),
                down,
                touched: None,
                is_dropping: false,
            });
            let index = self.devices.len() - 1;
            let is_fine = match self.is_reading {
                true => self.listen(index),
                false => self.quiet(index),
            };
            if !is_fine {
                self.devices.remove(index);
                self.is_missing = true;
            }
        }
        self.count();
        let access = self.kernel.access();
        self.look_again = access.is_settling.then(|| Instant::now() + SETTLE);
        let failed = access.result.err();
        if failed.is_some() && self.failed != failed {
            // The worker stops and hears of it when it wants to go on.
            self.ring.push(Input::Lost);
        }
        self.failed = failed;
    }

    /// Reads what a device has to say.
    fn read(&mut self, index: usize) {
        loop {
            let count = match self.events.read(self.devices[index].node.fd()) {
                Ok(0) => break,
                Ok(count) => count,
                Err(_) => {
                    // It was unplugged. Whatever it had to say is missing.
                    self.devices.remove(index);
                    self.count();
                    self.ring.push(Input::Lost);
                    break;
                }
            };
            for place in 0..count {
                let event = self.events.get(place);
                if self.is_reading {
                    self.event(index, event);
                }
            }
            self.events.wipe();
        }
    }

    fn event(&mut self, index: usize, event: Event) {
        let device = &mut self.devices[index];
        match (event.kind, event.code) {
            (EV_SYN, SYN_DROPPED) => device.is_dropping = true,
            (EV_SYN, SYN_REPORT) if device.is_dropping => {
                device.is_dropping = false;
                let down = device.node.keys_down().unwrap_or(KeyBits::NONE);
                *device.down = down.and(&keyboard());
                self.count();
                self.ring.push(Input::Lost);
            }
            _ if device.is_dropping => {}
            (EV_KEY, TOUCH) => {
                let is_click = match event.value {
                    0 => device.touched.take().is_some_and(|at| {
                        device.is_touchpad && event.time.saturating_sub(at) <= TAP
                    }),
                    _ => {
                        device.touched = Some(event.time);
                        !device.is_touchpad
                    }
                };
                if is_click {
                    self.ring.push(Input::Click);
                }
            }
            (EV_KEY, code) if BUTTONS.contains(&code) => {
                if event.value == 1 {
                    let number = MouseButton::from_evdev(code).map_or(0, MouseButton::number);
                    self.ring.push(match number {
                        // One without a number may do anything.
                        0..=3 => Input::Click,
                        number => Input::Side(number),
                    });
                }
            }
            (EV_KEY, code @ 1..=LAST_KEY) => self.key(index, code, event.value),
            _ => {}
        }
    }

    fn key(&mut self, index: usize, code: u16, value: i32) {
        let is_elsewhere = (self.devices.iter().enumerate())
            .any(|(other, device)| other != index && device.down.has(code));
        let down = &mut self.devices[index].down;
        let is_change = match value {
            0 => down.set(code, false),
            1 => down.set(code, true),
            // It repeats.
            _ => down.has(code),
        };
        // A keyboard and the program that remaps it can both report a key. It is down from the first
        // press to the last release.
        if !is_change || is_elsewhere {
            return;
        }
        match value {
            0 => self.down.fetch_sub(1, Ordering::SeqCst),
            1 => self.down.fetch_add(1, Ordering::SeqCst),
            _ => 0,
        };
        self.ring.push(Input::Key {
            code: Code::raw(code),
            down: value != 0,
            repeat: value > 1,
            foreign: false,
        });
    }

    /// Counts the keys that are down.
    fn count(&self) {
        let devices = || self.devices.iter();
        let is_down = |code: &u16| devices().any(|device| device.down.has(*code));
        let count = (1..=LAST_KEY).filter(is_down).count();
        self.down.store(count, Ordering::SeqCst);
    }
}

/// The keys without the buttons.
fn keyboard() -> KeyBits {
    (1..=LAST_KEY).collect()
}
