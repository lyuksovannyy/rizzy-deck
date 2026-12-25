//! The kernel, as far as this capture needs it: finding, opening, grabbing and mirroring mice.
//!
//! Everything above this file only knows the traits, so the tests run the same threads, the same
//! bookkeeping and the same watchdog on mice that exist in memory. Nothing else in the crate opens
//! an input device.

use super::crash::Listed;
use super::desk::Hidden;
use super::device::{self, Codes, Found, Kind};
use super::router::Raw;
use crate::capture::CaptureError;
use evdev::raw_stream::RawDevice;
use evdev::uinput::VirtualDevice;
use evdev::{EventType, InputEvent, RelativeAxisCode, UinputAbsSetup};
use parking_lot::Mutex;
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl, inotify};
use std::collections::BTreeSet;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::time::{Duration, Instant, UNIX_EPOCH};

/// The input devices of a system.
pub trait Hardware: Send + Sync {
    /// Whether devices may be used at all. Asked before anything else.
    fn check(&self) -> Result<(), CaptureError>;
    /// Every pointing device.
    fn find(&self) -> Vec<Found>;
    /// Opens a mouse without grabbing it. Refuses what turns out not to be one.
    fn open(&self, path: &Path) -> io::Result<Box<dyn MouseDevice>>;
    /// The buttons that captures have left down without the desktop knowing. It outlives them.
    fn hidden(&self) -> &Mutex<Hidden>;
    /// A file that can be read when devices came or went.
    fn watch(&self) -> io::Result<OwnedFd>;
}

/// An open mouse.
pub trait MouseDevice: Send {
    /// Readable when [`read`](Self::read) has something.
    fn file(&self) -> BorrowedFd<'_>;
    /// Whether it has this relative axis.
    fn has_axis(&self, code: u16) -> bool;
    fn is_writable(&self) -> bool;
    /// What is down now. Events of buttons that were not read yet are dropped, as the kernel does:
    /// they are part of the answer.
    fn buttons(&self) -> io::Result<BTreeSet<u16>>;
    /// Asks for nothing but the buttons from now on.
    fn only_buttons(&mut self) -> io::Result<()>;
    /// The next events and when they happened, or [`WouldBlock`](io::ErrorKind::WouldBlock).
    fn read(&mut self) -> io::Result<Vec<(Raw, Instant)>>;
    /// Makes the mouse report these events, to everyone who reads it.
    fn write(&mut self, events: &[Raw]) -> io::Result<()>;
    /// A second handle to the same open file, for the guard.
    fn grab_handle(&self) -> io::Result<Box<dyn GrabHandle>>;
    /// Makes a virtual mouse with the same abilities.
    fn mirror(&self, name: &str) -> io::Result<Box<dyn MirrorDevice>>;
}

/// Grabs a mouse and lets go of it. A grab belongs to all handles of an open file, so one can end
/// it while another is being read.
pub trait GrabHandle: Send {
    fn grab(&self, on: bool) -> io::Result<()>;
    /// See [`MouseDevice::buttons`].
    fn buttons(&self) -> io::Result<BTreeSet<u16>>;
}

/// A virtual mouse.
pub trait MirrorDevice: Send {
    /// Reports these events, with a `SYN_REPORT` after them.
    fn write(&mut self, events: &[Raw]) -> io::Result<()>;
    /// A second handle, for the guard.
    fn removal(&self) -> io::Result<Box<dyn Removal>>;
}

/// Removes a virtual mouse. The kernel lets go of its buttons then.
pub trait Removal: Send {
    /// Harmless when the device is gone already.
    fn remove(&self);
}

/// The real thing.
pub struct Evdev;

impl Hardware for Evdev {
    fn check(&self) -> Result<(), CaptureError> {
        crate::capture::check_allowed()
    }

    fn find(&self) -> Vec<Found> {
        device::find()
    }

