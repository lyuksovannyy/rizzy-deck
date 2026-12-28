//! Windows: Windows.Graphics.Capture for displays and windows, Media Foundation for cameras.
//!
//! Not run on this OS yet; it is checked by the compiler only.

mod desktop;
mod graphics_capture;
mod media_foundation;
mod mf_api;

use crate::error::CaptureError;
use crate::ffmpeg::FfmpegInput;
use crate::source::{CaptureOptions, SourceListing, SourceSpec};
use crate::still::{ScreenPlace, Still, StillRequest, first_frame};
use crate::stream::CaptureStream;
use crate::{Platform, unsupported};
use std::time::Duration;
use windows::Win32::Foundation::E_ACCESSDENIED;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

pub(crate) struct WindowsPlatform;

impl Platform for WindowsPlatform {
    fn sources(&self) -> SourceListing {
        let mut listing = SourceListing::default();
        listing.add(desktop::displays());
        listing.add(desktop::windows());
        listing.add_cameras(media_foundation::cameras());
        listing
    }

    fn open(
        &self,
        spec: &SourceSpec,
        options: &CaptureOptions,
    ) -> Result<CaptureStream, CaptureError> {
        match spec {
            SourceSpec::Display { id } => graphics_capture::open_display(id, options),
            SourceSpec::Window { id, app, title } => {
                graphics_capture::open_window(id, app, title, options)
            }
            SourceSpec::Camera { id } => media_foundation::open(id, options),
            _ => Err(unsupported("this kind of source")),
        }
    }

    fn ffmpeg_input(
        &self,
        spec: &SourceSpec,
        options: &CaptureOptions,
    ) -> Result<FfmpegInput, CaptureError> {
        match spec {
            SourceSpec::Display { id } => desktop::ffmpeg_display(id),
            SourceSpec::Window { id, app, title } => desktop::ffmpeg_window(id, app, title),
            SourceSpec::Camera { id } => media_foundation::ffmpeg_input(id, options),
            _ => Err(unsupported("this kind of source")),
        }
    }

    fn can_take_still(&self) -> Result<(), CaptureError> {
        Ok(())
    }

    /// Windows has no tool to select an area that would tell us about it, and our own windows are in the
    /// picture until they are gone.
    fn still(&self, _: &StillRequest, timeout: Duration) -> Result<Still, CaptureError> {
        let monitor = desktop::monitor_of_pointer()?;
        let (id, corner) = (monitor.id(), monitor.corner());
        let frame = first_frame(timeout, |options| {
            graphics_capture::open_display(&id, options)
        })?;
        let screen = ScreenPlace {
            corner: Some(corner),
            ..ScreenPlace::named(id)
        };
        Ok(Still::of_screen(frame, Some(screen)))
    }
}

/// COM on the current thread.
struct Com {
    initialized: bool,
}

impl Com {
    fn new() -> Self {
        // SAFETY: no requirements; balanced by `drop` on the same thread, since `Com` is used as
        // a local variable only.
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        // It fails on a thread that has already chosen the other model, which is just as good.
        Self {
            initialized: result.is_ok(),
        }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: matches the successful initialization above.
            unsafe { CoUninitialize() };
        }
    }
}

/// Explains an error of the OS. `settings` is the page that controls the access.
fn explain(context: &str, settings: &str, error: windows::core::Error) -> CaptureError {
    if error.code() == E_ACCESSDENIED {
        CaptureError::PermissionDenied {
            what: context.into(),
            hint: format!("allow it in Settings > Privacy & security > {settings}"),
        }
    } else {
        CaptureError::backend(context, error)
    }
}

/// The clock that stamps captured frames: the performance counter.
fn performance_now() -> Duration {
    let (mut ticks, mut frequency) = (0, 0);
    // SAFETY: both write one integer to a valid place.
    let result = unsafe {
        QueryPerformanceFrequency(&mut frequency).and(QueryPerformanceCounter(&mut ticks))
    };
    match (result, u64::try_from(ticks), u64::try_from(frequency)) {
        (Ok(()), Ok(ticks), Ok(frequency)) if frequency > 0 => {
            let nanos = u128::from(ticks) * 1_000_000_000 / u128::from(frequency);
            Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
        }
        _ => Duration::ZERO,
    }
}

/// A time in units of 100 ns.
fn from_ticks(ticks: i64) -> Duration {
    Duration::from_nanos(u64::try_from(ticks).unwrap_or(0).saturating_mul(100))
}

/// Text up to the first zero.
fn text(wide: &[u16]) -> String {
    let end = wide.iter().position(|unit| *unit == 0);
    String::from_utf16_lossy(&wide[..end.unwrap_or(wide.len())])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_text() {
        assert_eq!(from_ticks(10_000), Duration::from_millis(1));
        assert_eq!(from_ticks(-1), Duration::ZERO);
        assert_eq!(text(&[104, 105, 0, 120]), "hi");
        assert_eq!(text(&[104]), "h");
    }
}
