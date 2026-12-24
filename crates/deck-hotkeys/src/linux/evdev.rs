//! Shortcuts read from `/dev/input`, for members of the `input` group.
//!
//! It works on every desktop and is the only way to get mouse buttons under Wayland, but it only
//! watches: the focused program gets the key as well.
//!
//! The kernel is asked to hand over nothing but the keys of the shortcuts and the modifiers, so
//! what the user types never reaches this process. Only a recording and
//! [`raw_events`](crate::HotkeyManager::raw_events) see every key. Devices are never grabbed,
//! except keyboards during an [exclusive](crate::CaptureOptions::exclusive) recording.

use super::sys::{self, Clock, EV_KEY, EV_SYN, KeyBits, SYN_DROPPED, Waker};
use crate::hub::{Backend, Hub, Observe};
use crate::matcher::Matcher;
use crate::router::{BackendState, Binding};
use crate::types::BackendStatus;
use crate::{BackendKind, HotkeyConfig, HotkeyError};
use deck_core::keys::{Key, MouseButton};
use deck_core::platform::PlatformError;
use deck_core::shortcut::{Shortcut, Trigger};
use parking_lot::Mutex;
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

const DIR: &str = "/dev/input";
const KIND: BackendKind = BackendKind::Evdev;

/// Which devices to read.
#[derive(Debug, Clone, Default)]
pub(super) struct Filter {
    /// Not those whose name starts with one of these.
    pub ignored: Vec<String>,
    /// Only the one with this name. For tests, which must not hear the real keyboard.
    pub only: Option<String>,
}

impl Filter {
    fn accepts(&self, name: &str) -> bool {
        match &self.only {
            Some(only) => name == only,
            None => !self
                .ignored
                .iter()
                .any(|prefix| !prefix.is_empty() && name.starts_with(prefix)),
        }
    }
}

#[derive(Default)]
struct Orders {
    stop: bool,
    /// Taken by the thread when they are new.
    bindings: Option<Vec<Binding>>,
    observe: Observe,
}

struct Worker {
    waker: Waker,
    orders: Arc<Mutex<Orders>>,
    thread: JoinHandle<()>,
}

/// The backend. Its thread starts with the first binding.
pub(super) struct Evdev {
    hub: Arc<Hub>,
    filter: Filter,
    worker: Option<Worker>,
}

impl Evdev {
    pub fn new(hub: &Arc<Hub>, config: &HotkeyConfig) -> Self {
        Self::with_filter(
            hub,
            Filter {
                ignored: config.ignored_devices.clone(),
                only: None,
            },
        )
    }

    pub fn with_filter(hub: &Arc<Hub>, filter: Filter) -> Self {
        Self {
            hub: Arc::clone(hub),
            filter,
            worker: None,
        }
    }

    fn order(&mut self, change: impl FnOnce(&mut Orders)) {
        if self.worker.is_none() {
            match self.start() {
                Ok(worker) => self.worker = Some(worker),
                Err(error) => log::error!("cannot start reading input devices: {error}"),
            }
        }
        if let Some(worker) = &self.worker {
            change(&mut worker.orders.lock());
            worker.waker.wake();
        }
    }

    fn start(&self) -> io::Result<Worker> {
        let (waker, wake) = Waker::new()?;
        let orders = Arc::new(Mutex::new(Orders::default()));
        let reader = Reader {
            hub: Arc::clone(&self.hub),
            orders: Arc::clone(&orders),
            wake,
            watch: sys::watch_dir(c"/dev/input")
                .inspect_err(|error| log::warn!("cannot watch {DIR} for new devices: {error}"))
                .ok(),
            filter: self.filter.clone(),
            devices: Vec::new(),
            matcher: Matcher::default(),
            bindings: Vec::new(),
            observe: Observe::default(),
        };
        let thread = std::thread::Builder::new()
            .name("hotkeys-evdev".to_owned())
            .spawn(move || reader.run())?;
        Ok(Worker {
            waker,
            orders,
            thread,
        })
    }
}

impl Backend for Evdev {
    fn kind(&self) -> BackendKind {
        KIND
    }

    fn supports(&self, shortcut: Shortcut) -> bool {
        code_of(shortcut.trigger).is_some()
    }

