//! macOS: a camera from a system extension, ours or the one that OBS Studio installs.
//!
//! Not run on this OS yet.
//!
//! macOS has no function to make a camera. Since version 13 a camera is a system extension that
//! must be inside of an app in Applications, signed with a paid developer account and an entitlement
//! from Apple, and allowed by the user in the system settings.
//!
//! - **Ours** is the program in [`extension`]. `scripts/bundle-macos.sh` puts it into the app when
//!   it signs with such an account. The first time the camera is opened, [`activation`] asks macOS to
//!   install it, and macOS asks the user. A build without it says so. Later runs ask once each, so
//!   that an update of the app replaces the extension; the camera is then opened anew.
//! - **OBS Studio** 30 and later comes with such an extension, which takes frames from any program.
//!
//! The older plug-ins (DAL) are refused by most programs and gone since macOS 14.1, so they are not
//! supported.

mod activation;
pub mod extension;
mod ffi;
mod frames;
mod sender;

use crate::backend::Output;
use crate::reopen::Reopening;
use crate::{Availability, BackendInfo, BackendKind, VcamConfig, VcamError};
use sender::{ExtensionCamera, Found};

pub(crate) const ORDER: &[BackendKind] = &[BackendKind::MacCamera, BackendKind::ObsCamera];
/// None of the cameras has a path.
pub(crate) const WITH_DEVICE: &[BackendKind] = ORDER;

pub(crate) fn list() -> Vec<BackendInfo> {
    let info = |kind, found: Result<Found, VcamError>| {
        let (availability, devices) = match found {
            Ok(found) => (Availability::Available, vec![found.info()]),
            Err(error) => (Availability::from_error(error), Vec::new()),
        };
        BackendInfo {
            kind,
            availability,
            devices,
        }
    };
    let own = sender::find_own().ok_or_else(activation::problem);
    vec![
        info(BackendKind::MacCamera, own),
        info(BackendKind::ObsCamera, sender::find_obs()),
    ]
}

pub(crate) fn open(kind: BackendKind, config: &VcamConfig) -> Result<Box<dyn Output>, VcamError> {
    let found = match kind {
        BackendKind::MacCamera => {
            let Some(found) = sender::find_own() else {
                // Someone wants the camera now, so they know why macOS asks.
                activation::request();
                return Err(activation::problem());
            };
            // It may be from an older version of the application.
            activation::update();
            let camera = ExtensionCamera::open(found, config)?;
            let config = config.clone();
            let again = move || -> Option<Box<dyn Output>> {
                let found = sender::find_own().filter(|found| found.is_alive())?;
                match ExtensionCamera::open(found, &config) {
                    Ok(camera) => Some(Box::new(camera)),
                    Err(error) => {
                        log::debug!("the camera is there but does not open: {error}");
                        None
                    }
                }
            };
            return Ok(Box::new(Reopening::new(Box::new(camera), again)));
        }
        BackendKind::ObsCamera => sender::find_obs()?,
        BackendKind::V4l2Loopback | BackendKind::PipeWire | BackendKind::MediaFoundation => {
            return Err(crate::backend::wrong_os(kind));
        }
    };
    Ok(Box::new(ExtensionCamera::open(found, config)?))
}
