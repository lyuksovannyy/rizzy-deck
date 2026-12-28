//! macOS: ScreenCaptureKit for displays and windows, AVFoundation for cameras.
//!
//! Not run on this OS yet; it is checked by the compiler only.
//!
//! Needs macOS 14.2, like the whole application: `deck-audio` links to functions that are new there.
//! ScreenCaptureKit itself is older. The frameworks call back on dispatch
//! queues of their own. The callbacks only pass the newest pixel buffer on; the capture thread
//! does the rest, so that a slow conversion never holds a queue of the OS.
//!
//! A bundled application must have `NSCameraUsageDescription` in its `Info.plist`, or macOS ends
//! the process when it asks for the camera. Screen recording needs no entry.

mod av_foundation;
mod screen_capture_kit;

use crate::convert::{Crop, Layout, RawImage};
use crate::error::CaptureError;
use crate::ffmpeg::FfmpegInput;
use crate::source::{CaptureOptions, Size, SourceListing, SourceSpec};
use crate::still::{Still, StillRequest};
use crate::stream::{CaptureStream, Sink, pts_from};
use crate::{Platform, unsupported};
use objc2_core_foundation::CFRetained;
use objc2_core_media::{CMClock, CMTime};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelFormatType_32BGRA, kCVReturnSuccess,
};
use objc2_foundation::NSError;
use std::time::Duration;

pub(crate) struct MacPlatform;

impl Platform for MacPlatform {
    fn sources(&self) -> SourceListing {
        let mut listing = SourceListing::default();
        listing.add(screen_capture_kit::sources());
        listing.add_cameras(av_foundation::cameras());
        listing
    }

    fn open(
        &self,
        spec: &SourceSpec,
        options: &CaptureOptions,
    ) -> Result<CaptureStream, CaptureError> {
        match spec {
            SourceSpec::Display { id } => screen_capture_kit::open_display(id, options),
            SourceSpec::Window { id, app, title } => {
                screen_capture_kit::open_window(id, app, title, options)
            }
            SourceSpec::Camera { id } => av_foundation::open(id, options),
            _ => Err(unsupported("this kind of source")),
        }
    }

    fn ffmpeg_input(
        &self,
        spec: &SourceSpec,
        options: &CaptureOptions,
    ) -> Result<FfmpegInput, CaptureError> {
        match spec {
            SourceSpec::Display { id } => screen_capture_kit::ffmpeg_input(id),
            SourceSpec::Window { .. } => Err(unsupported("capturing one window with ffmpeg")),
            SourceSpec::Camera { id } => av_foundation::ffmpeg_input(id, options),
            _ => Err(unsupported("this kind of source")),
        }
    }

    fn can_take_still(&self) -> Result<(), CaptureError> {
        Ok(())
    }

    fn still(&self, request: &StillRequest, timeout: Duration) -> Result<Still, CaptureError> {
        screen_capture_kit::still(request, timeout)
    }
}

/// Lets a value go from a callback of the OS to the thread that waits for it.
struct Handover<T>(T);

// SAFETY: private to this module tree, which uses it for two things only: immutable snapshots
// (`SCShareableContent`), and pixel buffers, whose reference count is atomic and whose memory is
// locked before it is read. The sending side keeps no reference to either.
unsafe impl<T> Send for Handover<T> {}

/// A picture and when it was taken, by the host clock.
struct Picture {
    buffer: Handover<CFRetained<CVPixelBuffer>>,
    taken: Duration,
}

impl Picture {
    /// Converts the picture and sends it to the consumer.
    fn send(
        &self,
        layout: Layout,
        crop: Option<Crop>,
        pts: Duration,
        sink: &mut Sink,
    ) -> Result<(), CaptureError> {
        let buffer = &*self.buffer.0;
        let format = CVPixelBufferGetPixelFormatType(buffer);
        if format != kCVPixelFormatType_32BGRA {
            return Err(CaptureError::backend(
                "reading a picture",
                format!("unexpected pixel format {format:#x}"),
            ));
        }
        let side = |value: usize| u32::try_from(value).unwrap_or(0);
        let size = Size::new(
            side(CVPixelBufferGetWidth(buffer)),
            side(CVPixelBufferGetHeight(buffer)),
        );
        let locked = Locked::new(buffer)?;
        let stride = CVPixelBufferGetBytesPerRow(buffer);
        let start = CVPixelBufferGetBaseAddress(buffer);
        if start.is_null() || size.pixels() == 0 {
            return Err(CaptureError::backend("reading a picture", "it is empty"));
        }
        // SAFETY: a locked BGRA buffer has `stride` bytes for each of its rows at its base
        // address, and `locked` outlives the slice.
        let data = unsafe {
            std::slice::from_raw_parts(start.cast::<u8>(), stride * size.height as usize)
        };
        let result = sink.send(
            &RawImage::with_stride(data, size, stride, layout),
            crop,
            pts,
        );
        drop(locked);
        result
    }

    /// When the picture was taken, by the clock of the streams.
    fn pts(&self) -> Duration {
        pts_from(host_now(), self.taken)
    }
}

/// A pixel buffer whose memory may be read.
struct Locked<'a>(&'a CVPixelBuffer);

impl<'a> Locked<'a> {
    fn new(buffer: &'a CVPixelBuffer) -> Result<Self, CaptureError> {
        // SAFETY: a valid buffer; `drop` unlocks it with the same flags.
        let code =
            unsafe { CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly) };
        if code == kCVReturnSuccess {
            Ok(Self(buffer))
        } else {
            Err(CaptureError::backend(
                "reading a picture",
                format!("Core Video error {code}"),
            ))
        }
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        // SAFETY: locked by `new` with the same flags.
        unsafe { CVPixelBufferUnlockBaseAddress(self.0, CVPixelBufferLockFlags::ReadOnly) };
    }
}

/// Seconds since the start of a clock; zero for times that are none.
fn duration(time: CMTime) -> Duration {
    // SAFETY: plain arithmetic on a value.
    Duration::try_from_secs_f64(unsafe { time.seconds() }).unwrap_or_default()
}

/// The clock that stamps captured frames.
fn host_now() -> Duration {
    // SAFETY: the host clock always exists.
    duration(unsafe { CMClock::host_time_clock().time() })
}

/// The time between frames for Core Media.
fn frame_duration(interval: Duration) -> CMTime {
    let nanos = i64::try_from(interval.as_nanos()).unwrap_or(i64::MAX);
    // SAFETY: plain arithmetic on values.
    unsafe { CMTime::new(nanos, 1_000_000_000) }
}

/// The domain, the code and the text of an error.
fn parts(error: &NSError) -> (String, isize, String) {
    (
        error.domain().to_string(),
        error.code(),
        error.localizedDescription().to_string(),
    )
}