    fn apply(&mut self, bindings: Vec<Binding>, _prune: bool) {
        if self.worker.is_some() || !bindings.is_empty() {
            self.order(|orders| orders.bindings = Some(bindings));
        }
    }

    fn status(&self) -> BackendStatus {
        let access = access();
        BackendStatus {
            backend: KIND,
            available: access.is_ok(),
            message: match access {
                Ok(()) => "Reads keys and mouse buttons from the input devices.".to_owned(),
                Err(error) => error.to_string(),
            },
        }
    }

    fn can_observe(&self) -> Result<(), HotkeyError> {
        access()
    }

    fn observe(&mut self, observe: Observe) {
        if self.worker.is_some() || observe.all {
            self.order(|orders| orders.observe = observe);
        }
    }
}

impl Drop for Evdev {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.orders.lock().stop = true;
            worker.waker.wake();
            let _ = worker.thread.join();
        }
    }
}

fn code_of(trigger: Trigger) -> Option<u16> {
    match trigger {
        Trigger::Key(key) => Some(key.to_evdev()),
        Trigger::Mouse(button) => button.to_evdev(),
    }
}

fn trigger_of(code: u16) -> Option<Trigger> {
    let key = Key::from_evdev(code).map(Trigger::Key);
    key.or_else(|| MouseButton::from_evdev(code).map(Trigger::Mouse))
}

/// Whether a device has keys or buttons that a shortcut can use. Left out are gamepads, power
/// buttons and the like.
fn is_useful(keys: &KeyBits) -> bool {
    keys.codes().any(|code| trigger_of(code).is_some())
}

fn event_files() -> Vec<PathBuf> {
    let entries = fs::read_dir(DIR).into_iter().flatten().flatten();
    entries
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("event"))
        .map(|entry| entry.path())
        .collect()
}

/// Whether the input devices can be read, or what to do about it.
fn access() -> Result<(), HotkeyError> {
    let files = event_files();
    let can_read = |path: &PathBuf| {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path);
        // Desktops may open gamepads to everyone, which is no use here.
        file.is_ok_and(|file| sys::device_keys(&file).is_ok_and(|keys| is_useful(&keys)))
    };
    if files.iter().any(can_read) {
        return Ok(());
    }
    let Some(gid) = files
        .iter()
        .find_map(|path| Some(fs::metadata(path).ok()?.gid()))
    else {
        return Err(PlatformError::unsupported(
            "Reading the input devices",
            format!("there are none in {DIR}, which is normal in containers and sandboxes"),
        )
        .into());
    };
    let group_file = fs::read_to_string("/etc/group").unwrap_or_default();
    let user = std::env::var("USER").unwrap_or_default();
    Err(no_access(&group_file, gid, &user, &sys::groups()))
}

/// Explains why devices of the group `gid` cannot be read.
fn no_access(group_file: &str, gid: u32, user: &str, own_groups: &[u32]) -> HotkeyError {
    let group = group_file.lines().find_map(|line| {
        let mut fields = line.split(':');
        let (name, _, id, members) = (fields.next()?, fields.next(), fields.next()?, fields.next());
        (id.parse() == Ok(gid)).then_some((name, members.unwrap_or_default()))
    });
    let (name, members) = group.unwrap_or(("input", ""));
    let is_member = !user.is_empty() && members.split(',').any(|member| member == user);
    let warning = "Every program you run can then read your keyboard.";
    let (problem, fix) = if own_groups.contains(&gid) {
        (
            format!("The input devices cannot be read although you are in the {name:?} group"),
            format!("Check the permissions of {DIR}/event*, or whether the app is sandboxed."),
        )
    } else if is_member {
        (
            format!("You are in the {name:?} group, but not yet in this session"),
            "Log out and in again.".to_owned(),
        )
    } else {
        (
            format!("Reading keys and mouse buttons needs the {name:?} group"),
            format!("Run \"sudo usermod -aG {name} $USER\", then log out and in again. {warning}"),
        )
    };
    HotkeyError::Permission { problem, fix }
}

struct Device {
    path: PathBuf,
    file: File,
    /// The keys that are down and were asked for.
    down: BTreeSet<u16>,
    /// Never grabbed: the pointer would stop.
    is_mouse: bool,
    grabbed: bool,
}

