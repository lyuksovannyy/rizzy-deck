//! Feeds a v4l2loopback device.

use super::sysfs::{System, open_error, unavailable};
use super::v4l2::{self, Fraction, PixFormat, fourcc};
use crate::backend::{Negotiated, Output};
use crate::{BackendKind, CameraDevice, OutputFormat, VcamConfig, VcamError};
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;

/// An open device.
///
/// Frames go in with `write`, which the driver copies into the buffer that is next and stamps with
/// the current monotonic time. That is one copy, like filling a mapped buffer, and it works the same
/// in every version of the module.
pub(super) struct Loopback {
    file: File,
    device: CameraDevice,
    negotiated: Negotiated,
    /// What the device had before.
    previous: (Option<PixFormat>, Option<Fraction>),
    /// `None` when the module is too old to tell.
    readers: Option<u32>,
}

impl Loopback {
    pub fn open(system: &System, config: &VcamConfig) -> Result<Self, VcamError> {
        let candidates = system.candidates(&config.name, config.device.as_deref())?;
        let mut first = None;
        for device in candidates {
            let path = device.path.clone();
            match Self::open_device(device, config) {
                Ok(loopback) => return Ok(loopback),
                Err(error) => {
                    log::info!("{} cannot be used: {error}", path.display());
                    first.get_or_insert(error);
                }
            }
        }
        // There is always at least one candidate.
        Err(first.unwrap_or(VcamError::Internal("no loopback device")))
    }

    fn open_device(mut device: CameraDevice, config: &VcamConfig) -> Result<Self, VcamError> {
        let path = device.path.display().to_string();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            // Only so that asking for events does not wait; `write` never does.
            .custom_flags(libc::O_NONBLOCK)
            .open(&device.path)
            .map_err(|error| open_error(&device.path, error))?;
        let refused = |what: &str, error| VcamError::io(format!("{path} refused {what}"), error);

        let capability =
            v4l2::query_capability(&file).map_err(|error| refused("to describe itself", error))?;
        if !capability.driver.starts_with(b"v4l2 loopback") {
            return Err(unavailable(
                format!("{path} is not a v4l2loopback device"),
                None,
            ));
        }
        if capability.caps() & v4l2::CAP_VIDEO_OUTPUT == 0 {
            return Err(busy(&path));
        }
        let exclusive = capability.caps() & v4l2::CAP_VIDEO_CAPTURE == 0;
        device.exclusive_caps = Some(exclusive);
        if !exclusive {
            log::warn!(
                "{path} was made without exclusive_caps=1, so Chromium, Discord and other programs \
                 built on it will not list it as a camera"
            );
        }

        let previous = (
            v4l2::output_format(&file).ok(),
            v4l2::frame_interval(&file).ok(),
        );
        let (width, height) = (config.width, config.height);
        let wanted = PixFormat::new(
            width,
            height,
            code(config.format),
            config.format.stride(width),
            config.format.frame_len(width, height),
        );
        let actual = v4l2::set_output_format(&file, wanted).map_err(|error| {
            if error.raw_os_error() == Some(libc::EBUSY) {
                busy(&path)
            } else {
                refused(&format!("{width}x{height} {}", config.format), error)
            }
        })?;
        let negotiated = accept(&actual, config.fps).ok_or_else(|| {
            unavailable(
                format!(
                    "{path} is fixed to {}x{} {}, which Rizzy Deck cannot write",
                    actual.width,
                    actual.height,
                    String::from_utf8_lossy(&actual.pixelformat.to_le_bytes())
                ),
                None,
            )
        })?;
        let interval = Fraction {
            numerator: 1,
            denominator: config.fps,
        };
        // Only tells programs what to expect; the rate is that of the writes.
        if let Err(error) = v4l2::set_frame_interval(&file, interval) {
            log::warn!("{path} refused {} frames per second: {error}", config.fps);
        }
        let readers = match v4l2::subscribe_client_usage(&file) {
            Ok(()) => Some(0),
            Err(error) => {
                log::debug!("{path} does not tell who is reading: {error}");
                None
            }
        };
        device.free = Some(false);
        Ok(Self {
            file,
            device,
            negotiated,
            previous,
            readers,
        })
    }
}

