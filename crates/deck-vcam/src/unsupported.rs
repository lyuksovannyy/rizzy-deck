//! Systems without any backend.

use crate::backend::Output;
use crate::{BackendInfo, BackendKind, VcamConfig, VcamError};

pub(crate) const ORDER: &[BackendKind] = &[];
pub(crate) const WITH_DEVICE: &[BackendKind] = &[];

pub(crate) fn list() -> Vec<BackendInfo> {
    Vec::new()
}

pub(crate) fn open(kind: BackendKind, _config: &VcamConfig) -> Result<Box<dyn Output>, VcamError> {
    Err(crate::backend::wrong_os(kind))
}
