//! Windows: the Media Foundation virtual camera of Windows 11, and the camera OBS installs.
//!
//! Not run on this OS yet.

mod component;
mod mapping;
mod media_foundation;
#[cfg(feature = "camera-source")]
pub mod media_source;
mod obs;
mod registry;

pub(crate) use media_foundation::unregistered_component;

use crate::backend::Output;
use crate::{Availability, BackendInfo, BackendKind, VcamConfig, VcamError};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};

/// Our own camera first: it has our name, and more programs see it.
pub(crate) const ORDER: &[BackendKind] = &[BackendKind::MediaFoundation, BackendKind::ObsCamera];
/// The backends that [`VcamConfig::device`] can be about.
pub(crate) const WITH_DEVICE: &[BackendKind] = &[BackendKind::ObsCamera];

pub(crate) fn list() -> Vec<BackendInfo> {
    let info = |kind, result| {
        let (availability, devices) = match result {
            Ok(devices) => (Availability::Available, devices),
            Err(error) => (Availability::from_error(error), Vec::new()),
        };
        BackendInfo {
            kind,
            availability,
            devices,
        }
    };
    vec![
        info(
            BackendKind::MediaFoundation,
            media_foundation::check().map(|()| Vec::new()),
        ),
        info(BackendKind::ObsCamera, obs::find().map(|found| vec![found])),
    ]
}

pub(crate) fn open(kind: BackendKind, config: &VcamConfig) -> Result<Box<dyn Output>, VcamError> {
    match kind {
        BackendKind::MediaFoundation => {
            Ok(Box::new(media_foundation::MediaFoundation::open(config)?))
        }
        BackendKind::ObsCamera => Ok(Box::new(obs::ObsCamera::open(config)?)),
        BackendKind::V4l2Loopback | BackendKind::PipeWire | BackendKind::MacCamera => {
            Err(crate::backend::wrong_os(kind))
        }
    }
}

/// Makes waits end on the millisecond while it exists. Normally they are up to 16 ms late, which is
/// a whole frame.
struct TimerPrecision;

impl TimerPrecision {
    fn new() -> Self {
        // SAFETY: no pointers. Balanced in `drop`.
        unsafe { timeBeginPeriod(1) };
        Self
    }
}

impl Drop for TimerPrecision {
    fn drop(&mut self) {
        // SAFETY: no pointers.
        unsafe { timeEndPeriod(1) };
    }
}