impl Output for Loopback {
    fn kind(&self) -> BackendKind {
        BackendKind::V4l2Loopback
    }

    fn device(&self) -> CameraDevice {
        self.device.clone()
    }

    fn negotiated(&self) -> Negotiated {
        self.negotiated
    }

    fn consumers(&mut self) -> Result<Option<u32>, VcamError> {
        if self.readers.is_some()
            && let Some(count) = v4l2::client_usage(&self.file)
        {
            self.readers = Some(count);
        }
        Ok(self.readers)
    }

    fn write(&mut self, data: &[u8], _made_for: Negotiated) -> Result<(), VcamError> {
        loop {
            match self.file.write(data) {
                Ok(written) if written == data.len() => return Ok(()),
                // The driver takes whole frames, so the device has another format than it said.
                Ok(_) => return Err(VcamError::Internal("the device took a part of a frame")),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => {
                    let action = format!("cannot write to {}", self.device.path.display());
                    return Err(VcamError::io(action, error));
                }
            }
        }
    }
}

impl Drop for Loopback {
    /// Closing the file is what makes the device free. The format and rate would stay, so put back
    /// what was there, as far as the driver lets us.
    fn drop(&mut self) {
        let restore = || -> io::Result<()> {
            if let Some(interval) = self.previous.1 {
                v4l2::set_frame_interval(&self.file, interval)?;
            }
            v4l2::release_buffers(&self.file)?;
            if let Some(format) = self.previous.0.filter(|format| format.sizeimage != 0) {
                v4l2::set_output_format(&self.file, format)?;
            }
            Ok(())
        };
        if let Err(error) = restore() {
            // A program that still reads holds on to the format.
            log::debug!("{} keeps its format: {error}", self.device.path.display());
        }
    }
}

fn busy(path: &str) -> VcamError {
    unavailable(format!("another program already sends to {path}"), None)
}

const fn code(format: OutputFormat) -> u32 {
    fourcc(match format {
        OutputFormat::Yuyv => b"YUYV",
        OutputFormat::Nv12 => b"NV12",
        OutputFormat::I420 => b"YU12",
    })
}

/// What to write for the format the driver settled on. It is not the one asked for when the device
/// has `keep_format` set, or when a program already reads from it.
fn accept(actual: &PixFormat, fps: u32) -> Option<Negotiated> {
    let (width, height) = (actual.width, actual.height);
    let format = [OutputFormat::Yuyv, OutputFormat::Nv12, OutputFormat::I420]
        .into_iter()
        .find(|format| code(*format) == actual.pixelformat)?;
    let packed = width % 2 == 0
        && height % 2 == 0
        && width > 0
        && actual.bytesperline as usize == format.stride(width)
        && actual.sizeimage as usize == format.frame_len(width, height);
    packed.then_some(Negotiated {
        format,
        width,
        height,
        fps,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_formats_that_can_be_written_are_accepted() {
        let format = OutputFormat::I420;
        let pix =
            |width, height, stride, len| PixFormat::new(width, height, code(format), stride, len);
        let good = accept(&pix(640, 480, 640, 640 * 480 * 3 / 2), 30).unwrap();
        assert_eq!((good.format, good.width, good.height), (format, 640, 480));
        assert!(accept(&pix(640, 480, 704, 704 * 480 * 3 / 2), 30).is_none());
        assert!(accept(&pix(641, 480, 641, 641 * 480 * 3 / 2), 30).is_none());
        let foreign = PixFormat::new(640, 480, fourcc(b"MJPG"), 640, 1000);
        assert!(accept(&foreign, 30).is_none());
    }
}
