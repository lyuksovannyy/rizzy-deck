//! The kernel, as far as this capture needs it: finding, opening, grabbing and mirroring mice.
//!
//! Everything above this file only knows the traits, so the tests run the same threads, the same
//! bookkeeping and the same watchdog on mice that exist in memory. Nothing else in the crate opens
//! an input device.

use super::device::{self, Found};
use super::router::Raw;
use crate::capture::CaptureError;
use evdev::raw_stream::RawDevice;
use evdev::uinput::VirtualDevice;
use evdev::{InputEvent, RelativeAxisCode};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl, inotify};
use std::collections::BTreeSet;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::time::SystemTime;

/// The input devices of a system.
pub trait Hardware: Send + Sync {
    /// Whether devices may be used at all. Asked before anything else.
    fn check(&self) -> Result<(), CaptureError>;
    /// Every pointing device.
    fn find(&self) -> Vec<Found>;
    /// Opens a mouse without grabbing it.
    fn open(&self, path: &Path) -> io::Result<Box<dyn MouseDevice>>;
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
    /// What is down now.
    fn buttons(&self) -> io::Result<BTreeSet<u16>>;
    /// The next events, or [`WouldBlock`](io::ErrorKind::WouldBlock).
    fn read(&mut self) -> io::Result<Vec<(Raw, SystemTime)>>;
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
        let flags = fcntl_getfl(&device)?;
        fcntl_setfl(&device, flags | OFlags::NONBLOCK)?;
        Ok(Box::new(EvdevMouse {
            is_writable: flags.contains(OFlags::RDWR),
            device,
        }))
    }

    fn watch(&self) -> io::Result<OwnedFd> {
        let watch = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
        let news = inotify::WatchFlags::CREATE | inotify::WatchFlags::ATTRIB;
        inotify::add_watch(&watch, "/dev/input", news)?;
        Ok(watch)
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

    fn read(&mut self) -> io::Result<Vec<(Raw, SystemTime)>> {
        let events = self.device.fetch_events()?;
        Ok(events
            .map(|event| {
                let raw = Raw::new(event.event_type().0, event.code(), event.value());
                (raw, event.timestamp())
            })
            .collect())
    }

    fn write(&mut self, events: &[Raw]) -> io::Result<()> {
        self.device.send_events(&to_evdev(events))
    }

    fn grab_handle(&self) -> io::Result<Box<dyn GrabHandle>> {
        Ok(Box::new(GrabFile(
            self.device.as_fd().try_clone_to_owned()?,
        )))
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
        Ok(Box::new(UinputMirror(builder.build()?)))
    }
}

// From linux/input.h and linux/uinput.h: _IOW('E', 0x90, int) and _IO('U', 2).
const EVIOCGRAB: libc::c_ulong = 0x4004_4590;
const UI_DEV_DESTROY: libc::c_ulong = 0x5502;

struct GrabFile(OwnedFd);

impl GrabHandle for GrabFile {
    fn grab(&self, on: bool) -> io::Result<()> {
        // SAFETY: the file is open, and this ioctl takes a plain number.
        let result =
            unsafe { libc::ioctl(self.0.as_raw_fd(), EVIOCGRAB as _, libc::c_ulong::from(on)) };
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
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
