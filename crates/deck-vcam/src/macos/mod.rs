//! macOS: the camera that OBS Studio installs.
//!
//! Not run on this OS yet.
//!
//! macOS has no function to make a camera. Since version 13 a camera is a system extension that
//! must be inside of an app, signed with a paid developer account and an entitlement from Apple,
//! and allowed by the user in the system settings. This crate cannot provide that. OBS Studio 30 and
//! later comes with such an extension, and it takes frames from any program. The older plug-ins
//! (DAL) are refused by most programs and gone since macOS 14.1, so they are not supported.

mod ffi;
mod obs;

use crate::backend::Output;
use crate::{Availability, BackendInfo, BackendKind, VcamConfig, VcamError};

pub(crate) const ORDER: &[BackendKind] = &[BackendKind::ObsCamera];
/// There is only one camera, and it has no path.
pub(crate) const WITH_DEVICE: &[BackendKind] = ORDER;

pub(crate) fn list() -> Vec<BackendInfo> {
    let (availability, devices) = match obs::find() {
        Ok(found) => (Availability::Available, vec![found.info()]),
        Err(error) => (Availability::from_error(error), Vec::new()),
    };
    vec![BackendInfo {
        kind: BackendKind::ObsCamera,
        availability,
        devices,
    }]
}

pub(crate) fn open(kind: BackendKind, config: &VcamConfig) -> Result<Box<dyn Output>, VcamError> {
    match kind {
        BackendKind::ObsCamera => Ok(Box::new(obs::ObsCamera::open(config)?)),
        BackendKind::V4l2Loopback | BackendKind::PipeWire | BackendKind::MediaFoundation => {
            Err(crate::backend::wrong_os(kind))
        }
    }
}