    fn open(&self, path: &Path) -> io::Result<Box<dyn MouseDevice>> {
        let device = RawDevice::open(path)?;
        // Its number may have gone to another device since it was found.
        check_kind(&device)?;
        let flags = fcntl_getfl(&device)?;
        fcntl_setfl(&device, flags | OFlags::NONBLOCK)?;
        // The clock of `Instant`, which nobody sets.
        let clock = libc::CLOCK_MONOTONIC;
        // SAFETY: the file is open, and the ioctl reads one number, which is there.
        if unsafe { libc::ioctl(device.as_raw_fd(), EVIOCSCLOCKID as _, &raw const clock) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Box::new(EvdevMouse {
            is_writable: flags.contains(OFlags::RDWR),
            device,
        }))
    }

    fn hidden(&self) -> &Mutex<Hidden> {
        static HIDDEN: Mutex<Hidden> = Mutex::new(Hidden::new());
        &HIDDEN
    }

    fn watch(&self) -> io::Result<OwnedFd> {
        let watch = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
        let news = inotify::WatchFlags::CREATE | inotify::WatchFlags::ATTRIB;
        inotify::add_watch(&watch, "/dev/input", news)?;
        Ok(watch)
    }
}

fn check_kind(device: &RawDevice) -> io::Result<()> {
    let keys = device.supported_keys().into_iter().flat_map(|it| it.iter());
    let relative = (device.supported_relative_axes().into_iter()).flat_map(|it| it.iter());
    let absolute = (device.supported_absolute_axes().into_iter()).flat_map(|it| it.iter());
    let kind = device::classify(
        device.name().unwrap_or_default(),
        &Codes::of(keys.map(|key| key.0)),
        &Codes::of(relative.map(|axis| axis.0)),
        &Codes::of(absolute.map(|axis| axis.0)),
    );
    if kind == Kind::Mouse {
        Ok(())
    } else {
        Err(io::Error::other("another device has taken its place"))
    }
}

struct EvdevMouse {
    device: RawDevice,
    is_writable: bool,
}

fn to_evdev(events: &[Raw]) -> Vec<InputEvent> {
    (events.iter())
        .map(|raw| InputEvent::new(raw.kind, raw.code, raw.value))
        .collect()
}

