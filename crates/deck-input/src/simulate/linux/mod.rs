//! The Linux backends.
//!
//! [`uinput`] creates a keyboard, a mouse and an absolute pointer in the kernel, each when it is
//! first needed. Every compositor and X server reads them like hardware, so it is the first choice; it needs write access to
//! `/dev/uinput`, which [`uinput::UDEV_RULE`] grants. [`x11`] uses the XTEST extension and needs no
//! permission, but only reaches everything in a real X11 session.
//!
//! Neither can type characters by itself: [`text`] has the ways to do that.

pub mod text;
pub mod uinput;
mod us;
pub mod x11;

use super::{BackendChoice, InputSimulator, Simulator, SimulatorOptions};
use crate::error::Result;
use crate::session::Session;

pub(super) fn open(options: SimulatorOptions) -> Result<Box<dyn InputSimulator>> {
    let SimulatorOptions {
        backend,
        tap_hold,
        text,
    } = options;
    let uinput = |text| -> Result<Box<dyn InputSimulator>> {
        let backend = uinput::UinputBackend::open(text)?;
        Ok(Box::new(Simulator::new(backend, tap_hold)))
    };
    let x11 = |text| -> Result<Box<dyn InputSimulator>> {
        let backend = x11::XtestBackend::open(text)?;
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