impl Device {
    fn open(path: &Path, filter: &Filter) -> Option<Self> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)
            .ok()?;
        if !filter.accepts(&sys::device_name(&file).unwrap_or_default()) {
            return None;
        }
        let keys = sys::device_keys(&file).ok()?;
        if !is_useful(&keys) {
            return None;
        }
        if let Err(error) = sys::use_monotonic_clock(&file) {
            log::debug!("{}: no monotonic clock: {error}", path.display());
        }
        Some(Self {
            path: path.to_owned(),
            file,
            down: BTreeSet::new(),
            is_mouse: MouseButton::Left
                .to_evdev()
                .is_some_and(|code| keys.has(code)),
            grabbed: false,
        })
    }

    fn grab(&mut self, on: bool) {
        if self.grabbed != on {
            match sys::grab_device(&self.file, on) {
                Ok(()) => self.grabbed = on,
                // Closing the file ends a grab too, so this one only fails when taking it.
                Err(error) => log::debug!("cannot grab {}: {error}", self.path.display()),
            }
        }
    }
}

/// The thread's side.
struct Reader {
    hub: Arc<Hub>,
    orders: Arc<Mutex<Orders>>,
    wake: UnixStream,
    watch: Option<File>,
    filter: Filter,
    devices: Vec<Device>,
    matcher: Matcher,
    bindings: Vec<Binding>,
    observe: Observe,
}

impl Reader {
    fn run(mut self) {
        self.scan();
        loop {
            let mut files = vec![self.wake.as_fd()];
            files.extend(self.watch.as_ref().map(AsFd::as_fd));
            let first = files.len();
            files.extend(self.devices.iter().map(|device| device.file.as_fd()));
            let ready = match sys::poll(&files, None) {
                Ok(ready) => ready,
                Err(error) => {
                    let why = format!("Waiting for input failed: {error}.");
                    log::error!("{why}");
                    self.report(&BackendState::Failed(why));
                    return;
                }
            };
            // Input first: it is older than an order to stop caring about it.
            let mut gone = Vec::new();
            for index in (0..self.devices.len()).filter(|index| ready[first + index]) {
                if !self.read(index) {
                    gone.push(index);
                }
            }
            for index in gone.into_iter().rev() {
                self.unplug(index);
            }
            if first > 1 && ready[1] {
                if let Some(watch) = &self.watch {
                    sys::drain(watch);
                }
                self.scan();
            }
            if ready[0] {
                sys::drain(&self.wake);
                if !self.obey() {
                    return;
                }
            }
            if self.observe.exclusive {
                self.grab_idle_keyboards();
            }
        }
    }

    /// Takes over new orders. False to stop.
    fn obey(&mut self) -> bool {
        let (bindings, observe) = {
            let mut orders = self.orders.lock();
            if orders.stop {
                return false;
            }
            (orders.bindings.take(), orders.observe)
        };
        let new_bindings = bindings.is_some();
        if let Some(bindings) = bindings {
            let list = bindings
                .iter()
                .map(|binding| (binding.shortcut, binding.token));
            self.matcher.set_bindings(list);
            self.bindings = bindings;
        }
        if new_bindings || observe != self.observe {
            self.observe = observe;
            if !observe.exclusive {
                self.devices
                    .iter_mut()
                    .for_each(|device| device.grab(false));
            }
            for index in 0..self.devices.len() {
                self.ask_for_keys(index);
            }
        }
        if new_bindings {
            self.report_all();
        }
        true
    }

    /// The keys the kernel should report: with no binding, none at all.
    fn wanted(&self) -> KeyBits {
        if self.observe.all {
            return KeyBits::ALL;
        }
        if self.bindings.is_empty() {
            return KeyBits::NONE;
        }
        let triggers = self.bindings.iter().map(|binding| binding.shortcut.trigger);
        let modifiers = Key::all().filter(|key| key.as_modifier().is_some());
        triggers
            .chain(modifiers.map(Trigger::Key))
            .filter_map(code_of)
            .collect()
    }

    fn ask_for_keys(&mut self, index: usize) {
        let wanted = self.wanted();
        let device = &self.devices[index];
        // Kernels before 4.4 lack it and send more than needed. That is ignored here, but it is
        // not what the user was told.
        if let Err(error) = sys::mask_device(&device.file, &wanted) {
            log::warn!("{}: no event mask: {error}", device.path.display());
        }
        self.reload(index);
    }

