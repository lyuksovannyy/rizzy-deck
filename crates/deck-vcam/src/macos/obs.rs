//! Feeds the camera extension of OBS Studio, the way OBS itself does: next to the stream that
//! programs read, its camera has a second one that takes frames from any program.
//!
//! OBS does not have to run. If it sends to its camera at the same time, both pictures alternate;
//! the extension does not tell that someone else is there.

use super::ffi::*;
use crate::backend::{Negotiated, Output};
use crate::{BackendKind, CameraDevice, OutputFormat, Setup, VcamConfig, VcamError};
use std::ffi::{CStr, c_void};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

const DEVICE_UID: &str = "7626645E-4425-469E-9D8B-97E0FA59AC75";
/// The first stream is the one that programs read.
const SINK: usize = 1;
const CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// A counted reference to an object of Core Foundation or built on it.
struct Owned(CFTypeRef);

impl Owned {
    /// Takes over the reference that a function with "create" or "copy" in its name returned.
    fn new(object: CFTypeRef, action: &str) -> Result<Self, VcamError> {
        if object.is_null() {
            return Err(VcamError::backend(action, "no result"));
        }
        Ok(Self(object))
    }

    /// For the functions that want it without `const`.
    fn mutable(&self) -> MutRef {
        self.0.cast_mut()
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: a reference of ours, given back once.
        unsafe { CFRelease(self.0) };
    }
}

fn check(status: OSStatus, action: &str) -> Result<(), VcamError> {
    if status == 0 {
        return Ok(());
    }
    Err(VcamError::backend(action, format!("error {status}")))
}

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
    device: ObjectId,
    sink: ObjectId,
}

impl Found {
    pub fn info(self) -> CameraDevice {
        CameraDevice {
            name: "OBS Virtual Camera".to_owned(),
            path: PathBuf::new(),
            free: None,
            exclusive_caps: None,
        }
    }
}

