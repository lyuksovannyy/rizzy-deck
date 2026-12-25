//! Feeds the camera of a system extension, ours or the one of OBS Studio, the way OBS itself does:
//! next to the stream that programs read, the camera has a second one that takes frames.
//!
//! OBS does not have to run for its camera. If it sends at the same time, both pictures alternate;
//! its extension does not tell that someone else is there.

use super::ffi::*;
use super::frames::{Frames, Owned, check};
use crate::backend::{Negotiated, Output};
use crate::camera_identity as identity;
use crate::{BackendKind, CameraDevice, OutputFormat, Setup, VcamConfig, VcamError};
use std::ffi::{CStr, c_void};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

const OBS_UID: &str = "7626645E-4425-469E-9D8B-97E0FA59AC75";
/// The first stream is the one that programs read.
const SINK: usize = 1;
const CHECK_INTERVAL: Duration = Duration::from_secs(1);

const fn global(selector: u32) -> PropertyAddress {
    PropertyAddress {
        selector,
        scope: kCMIOObjectPropertyScopeGlobal,
        element: kCMIOObjectPropertyElementMain,
    }
}

/// A property that is a list of objects. Empty if the object does not have it.
fn objects(owner: ObjectId, selector: u32) -> Vec<ObjectId> {
    let address = global(selector);
    let mut size = 0;
    // SAFETY: all pointers are valid for the call.
    let status = unsafe { CMIOObjectGetPropertyDataSize(owner, &address, 0, null(), &mut size) };
    if status != 0 {
        return Vec::new();
    }
    let mut list = vec![0; size as usize / size_of::<ObjectId>()];
    let size = size_of_val(list.as_slice()) as u32;
    let mut used = 0;
    // SAFETY: the list has `size` bytes, and any bytes are valid numbers.
    let status = unsafe {
        let data = list.as_mut_ptr().cast();
        CMIOObjectGetPropertyData(owner, &address, 0, null(), size, &mut used, data)
    };
    if status != 0 {
        return Vec::new();
    }
    list.truncate(used as usize / size_of::<ObjectId>());
    list
}

fn uid(device: ObjectId) -> Option<String> {
    let mut string: CFTypeRef = null();
    let size = size_of::<CFTypeRef>() as u32;
    let mut used = 0;
    let mut text = [0; 128];
    // SAFETY: the property is a string that the caller has to release. The buffer has the size that
    // is given, and has a zero at the end on success.
    unsafe {
        let status = CMIOObjectGetPropertyData(
            device,
            &global(kCMIODevicePropertyDeviceUID),
            0,
            null(),
            size,
            &mut used,
            (&raw mut string).cast(),
        );
        if status != 0 || string.is_null() {
            return None;
        }
        let string = Owned(string);
        let size = text.len() as isize;
        if CFStringGetCString(string.0, text.as_mut_ptr(), size, kCFStringEncodingUTF8) == 0 {
            return None;
        }
        Some(CStr::from_ptr(text.as_ptr()).to_str().ok()?.to_owned())
    }
}

fn is_alive(device: ObjectId) -> bool {
    let mut alive = 0u32;
    let mut used = 0;
    // SAFETY: the property is a number of this size.
    let status = unsafe {
        CMIOObjectGetPropertyData(
            device,
            &global(kCMIODevicePropertyDeviceIsAlive),
            0,
            null(),
            size_of::<u32>() as u32,
            &mut used,
            (&raw mut alive).cast(),
        )
    };
    status == 0 && alive != 0
}

/// The camera and its stream for frames.
#[derive(Clone, Copy)]
pub(super) struct Found {
    kind: BackendKind,
    device: ObjectId,
    sink: ObjectId,
}

impl Found {
    /// Whether it can be used. One that is being replaced stays in the list for a moment.
    pub fn is_alive(self) -> bool {
        is_alive(self.device)
    }

    pub fn info(self) -> CameraDevice {
        CameraDevice {
            name: match self.kind {
                BackendKind::MacCamera => identity::NAME.to_owned(),
                _ => "OBS Virtual Camera".to_owned(),
            },
            path: PathBuf::new(),
            free: None,
            exclusive_caps: None,
        }
    }
}

