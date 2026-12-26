//! The Linux backends.
//!
//! [`uinput`] creates a keyboard, a mouse and an absolute pointer in the kernel, each when it is
//! first needed. Every compositor and X server reads them like hardware, so it is the first choice; it needs write access to
//! `/dev/uinput`, which [`uinput::UDEV_RULE`] grants. [`x11`] uses the XTEST extension and needs no
//! permission, but only reaches everything in a real X11 session.
//!
//! Neither can type characters by itself: [`text`] has the ways to do that.
//!
//! A key that belongs to a shortcut of ours goes a third way, [`exact`], which returns once the
//! desktop has handled it: the shortcut is only away for that moment.

pub(crate) mod exact;
pub mod text;
pub mod uinput;
mod us;
pub mod x11;

use super::{BackendChoice, InputSimulator, Simulator, SimulatorOptions};
use crate::error::Result;
use crate::session::Session;
use deck_core::injected::OwnInput;

/// `CLOCK_MONOTONIC` in milliseconds, cut off to the bits that desktops and X servers report.
pub(super) fn clock() -> u32 {
    let time = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    (time.tv_sec as u64)
        .wrapping_mul(1000)
        .wrapping_add(time.tv_nsec as u64 / 1_000_000) as u32
}

pub(super) fn open(options: SimulatorOptions, own: OwnInput) -> Result<Box<dyn InputSimulator>> {
    let SimulatorOptions {
        backend,
        tap_hold,
        text,
    } = options;
    let uinput = |text| -> Result<Box<dyn InputSimulator>> {
        let backend = uinput::UinputBackend::open(text, own.clone())?;
        Ok(Box::new(Simulator::new(backend, tap_hold)))
    };
    let x11 = |text| -> Result<Box<dyn InputSimulator>> {
        let backend = x11::XtestBackend::open(text, own.clone())?;
        Ok(Box::new(Simulator::new(backend, tap_hold)))
    };
    match backend {
        BackendChoice::Uinput => uinput(text),
        BackendChoice::X11 => x11(text),
        BackendChoice::Auto => uinput(text.clone()).or_else(|error| {
            if !Session::from_env().is_x11() {
                return Err(error);
            }
            log::info!("using XTEST, because uinput is not available: {error}");
            // Without uinput and without XTEST, the way to get uinput is the more useful answer.
            x11(text).map_err(|x11_error| {
                log::warn!("XTEST is not available either: {x11_error}");
                error
            })
        }),
    }
}