pub(super) fn find() -> Result<Found, VcamError> {
    let device = objects(kCMIOObjectSystemObject, kCMIOHardwarePropertyDevices)
        .into_iter()
        .find(|device| uid(*device).is_some_and(|uid| uid.eq_ignore_ascii_case(DEVICE_UID)));
    let sink = device.and_then(|device| {
        let streams = objects(device, kCMIODevicePropertyStreams);
        Some(Found {
            device,
            sink: *streams.get(SINK)?,
        })
    });
    sink.ok_or_else(|| VcamError::Unavailable {
        backend: BackendKind::ObsCamera,
        reason: "the camera extension of OBS Studio is not active. macOS only allows cameras from \
                 signed system extensions, and rizzy-deck has none of its own"
            .to_owned(),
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

pub(super) struct ObsCamera {
    found: Found,
    queue: Owned,
    pool: Owned,
    negotiated: Negotiated,
    checked: Instant,
}

impl ObsCamera {
    pub fn open(config: &VcamConfig) -> Result<Self, VcamError> {
        let found = find()?;
        let negotiated = Negotiated {
            format: OutputFormat::Nv12,
            width: config.width,
            height: config.height,
            fps: config.fps,
        };
        let pool = pool(config.width, config.height)?;
        let mut queue = null_mut();
        // SAFETY: the callback has the right type and needs no context; the result is ours.
        let status =
            unsafe { CMIOStreamCopyBufferQueue(found.sink, queue_altered, null_mut(), &mut queue) };
        let action = "cannot get the frame queue of the OBS camera";
        check(status, action)?;
        let queue = Owned::new(queue, action)?;
        // SAFETY: objects of the system.
        let status = unsafe { CMIODeviceStartStream(found.device, found.sink) };
        check(status, "cannot start the OBS camera")?;
        Ok(Self {
            found,
            queue,
            pool,
            negotiated,
            checked: Instant::now(),
        })
    }

    /// Copies the frame into memory that can go to the extension's process.
    fn image(&self, data: &[u8]) -> Result<Owned, VcamError> {
        let action = "cannot make a frame for the OBS camera";
        let mut image = null_mut();
        // SAFETY: the pool is valid, and the result is ours.
        let status =
            unsafe { CVPixelBufferPoolCreatePixelBuffer(null(), self.pool.mutable(), &mut image) };
        check(status, action)?;
        let image = Owned::new(image, action)?;
        let width = self.negotiated.width as usize;
        let height = self.negotiated.height as usize;
        let (luma, chroma) = data
            .split_at_checked(width * height)
            .ok_or(VcamError::Internal("a frame of a wrong size"))?;
        // SAFETY: the image has the two planes of NV12 at this size, with at least `width` bytes per
        // row, and they are only written while it is locked. The attachments are constants.
        unsafe {
            check(CVPixelBufferLockBaseAddress(image.mutable(), 0), action)?;
            for (plane, (data, rows)) in [(luma, height), (chroma, height / 2)]
                .into_iter()
                .enumerate()
            {
                let base = CVPixelBufferGetBaseAddressOfPlane(image.mutable(), plane).cast::<u8>();
                let stride = CVPixelBufferGetBytesPerRowOfPlane(image.mutable(), plane);
                if base.is_null() || stride < width {
                    continue;
                }
                for (row, line) in data.chunks_exact(width).take(rows).enumerate() {
                    std::ptr::copy_nonoverlapping(line.as_ptr(), base.add(row * stride), width);
                }
            }
            check(CVPixelBufferUnlockBaseAddress(image.mutable(), 0), action)?;
            for (key, value) in [
                (
                    kCVImageBufferYCbCrMatrixKey,
                    kCVImageBufferYCbCrMatrix_ITU_R_709_2,
                ),
                (
                    kCVImageBufferColorPrimariesKey,
                    kCVImageBufferColorPrimaries_ITU_R_709_2,
                ),
                (
                    kCVImageBufferTransferFunctionKey,
                    kCVImageBufferTransferFunction_ITU_R_709_2,
                ),
            ] {
                let mode = kCVAttachmentMode_ShouldPropagate;
                CVBufferSetAttachment(image.mutable(), key, value, mode);
            }
        }
        Ok(image)
    }

    fn sample(&self, image: &Owned) -> Result<Owned, VcamError> {
        let action = "cannot describe a frame for the OBS camera";
        let mut description = null();
        let mut sample = null();
        // SAFETY: all objects are valid, results are ours, and the timing outlives the call. The
        // data is ready, so no callback is needed.
        unsafe {
            let status = CMVideoFormatDescriptionCreateForImageBuffer(
                null(),
                image.mutable(),
                &mut description,
            );
            check(status, action)?;
            let description = Owned::new(description, action)?;
            let timing = SampleTiming {
                duration: Time {
                    value: 1,
                    timescale: self.negotiated.fps as i32,
                    flags: kCMTimeFlags_Valid,
                    epoch: 0,
                },
                presentation: CMClockGetTime(CMClockGetHostTimeClock()),
                decode: Time {
                    value: 0,
                    timescale: 0,
                    flags: 0,
                    epoch: 0,
                },
            };
            let status = CMSampleBufferCreateForImageBuffer(
                null(),
                image.mutable(),
                1,
                null(),
                null_mut(),
                description.0,
                &timing,
                &mut sample,
            );
            check(status, action)?;
        }
        Owned::new(sample, action)
    }
}

/// Images that can be passed to another process.
fn pool(width: u32, height: u32) -> Result<Owned, VcamError> {
    let action = "cannot make frame memory";
    let number = |value: u32| {
        // SAFETY: the type matches the value, which is copied.
        let number = unsafe {
            CFNumberCreate(
                null(),
                kCFNumberSInt32Type,
                (&raw const value).cast::<c_void>(),
            )
        };
        Owned::new(number, action)
    };
    let dictionary = |keys: &[CFTypeRef], values: &[CFTypeRef]| {
        let count = keys.len().min(values.len()) as isize;
        // SAFETY: both lists have `count` valid objects, which the dictionary retains.
        let dictionary = unsafe {
            CFDictionaryCreate(
                null(),
                keys.as_ptr(),
                values.as_ptr(),
                count,
                &raw const kCFTypeDictionaryKeyCallBacks,
                &raw const kCFTypeDictionaryValueCallBacks,
            )
        };
        Owned::new(dictionary, action)
    };
    let format = number(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange)?;
    let (width, height) = (number(width)?, number(height)?);
    let surface = dictionary(&[], &[])?;
    // SAFETY: constants of the system.
    let keys = unsafe {
        [
            kCVPixelBufferPixelFormatTypeKey,
            kCVPixelBufferWidthKey,
            kCVPixelBufferHeightKey,
            kCVPixelBufferIOSurfacePropertiesKey,
        ]
    };
    let attributes = dictionary(&keys, &[format.0, width.0, height.0, surface.0])?;
    let mut pool = null_mut();
    // SAFETY: the attributes are valid, and the result is ours.
    let status = unsafe { CVPixelBufferPoolCreate(null(), null(), attributes.0, &mut pool) };
    check(status, action)?;
    Owned::new(pool, action)
}

impl Output for ObsCamera {
    fn kind(&self) -> BackendKind {
        BackendKind::ObsCamera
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
                    "the OBS camera is gone",
                    "its extension was removed or replaced",
                ));
            }
        }
        // The system only tells whether anyone uses the camera, which we do ourselves.
        Ok(None)
    }

    fn write(&mut self, data: &[u8], _made_for: Negotiated) -> Result<(), VcamError> {
        let sample = self.sample(&self.image(data)?)?;
        // SAFETY: both are valid. If it works, the extension's side of the queue releases the sample.
        match unsafe { CMSimpleQueueEnqueue(self.queue.mutable(), sample.0) } {
            0 => {
                std::mem::forget(sample);
                Ok(())
            }
            // The extension has not taken the last one yet, so this one is dropped.
            status if status == kCMSimpleQueueError_QueueIsFull => Ok(()),
            status => check(status, "cannot send a frame to the OBS camera"),
        }
    }
}

impl Drop for ObsCamera {
    fn drop(&mut self) {
        // SAFETY: objects of the system; started in `open`.
        let status = unsafe { CMIODeviceStopStream(self.found.device, self.found.sink) };
        if status != 0 {
            log::warn!("the OBS camera did not stop: error {status}");
        }
    }
}
