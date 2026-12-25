//! Shortcuts read from `/dev/input`, for members of the `input` group.
//!
//! It works on every desktop and is the only way to get mouse buttons under Wayland, but it only
//! watches: the focused program gets the key as well.
//!
//! The kernel is asked to hand over nothing but the keys of the shortcuts and the modifiers, so
//! what the user types never reaches this process. Only a recording and
//! [`raw_events`](crate::HotkeyManager::raw_events) see every key. Devices are never grabbed,
//! except keyboards during an [exclusive](crate::CaptureOptions::exclusive) recording.

use super::sys::{self, Clock, EV_KEY, EV_SYN, KeyBits, SYN_DROPPED};
use super::worker::{Mailbox, News, Worker};
use crate::hub::{Backend, Hub, Observe};
use crate::matcher::Matcher;
use crate::router::{BackendState, Binding};
use crate::types::BackendStatus;
use crate::{BackendKind, HotkeyConfig, HotkeyError};
use deck_core::keys::{Key, MouseButton};
use deck_core::platform::PlatformError;
use deck_core::shortcut::{Shortcut, Trigger};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

const DIR: &str = "/dev/input";
const KIND: BackendKind = BackendKind::Evdev;
const SETTLE: Duration = Duration::from_secs(2);
const NOTHING_CONNECTED: &str = "No keyboard or mouse is connected";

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

/// The backend. Its thread starts with the first binding.
pub(super) struct Evdev {
    filter: Filter,
    worker: Worker,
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
        let (for_thread, its_filter) = (Arc::clone(hub), filter.clone());
        let worker = Worker::new(hub, KIND, "hotkeys-evdev", move |mailbox| {
            Reader::new(Arc::clone(&for_thread), its_filter.clone(), mailbox).run();
        });
        Self { filter, worker }
    }
}

impl Backend for Evdev {
    fn kind(&self) -> BackendKind {
        KIND
    }

    fn supports(&self, shortcut: Shortcut) -> bool {
        code_of(shortcut.trigger).is_some()
    }

    fn apply(&mut self, bindings: Vec<Binding>, _prune: bool) -> Result<(), String> {
        self.worker.apply(bindings)
    }

    fn status(&self) -> BackendStatus {
        let access = Nodes::system().access(&self.filter).result;
        BackendStatus {
            backend: KIND,
            available: access.is_ok(),
            message: match access {
                Ok(()) => "Reads keys and mouse buttons from the input devices.".to_owned(),
                Err(error) => sentence(&error),
            },
        }
    }

    fn can_observe(&self) -> Result<(), HotkeyError> {
        Nodes::system().access(&self.filter).result
    }

    fn observe(&mut self, observe: Observe) -> Result<(), String> {
        self.worker.observe(observe)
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

/// Whether a device is a keyboard or a mouse, rather than the media or power keys of something.
/// Programs may lack access to those without any harm.
fn is_main(keys: &KeyBits) -> bool {
    /// Escape to F12 with the numpad, and F13 to F24.
    const TYPING: [std::ops::RangeInclusive<u16>; 2] = [1..=88, 183..=194];
    let click = MouseButton::Left.to_evdev();
    click.is_some_and(|code| keys.has(code)) || TYPING.into_iter().flatten().any(|c| keys.has(c))
}

fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
}

/// Where the kernel lists the input devices.
struct Nodes<'a> {
    /// The devices themselves.
    dev: &'a Path,
    /// What everyone may know about them.
    sys: &'a Path,
    /// How long udev may take to set the permissions of a new device.
    settle: Duration,
}

/// What [`Nodes::access`] found.
struct Access {
    result: Result<(), HotkeyError>,
    /// A device is so new that udev may still be setting its permissions. Look again soon.
    is_settling: bool,
}

impl Nodes<'static> {
    fn system() -> Self {
        Self {
            dev: Path::new(DIR),
            sys: Path::new("/sys/class/input"),
            settle: SETTLE,
        }
    }
}

impl Nodes<'_> {
    fn files(&self) -> Vec<PathBuf> {
        let entries = fs::read_dir(self.dev).into_iter().flatten().flatten();
        entries
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("event"))
            .map(|entry| entry.path())
            .collect()
    }

    /// The name and keys of a device, which can be read without access to it.
    fn describe(&self, path: &Path) -> Option<(String, KeyBits)> {
        let about = self.sys.join(path.file_name()?).join("device");
        let name = fs::read_to_string(about.join("name")).ok()?;
        let keys = fs::read_to_string(about.join("capabilities/key")).ok()?;
        Some((name.trim_end().to_owned(), KeyBits::parse(&keys)?))
    }

    /// Whether the input devices can be read, or what to do about it.
    ///
    /// Desktops open some devices to every program, such as gamepads that also act as a keyboard.
    /// So one that can be read says nothing about the keyboard the user types on: a single one
    /// that cannot is a problem.
    fn access(&self, filter: &Filter) -> Access {
        let files = self.files();
        let mut readable = false;
        let mut is_settling = false;
        // The groups of what cannot be read: keyboards and mice, and the rest.
        let (mut denied, mut others) = (None, None);
        for path in &files {
            let about = self.describe(path);
            if (about.as_ref()).is_some_and(|(name, _)| !filter.accepts(name)) {
                continue;
            }
            let keys = about.map(|(_, keys)| keys);
            // Closing a device takes the kernel around 10 ms, which adds up to half a second on a
            // machine with many, so none is opened unless its keys are not known otherwise.
            let answer = match keys {
                Some(keys) => sys::can_read(path).map(|()| is_useful(&keys)),
                None => open(path)
                    .map(|file| sys::device_keys(&file).is_ok_and(|keys| is_useful(&keys))),
            };
            match answer {
                Ok(useful) => readable |= useful,
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    let Ok(node) = fs::metadata(path) else {
                        continue;
                    };
                    if self.is_new(&node) {
                        is_settling = true;
                    } else if keys.is_none_or(|keys| is_main(&keys)) {
                        denied = Some(node.gid());
                    } else {
                        others = Some(node.gid());
                    }
                }
                // It was just unplugged.
                Err(_) => {}
            }
        }
        let result = match denied.or(others.filter(|_| !readable)) {
            Some(gid) => {
                let group_file = fs::read_to_string("/etc/group").unwrap_or_default();
                let user = std::env::var("USER").unwrap_or_default();
                Err(no_access(&group_file, gid, &user, &sys::groups()))
            }
            None if readable => Ok(()),
            None if files.is_empty() => Err(PlatformError::unsupported(
                "Reading the input devices",
                format!("there are none in {DIR}, which is normal in containers and sandboxes"),
            )
            .into()),
            None => Err(HotkeyError::System(NOTHING_CONNECTED.to_owned())),
        };
        Access {
            result,
            is_settling,
        }
    }

    /// Whether udev may not be done with a device: the kernel makes them for root alone.
    fn is_new(&self, node: &fs::Metadata) -> bool {
        let changed = Duration::from_secs(node.ctime().max(0).unsigned_abs());
        let age = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH + changed);
        age.is_ok_and(|age| age < self.settle)
    }
}

