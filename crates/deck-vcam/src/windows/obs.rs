//! Feeds the OBS Virtual Camera: a DirectShow filter that OBS Studio installs, which shows whatever
//! is in a named piece of shared memory. OBS itself does not have to run, and must not use its
//! virtual camera at the same time.

use super::mapping::Mapping;
use super::{TimerPrecision, registry};
use crate::backend::{Negotiated, Output};
use crate::shared_memory::ObsQueue;
use crate::{BackendKind, CameraDevice, OutputFormat, Setup, VcamConfig, VcamError};
use deck_core::media::MediaClock;
use windows::core::{PCWSTR, w};

const CLSID: &str = "{A3FCE0F5-3493-419F-958A-ABA1250EC20B}";
const QUEUE: PCWSTR = w!("OBSVirtualCamVideo");

/// The filter, if it is installed and free.
pub(super) fn find() -> Result<CameraDevice, VcamError> {
    let Some(path) = registry::registered_dll(CLSID) else {
        return Err(unavailable(
            "OBS Studio's virtual camera is not installed",
            Some(Setup {
                summary: "Install OBS Studio 26 or later from https://obsproject.com with its \
                          virtual camera."
                    .to_owned(),
                ..Setup::default()
            }),
        ));
    };
    if Mapping::exists(QUEUE) {
        return Err(busy());
    }
    Ok(CameraDevice {
        name: "OBS Virtual Camera".to_owned(),
        path,
        free: Some(true),
        exclusive_caps: None,
    })
}

fn unavailable(reason: &str, setup: Option<Setup>) -> VcamError {
    VcamError::Unavailable {
        backend: BackendKind::ObsCamera,
        reason: reason.to_owned(),
        setup: setup.map(Box::new),
    }
}

fn busy() -> VcamError {
    unavailable(
        "another program uses the OBS Virtual Camera. Stop the virtual camera in OBS",
        None,
    )
}

pub(super) struct ObsCamera {
    // Before the memory it points into, so that it is gone first.
    queue: ObsQueue,
    _memory: Mapping,
    device: CameraDevice,
    negotiated: Negotiated,
    _precision: TimerPrecision,
}

impl ObsCamera {
    pub fn open(config: &VcamConfig) -> Result<Self, VcamError> {
        let mut device = find()?;
        if let Some(wanted) = &config.device
            && *wanted != device.path
        {
            let reason = format!("{} is not the OBS Virtual Camera", wanted.display());
            return Err(unavailable(&reason, None));
        }
        device.free = Some(false);
        let (width, height) = (config.width, config.height);
        let memory = Mapping::create(QUEUE, ObsQueue::size(width, height))
            .map_err(|error| VcamError::backend("cannot share memory with the camera", error))?
            .ok_or_else(busy)?;
        let interval = 10_000_000 / u64::from(config.fps);
        // SAFETY: the memory has the size asked for, is aligned to 64 KiB, and lives in the same
        // value as the queue.
        let queue = unsafe { ObsQueue::new(memory.base(), width, height, interval) };
        Ok(Self {
            queue,
            _memory: memory,
            device,
            negotiated: Negotiated {
                format: OutputFormat::Nv12,
                width,
                height,
                fps: config.fps,
            },
            _precision: TimerPrecision::new(),
        })
    }
}

impl Output for ObsCamera {
    fn kind(&self) -> BackendKind {
        BackendKind::ObsCamera
    }

    fn device(&self) -> CameraDevice {
        self.device.clone()
    }

    fn negotiated(&self) -> Negotiated {
        // The filter scales for programs that want another size.
        self.negotiated
    }

    fn consumers(&mut self) -> Result<Option<u32>, VcamError> {
        // Readers leave no trace in the queue.
        Ok(None)
    }

    fn write(&mut self, data: &[u8], _made_for: Negotiated) -> Result<(), VcamError> {
        self.queue.write(data, MediaClock::now().as_nanos() as u64);
        Ok(())
    }
}

impl Drop for ObsCamera {
    fn drop(&mut self) {
        self.queue.stop();
    }
}
