//! Pictures in the form that Core Media IO passes between programs.

use super::ffi::*;
use crate::VcamError;
use std::ffi::c_void;
use std::ptr::{null, null_mut};

/// A counted reference to an object of Core Foundation or built on it.
pub(super) struct Owned(pub CFTypeRef);

impl Owned {
    /// Takes over the reference that a function with "create" or "copy" in its name returned.
    pub fn new(object: CFTypeRef, action: &str) -> Result<Self, VcamError> {
        if object.is_null() {
            return Err(VcamError::backend(action, "no result"));
        }
        Ok(Self(object))
    }

    /// For the functions that want it without `const`.
    pub fn mutable(&self) -> MutRef {
        self.0.cast_mut()
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: a reference of ours, given back once.
        unsafe { CFRelease(self.0) };
    }
}

pub(super) fn check(status: OSStatus, action: &str) -> Result<(), VcamError> {
    if status == 0 {
        return Ok(());
    }
    Err(VcamError::backend(action, format!("error {status}")))
}

/// Makes samples of NV12 pictures of one size.
pub(super) struct Frames {
    width: u32,
    height: u32,
    fps: u32,
    pool: Owned,
}

impl Frames {
    pub fn new(width: u32, height: u32, fps: u32) -> Result<Self, VcamError> {
        Ok(Self {
            width,
            height,
            fps,
            pool: pool(width, height)?,
        })
    }

    /// A `CMSampleBuffer` with this picture, to be shown now.
    pub fn sample(&self, data: &[u8]) -> Result<Owned, VcamError> {
        self.sample_of(&self.image(data)?)
    }

    /// Copies the frame into memory that can go to the extension's process.
    fn image(&self, data: &[u8]) -> Result<Owned, VcamError> {
        let action = "cannot make a frame for the camera";
        let mut image = null_mut();
        // SAFETY: the pool is valid, and the result is ours.
        let status =
            unsafe { CVPixelBufferPoolCreatePixelBuffer(null(), self.pool.mutable(), &mut image) };
        check(status, action)?;
        let image = Owned::new(image, action)?;
        let width = self.width as usize;
        let height = self.height as usize;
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

    fn sample_of(&self, image: &Owned) -> Result<Owned, VcamError> {
        let action = "cannot describe a frame for the camera";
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
                    timescale: self.fps as i32,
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
