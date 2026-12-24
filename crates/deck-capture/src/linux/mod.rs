//! Linux: the desktop portal with PipeWire on Wayland, the X server on X11, V4L2 cameras.

#[cfg(feature = "pipewire")]
mod cursor;
mod mapping;
#[cfg(feature = "pipewire")]
mod pipewire_stream;
#[cfg(all(test, feature = "pipewire"))]
mod pipewire_tests;
#[cfg(feature = "pipewire")]
mod portal;
mod v4l2;
mod x11;

use crate::error::CaptureError;
use crate::ffmpeg::FfmpegInput;
use crate::source::{CaptureOptions, CaptureSource, SourceListing, SourceSpec};
use crate::stream::CaptureStream;
use crate::tokens::TokenStore;
use crate::{PickTarget, Platform, unsupported};
use std::time::Duration;

pub(crate) struct LinuxPlatform {
    #[cfg_attr(not(feature = "pipewire"), allow(dead_code))]
    tokens: TokenStore,
}

impl LinuxPlatform {
    pub(crate) fn new(tokens: TokenStore) -> Self {
        Self { tokens }
    }

    #[cfg(feature = "pipewire")]
    fn open_portal(
        &self,
        target: PickTarget,
        key: &str,
        options: &CaptureOptions,
    ) -> Result<CaptureStream, CaptureError> {
        portal::open_screen(target, key, self.tokens.clone(), options)
    }

    #[cfg(not(feature = "pipewire"))]
    fn open_portal(
        &self,
        _: PickTarget,
        _: &str,
        _: &CaptureOptions,
    ) -> Result<CaptureStream, CaptureError> {
        Err(built_without_pipewire())
    }
}

#[cfg(not(feature = "pipewire"))]
fn built_without_pipewire() -> CaptureError {
    CaptureError::PortalMissing {
        reason:
            "this build has no PipeWire support; build deck-capture with its `pipewire` feature"
                .into(),
    }
}

/// On Wayland the X server, if there is one, shows only the windows of X programs.
fn is_wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|name| !name.is_empty())
        || std::env::var_os("XDG_SESSION_TYPE").is_some_and(|kind| kind == "wayland")
}

/// The entries that open the portal's picker.
#[cfg(feature = "pipewire")]
fn picker_sources() -> Result<Vec<CaptureSource>, CaptureError> {
    let targets = portal::screen_targets()?;
    let entries = [
        (PickTarget::Display, "Display", "portal:display"),
        (PickTarget::Window, "Window", "portal:window"),
    ];
    Ok(entries
        .into_iter()
        .filter(|(target, ..)| targets.contains(target))
        .map(|(target, name, id)| {
            let spec = SourceSpec::Picker {
                target,
                key: id.into(),
            };
            CaptureSource::new(spec, id, name).detail("Chosen in the system's dialog")
        })
        .collect())
}

#[cfg(not(feature = "pipewire"))]
fn picker_sources() -> Result<Vec<CaptureSource>, CaptureError> {
    Err(built_without_pipewire())
}

impl Platform for LinuxPlatform {
    fn sources(&self) -> SourceListing {
        let mut listing = SourceListing::default();
        if is_wayland() {
            listing.add(picker_sources());
        } else {
            listing.add(x11::displays());
            listing.add(x11::windows());
        }
        listing.add(v4l2::cameras());
        listing
    }

    fn open(
        &self,
        spec: &SourceSpec,
        options: &CaptureOptions,
    ) -> Result<CaptureStream, CaptureError> {
        match spec {
            SourceSpec::Picker { target, key } => {
                let result = self.open_portal(*target, key, options);
                match result {
                    // Without a portal there is no picker, but for a display on X11 there is a
                    // sensible answer without asking.
                    Err(CaptureError::PortalMissing { reason })
                        if *target != PickTarget::Window && !is_wayland() =>
                    {
                        log::warn!("capturing the primary X11 display: {reason}");
                        x11::open_primary_display(options)
                    }
                    result => result,
                }
            }
            SourceSpec::Display { id } => x11::open_display(id, options),
            SourceSpec::Window { id, app, title } => x11::open_window(id, app, title, options),
            SourceSpec::Camera { id } => v4l2::open(id, options),
            #[cfg(feature = "pipewire")]
            SourceSpec::PortalCamera { name } => portal::open_camera(name.clone(), options),
            #[cfg(not(feature = "pipewire"))]
            SourceSpec::PortalCamera { .. } => Err(built_without_pipewire()),
            SourceSpec::Image { .. }
            | SourceSpec::Color { .. }
            | SourceSpec::TestPattern { .. } => Err(unsupported("this source")),
        }
    }

    fn ffmpeg_input(
        &self,
        spec: &SourceSpec,
        options: &CaptureOptions,
    ) -> Result<FfmpegInput, CaptureError> {
        match spec {
            SourceSpec::Display { id } => x11::ffmpeg_display(Some(id)),
            SourceSpec::Window { id, app, title } => x11::ffmpeg_window(id, app, title),
            SourceSpec::Camera { id } => v4l2::ffmpeg_input(id, options),
            SourceSpec::Picker { target, .. } if *target != PickTarget::Window && !is_wayland() => {
                x11::ffmpeg_display(None)
            }
            _ => Err(unsupported("capturing a portal source with ffmpeg")),
        }
    }
}

/// `CLOCK_MONOTONIC`, which stamps the frames of PipeWire and V4L2.
fn monotonic_now() -> Duration {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    Duration::new(
        u64::try_from(now.tv_sec).unwrap_or(0),
        u32::try_from(now.tv_nsec).unwrap_or(0),
    )
}