fn look_up(kind: BackendKind, wanted: &str) -> Option<Found> {
    let device = objects(kCMIOObjectSystemObject, kCMIOHardwarePropertyDevices)
        .into_iter()
        .find(|device| uid(*device).is_some_and(|uid| uid.eq_ignore_ascii_case(wanted)))?;
    let sink = *objects(device, kCMIODevicePropertyStreams).get(SINK)?;
    Some(Found { kind, device, sink })
}

/// Our own camera, if its extension runs.
pub(super) fn find_own() -> Option<Found> {
    look_up(BackendKind::MacCamera, identity::DEVICE_ID)
}

pub(super) fn find_obs() -> Result<Found, VcamError> {
    look_up(BackendKind::ObsCamera, OBS_UID).ok_or_else(|| VcamError::Unavailable {
        backend: BackendKind::ObsCamera,
        reason: "the camera extension of OBS Studio is not active".to_owned(),
        setup: Some(Box::new(Setup {
            summary: "On macOS 13 or later, install OBS Studio 30 or later from \
                      https://obsproject.com into Applications, click Start Virtual Camera in it, \
                      allow the extension in the system settings, and stop the camera in OBS again."
                .to_owned(),
            ..Setup::default()
        })),
    })
}

/// Called when the extension took a frame. There is nothing to do: a full queue is noticed when
/// the next frame comes.
extern "C" fn queue_altered(_stream: ObjectId, _token: *mut c_void, _context: *mut c_void) {}

pub(super) struct ExtensionCamera {
    found: Found,
    queue: Owned,
    frames: Frames,
    negotiated: Negotiated,
    checked: Instant,
}

impl ExtensionCamera {
    pub fn open(found: Found, config: &VcamConfig) -> Result<Self, VcamError> {
        let (width, height, fps) = match found.kind {
            // Other programs were promised pictures of this size.
            BackendKind::MacCamera => {
                let (width, height) = identity::SIZE;
                (width, height, config.fps.min(identity::MAX_FPS))
            }
            _ => (config.width, config.height, config.fps),
        };
        let negotiated = Negotiated {
            format: OutputFormat::Nv12,
            width,
            height,
            fps,
        };
        let frames = Frames::new(width, height, fps)?;
        let mut queue = null_mut();
        // SAFETY: the callback has the right type and needs no context; the result is ours.
        let status =
            unsafe { CMIOStreamCopyBufferQueue(found.sink, queue_altered, null_mut(), &mut queue) };
        let action = "cannot get the frame queue of the camera";
        check(status, action)?;
        let queue = Owned::new(queue, action)?;
        // SAFETY: objects of the system.
        let status = unsafe { CMIODeviceStartStream(found.device, found.sink) };
        check(status, "cannot start the camera")?;
        Ok(Self {
            found,
            queue,
            frames,
            negotiated,
            checked: Instant::now(),
        })
    }
}

impl Output for ExtensionCamera {
    fn kind(&self) -> BackendKind {
        self.found.kind
    }

    fn device(&self) -> CameraDevice {
        self.found.info()
    }

    fn negotiated(&self) -> Negotiated {
        self.negotiated
    }

    fn consumers(&mut self) -> Result<Option<u32>, VcamError> {
        let now = Instant::now();
        if now - self.checked >= CHECK_INTERVAL {
            self.checked = now;
            if !is_alive(self.found.device) {
                return Err(VcamError::backend(
                    "the camera is gone",
                    "its extension was removed or replaced",
                ));
            }
        }
        // The system only tells whether anyone uses the camera, which we do ourselves.
        Ok(None)
    }

    fn write(&mut self, data: &[u8], _made_for: Negotiated) -> Result<(), VcamError> {
        let sample = self.frames.sample(data)?;
        // SAFETY: both are valid. If it works, the extension's side of the queue releases the sample.
        match unsafe { CMSimpleQueueEnqueue(self.queue.mutable(), sample.0) } {
            0 => {
                std::mem::forget(sample);
                Ok(())
            }
            // The extension has not taken the last one yet, so this one is dropped.
            status if status == kCMSimpleQueueError_QueueIsFull => Ok(()),
            status => check(status, "cannot send a frame to the camera"),
        }
    }
}

impl Drop for ExtensionCamera {
    fn drop(&mut self) {
        // SAFETY: objects of the system; started in `open`.
        let status = unsafe { CMIODeviceStopStream(self.found.device, self.found.sink) };
        if status != 0 {
            log::warn!("the camera did not stop: error {status}");
        }
    }
}