impl MouseDevice for EvdevMouse {
    fn file(&self) -> BorrowedFd<'_> {
        self.device.as_fd()
    }

    fn has_axis(&self, code: u16) -> bool {
        let axes = self.device.supported_relative_axes();
        axes.is_some_and(|axes| axes.contains(RelativeAxisCode(code)))
    }

    fn is_writable(&self) -> bool {
        self.is_writable
    }

    fn buttons(&self) -> io::Result<BTreeSet<u16>> {
        let state = self.device.get_key_state()?;
        Ok(state.iter().map(|key| key.0).collect())
    }

    fn only_buttons(&mut self) -> io::Result<()> {
        // The kernel's `struct input_mask`. For `EV_SYN` the codes are the types of events.
        #[repr(C)]
        struct InputMask {
            kind: u32,
            size: u32,
            codes: u64,
        }
        let kinds: u64 = 1 << EventType::SYNCHRONIZATION.0 | 1 << EventType::KEY.0;
        let mask = InputMask {
            kind: EventType::SYNCHRONIZATION.0.into(),
            size: size_of_val(&kinds) as u32,
            codes: (&raw const kinds).expose_provenance() as u64,
        };
        // SAFETY: the file is open, and the kernel reads the mask and the eight bytes it points to,
        // which live until after the call.
        if unsafe { libc::ioctl(self.device.as_raw_fd(), EVIOCSMASK as _, &raw const mask) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn read(&mut self) -> io::Result<Vec<(Raw, Instant)>> {
        let events = self.device.fetch_events()?;
        let now = Instant::now();
        let clock = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
        let clock = Duration::new(clock.tv_sec as u64, clock.tv_nsec as u32);
        Ok(events
            .map(|event| {
                let raw = Raw::new(event.event_type().0, event.code(), event.value());
                // The clock was changed to one that starts at zero.
                let time = event.timestamp().duration_since(UNIX_EPOCH);
                let age = clock.saturating_sub(time.unwrap_or(clock));
                (raw, now.checked_sub(age).unwrap_or(now))
            })
            .collect())
    }

    fn write(&mut self, events: &[Raw]) -> io::Result<()> {
        self.device.send_events(&to_evdev(events))
    }

    fn grab_handle(&self) -> io::Result<Box<dyn GrabHandle>> {
        Ok(Box::new(GrabFile {
            listed: Mutex::new(None),
            file: self.device.as_fd().try_clone_to_owned()?,
        }))
    }

    fn mirror(&self, name: &str) -> io::Result<Box<dyn MirrorDevice>> {
        let mut builder = (VirtualDevice::builder()?)
            .name(name)
            .input_id(self.device.input_id())
            .with_properties(self.device.properties())?;
        if let Some(keys) = self.device.supported_keys() {
            builder = builder.with_keys(keys)?;
        }
        if let Some(axes) = self.device.supported_relative_axes() {
            builder = builder.with_relative_axes(axes)?;
        }
        if let Some(codes) = self.device.misc_properties() {
            builder = builder.with_msc(codes)?;
        }
        if let Some(switches) = self.device.supported_switches() {
            builder = builder.with_switches(switches)?;
        }
        if self.device.supported_absolute_axes().is_some() {
            for (axis, about) in self.device.get_absinfo()? {
                builder = builder.with_absolute_axis(&UinputAbsSetup::new(axis, about))?;
            }
        }
        Ok(Box::new(UinputMirror(builder.build()?)))
    }
}

// From linux/input.h and linux/uinput.h: _IOW('E', 0x90, int), _IOW('E', 0x93, struct input_mask),
// _IOW('E', 0xa0, int), EVIOCGKEY(96) and _IO('U', 2).
pub const EVIOCGRAB: libc::c_ulong = 0x4004_4590;
const EVIOCSMASK: libc::c_ulong = 0x4010_4593;
const EVIOCSCLOCKID: libc::c_ulong = 0x4004_45a0;
const EVIOCGKEY: libc::c_ulong = 0x8060_4518;
const UI_DEV_DESTROY: libc::c_ulong = 0x5502;
/// One bit for each of the 0x300 codes.
const KEY_BYTES: usize = 96;

struct GrabFile {
    /// While it is grabbed. Before the file, as it has to go first.
    listed: Mutex<Option<Listed>>,
    file: OwnedFd,
}

impl GrabHandle for GrabFile {
    fn grab(&self, on: bool) -> io::Result<()> {
        // SAFETY: the file is open, and this ioctl takes a plain number.
        let result = unsafe {
            libc::ioctl(
                self.file.as_raw_fd(),
                EVIOCGRAB as _,
                libc::c_ulong::from(on),
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        *self.listed.lock() = on.then(|| Listed::add(self.file.as_raw_fd()));
        Ok(())
    }

    fn buttons(&self) -> io::Result<BTreeSet<u16>> {
        let mut bits = [0u8; KEY_BYTES];
        // SAFETY: the file is open, and the ioctl writes no more bytes than its number says, which
        // are there.
        if unsafe { libc::ioctl(self.file.as_raw_fd(), EVIOCGKEY as _, bits.as_mut_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let is_down = |code: &u16| bits[usize::from(code / 8)] & (1 << (code % 8)) != 0;
        Ok((0..KEY_BYTES as u16 * 8).filter(is_down).collect())
    }
}

struct UinputMirror(VirtualDevice);

impl MirrorDevice for UinputMirror {
    fn write(&mut self, events: &[Raw]) -> io::Result<()> {
        self.0.emit(&to_evdev(events))
    }

    fn removal(&self) -> io::Result<Box<dyn Removal>> {
        Ok(Box::new(UinputFile(self.0.as_fd().try_clone_to_owned()?)))
    }
}

struct UinputFile(OwnedFd);

impl Removal for UinputFile {
    fn remove(&self) {
        // SAFETY: the file is an open uinput device, and this ioctl takes no argument.
        unsafe { libc::ioctl(self.0.as_raw_fd(), UI_DEV_DESTROY as _) };
    }
}
