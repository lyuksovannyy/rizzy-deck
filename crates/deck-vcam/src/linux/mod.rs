//! Linux: v4l2loopback devices and a PipeWire node.

mod loopback;
mod pipewire;
mod sysfs;
mod v4l2;

use crate::backend::Output;
use crate::{Availability, BackendInfo, BackendKind, VcamConfig, VcamError};
use sysfs::System;

/// v4l2loopback first: nearly every program sees it, while few take cameras from PipeWire yet.
pub(crate) const ORDER: &[BackendKind] = &[BackendKind::V4l2Loopback, BackendKind::PipeWire];
/// The backends that [`VcamConfig::device`] can be about.
pub(crate) const WITH_DEVICE: &[BackendKind] = &[BackendKind::V4l2Loopback];

pub(crate) fn list() -> Vec<BackendInfo> {
    let system = System::default();
    let name = VcamConfig::default().name;
    let loopback = BackendInfo {
        kind: BackendKind::V4l2Loopback,
        availability: match system.candidates(&name, None) {
            Ok(_) => Availability::Available,
            Err(error) => Availability::from_error(error),
        },
        devices: system.devices(),
    };
    let pipewire = BackendInfo {
        kind: BackendKind::PipeWire,
        availability: match pipewire::check() {
            Ok(()) => Availability::Available,
            Err(error) => Availability::from_error(error),
        },
        devices: Vec::new(),
    };
    vec![loopback, pipewire]
}

pub(crate) fn open(kind: BackendKind, config: &VcamConfig) -> Result<Box<dyn Output>, VcamError> {
    match kind {
        BackendKind::V4l2Loopback => Ok(Box::new(loopback::Loopback::open(
            &System::default(),
            config,
        )?)),
        BackendKind::PipeWire => Ok(Box::new(pipewire::Node::open(config)?)),
        BackendKind::MediaFoundation | BackendKind::MacCamera | BackendKind::ObsCamera => {
            Err(crate::backend::wrong_os(kind))
        }
    }
}