/// Explains why devices of the group `gid` cannot be read.
fn no_access(group_file: &str, gid: u32, user: &str, own_groups: &[u32]) -> HotkeyError {
    // What the kernel says for a group that a container does not know.
    const UNKNOWN: u32 = 65534;
    let mut lines = group_file.lines().filter(|_| gid != UNKNOWN);
    let group = lines.find_map(|line| {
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

/// The error as text that others can follow.
fn sentence(error: &HotkeyError) -> String {
    let text = error.to_string();
    format!("{}.", text.trim_end_matches('.'))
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
        let file = open(path).ok()?;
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
    mailbox: Mailbox,
    watch: Option<File>,
    filter: Filter,
    devices: Vec<Device>,
    matcher: Matcher,
    bindings: Vec<Binding>,
    observe: Observe,
    /// What the bindings were last told. `None` before the first look at the devices.
    state: Option<BackendState>,
    /// When to look at a new device again.
    look_again: Option<Instant>,
}

impl Reader {
    fn new(hub: Arc<Hub>, filter: Filter, mailbox: Mailbox) -> Self {
        Self {
            hub,
            mailbox,
            watch: sys::watch_dir(c"/dev/input")
                .inspect_err(|error| log::warn!("cannot watch {DIR} for new devices: {error}"))
                .ok(),
            filter,
            devices: Vec::new(),
            matcher: Matcher::default(),
            bindings: Vec::new(),
            observe: Observe::default(),
            state: None,
            look_again: None,
        }
    }

    fn run(mut self) {
        self.scan();
        loop {
            let mut files = vec![self.mailbox.as_fd()];
            files.extend(self.watch.as_ref().map(AsFd::as_fd));
            let first = files.len();
            files.extend(self.devices.iter().map(|device| device.file.as_fd()));
            let wait = (self.look_again).map(|at| at.saturating_duration_since(Instant::now()));
            let ready = match sys::poll(&files, wait) {
                Ok(ready) => ready,
                Err(error) => {
                    let why = format!("Waiting for input failed: {error}.");
                    self.mailbox.give_up(self.bindings, &why);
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
            let has_news = first > 1 && ready[1];
            if has_news && let Some(watch) = &self.watch {
                sys::drain(watch);
            }
            if has_news || self.look_again.is_some_and(|at| at <= Instant::now()) {
                self.scan();
            }
            if ready[0] && !self.obey() {
                return;
            }
            if self.observe.exclusive {
                self.grab_idle_keyboards();
            }
        }
    }

    /// Takes over new orders. False to stop.
    fn obey(&mut self) -> bool {
        let Some(News { bindings, observe }) = self.mailbox.read() else {
            return false;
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
        if new_bindings && let Some(state) = &self.state {
            self.report(state);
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
        for path in Nodes::system().files() {
            if self.devices.iter().any(|device| device.path == path) {
                continue;
            }
            if let Some(device) = Device::open(&path, &self.filter) {
                log::debug!("reading {}", path.display());
                self.devices.push(device);
                self.ask_for_keys(self.devices.len() - 1);
            }
        }
        self.check_access();
    }

    fn unplug(&mut self, index: usize) {
        let down = std::mem::take(&mut self.devices[index].down);
        for code in down {
            self.changed(index, code, false, Instant::now());
        }
        let device = self.devices.remove(index);
        log::debug!("{} is gone", device.path.display());
        self.check_access();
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

    /// Tells the bindings when it changes whether the devices can be read.
    fn check_access(&mut self) {
        let access = Nodes::system().access(&self.filter);
        self.look_again = access.is_settling.then(|| Instant::now() + SETTLE);
        let state = match access.result {
            Ok(()) if !self.devices.is_empty() => BackendState::Active(None),
            Ok(()) => BackendState::Failed(format!("{NOTHING_CONNECTED}.")),
            Err(error) => BackendState::Failed(sentence(&error)),
        };
        if self.state.as_ref() != Some(&state) {
            self.report(&state);
            self.state = Some(state);
        }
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