    /// Takes over which keys are down, as events were left out or lost. That releases shortcuts
    /// but presses none.
    fn reload(&mut self, index: usize) {
        let Ok(bits) = sys::device_keys_down(&self.devices[index].file) else {
            return;
        };
        let wanted = self.wanted();
        let now: BTreeSet<u16> = bits.codes().filter(|&code| wanted.has(code)).collect();
        let before = std::mem::replace(&mut self.devices[index].down, now.clone());
        for &code in before.difference(&now) {
            self.changed(index, code, false, Instant::now());
        }
        for trigger in now.difference(&before).filter_map(|&code| trigger_of(code)) {
            self.matcher.assume_held(trigger);
        }
    }

    fn scan(&mut self) {
        let was_empty = self.devices.is_empty();
        for path in event_files() {
            if self.devices.iter().any(|device| device.path == path) {
                continue;
            }
            if let Some(device) = Device::open(&path, &self.filter) {
                log::debug!("reading {}", path.display());
                self.devices.push(device);
                self.ask_for_keys(self.devices.len() - 1);
            }
        }
        if was_empty && !self.devices.is_empty() {
            self.report_all();
        }
    }

    fn unplug(&mut self, index: usize) {
        let down = std::mem::take(&mut self.devices[index].down);
        for code in down {
            self.changed(index, code, false, Instant::now());
        }
        let device = self.devices.remove(index);
        log::debug!("{} is gone", device.path.display());
        if self.devices.is_empty() {
            self.report_all();
        }
    }

    /// Reads what a device has to say. False once it is gone.
    fn read(&mut self, index: usize) -> bool {
        loop {
            let events = match sys::read_events(&self.devices[index].file) {
                Ok(events) if events.is_empty() => return true,
                Ok(events) => events,
                Err(_) => return false,
            };
            let clock = Clock::now();
            for event in events {
                let down = &mut self.devices[index].down;
                match (event.kind, event.code, event.value) {
                    (EV_SYN, SYN_DROPPED, _) => self.reload(index),
                    (EV_KEY, code, 0) if down.remove(&code) => {
                        self.changed(index, code, false, clock.time_of(&event));
                    }
                    (EV_KEY, code, 1) if down.insert(code) => {
                        self.changed(index, code, true, clock.time_of(&event));
                    }
                    // Mostly 2, a key that repeats.
                    _ => {}
                }
            }
        }
    }

    /// A key changed on a device, whose `down` is up to date.
    fn changed(&mut self, index: usize, code: u16, down: bool, at: Instant) {
        // A keyboard and the program that remaps it can both report a key. It is down from the
        // first press to the last release.
        let elsewhere = (self.devices.iter().enumerate())
            .any(|(other, device)| other != index && device.down.contains(&code));
        let Some(trigger) = trigger_of(code) else {
            return;
        };
        if elsewhere {
            return;
        }
        let Some(hits) = self.matcher.input(trigger, down, None) else {
            return;
        };
        let taken = self.observe.all && {
            let modifiers = self.matcher.modifiers(Some(trigger));
            self.hub.observed(KIND, trigger, down, at, modifiers)
        };
        for (token, down) in hits {
            if !(taken && down) {
                self.hub.input(KIND, token, down, at);
            }
        }
    }

    /// Takes each keyboard as soon as none of its keys is down: whoever saw a key go down must see
    /// it come up.
    fn grab_idle_keyboards(&mut self) {
        for device in &mut self.devices {
            if !device.is_mouse && device.down.is_empty() {
                device.grab(true);
            }
        }
    }

    fn report_all(&self) {
        if !self.devices.is_empty() {
            self.report(&BackendState::Active(None));
            return;
        }
        let why = match access() {
            Err(error) => error.to_string(),
            Ok(()) => "No keyboard or mouse is connected.".to_owned(),
        };
        self.report(&BackendState::Failed(why));
    }

    fn report(&self, state: &BackendState) {
        for binding in &self.bindings {
            self.hub.report(KIND, binding.token, state.clone());
        }
    }
}

#[cfg(test)]
#[path = "evdev_tests.rs"]
mod tests;
