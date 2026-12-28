//! Linux: the desktop portal with PipeWire on Wayland, the X server on X11, V4L2 cameras. Still
//! pictures come from KWin or the Screenshot portal where they are.

#[cfg(feature = "pipewire")]
mod cursor;
mod mapping;
#[cfg(feature = "pipewire")]
mod pipewire_stream;
#[cfg(all(test, feature = "pipewire"))]
mod pipewire_tests;
mod portal;
#[cfg(feature = "pipewire")]
mod screen_cast;
mod still;
#[cfg(test)]
mod test_bus;
mod v4l2;
mod x11;

use crate::error::CaptureError;
use crate::ffmpeg::FfmpegInput;
use crate::source::{CaptureOptions, CaptureSource, SourceListing, SourceSpec};
use crate::still::{Still, StillRequest};
use crate::stream::CaptureStream;
use crate::tokens::TokenStore;
use crate::{PickTarget, Platform, unsupported};
use deck_core::media::SourceKind;
use deck_core::platform::PlatformError;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub(crate) struct LinuxPlatform {
    #[cfg_attr(not(feature = "pipewire"), allow(dead_code))]
    tokens: TokenStore,
    /// Asked at every listing, over a connection that lives as long as this.
    #[cfg(feature = "pipewire")]
    portal: screen_cast::Questions,
    /// Asked for still pictures.
    desktop: still::Desktop,
    /// Whether the X server, if there is one, is only there for the windows of X programs.
    wayland: bool,
}

impl LinuxPlatform {
    pub(crate) fn new(tokens: TokenStore) -> Self {
        Self {
            tokens,
            #[cfg(feature = "pipewire")]
            portal: screen_cast::Questions::default(),
            desktop: still::Desktop::of_session(),
            wayland: is_wayland(),
        }
    }

    /// Displays can be captured by name on X11 only. Xwayland has displays with the same names,
    /// but its picture of them is black.
    fn require_x11_displays(&self) -> Result<(), CaptureError> {
        if !self.wayland {
            return Ok(());
        }
        Err(PlatformError::unsupported(
            "capturing a display by its name in a Wayland session",
            "choose the display again in the system's picker",
        )
        .into())
    }

    #[cfg(feature = "pipewire")]
    fn open_portal(
        &self,
        target: PickTarget,
        key: &str,
        options: &CaptureOptions,
    ) -> Result<CaptureStream, CaptureError> {
        let address = self.portal.address.clone();
        screen_cast::open_screen(address, target, key, self.tokens.clone(), options)
    }

    /// The entries that open the portal's picker.
    #[cfg(feature = "pipewire")]
    fn picker_sources(&self) -> Result<Vec<CaptureSource>, CaptureError> {
        let targets = self.portal.screen_targets()?;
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

    /// Whether it is sure that no portal has a picker for this. One that does not answer may have.
    #[cfg(feature = "pipewire")]
    fn has_no_picker(&self, target: PickTarget) -> bool {
        match self.portal.screen_targets() {
            Ok(targets) => target != PickTarget::Any && !targets.contains(&target),
            Err(error) => matches!(error, CaptureError::PortalMissing { .. }),
        }
    }

    #[cfg(not(feature = "pipewire"))]
    fn has_no_picker(&self, _: PickTarget) -> bool {
        true
    }

    #[cfg(not(feature = "pipewire"))]
    fn picker_sources(&self) -> Result<Vec<CaptureSource>, CaptureError> {
        Err(built_without_pipewire())
    }

    /// Whether the desktop portal has a camera. Shows no dialog.
    #[cfg(feature = "pipewire")]
    fn portal_has_camera(&self) -> bool {
        self.portal.camera_present().unwrap_or_else(|error| {
            // Not a problem worth telling: most desktops without a portal have no camera there either.
            log::debug!("no cameras from the portal: {error}");
            false
        })
    }

    #[cfg(not(feature = "pipewire"))]
    fn portal_has_camera(&self) -> bool {
        false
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
        reason: "this build has no PipeWire support; build Rizzy Deck with its `pipewire` feature"
            .into(),
    }
}

fn is_wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|name| !name.is_empty())
        || std::env::var_os("XDG_SESSION_TYPE").is_some_and(|kind| kind == "wayland")
}

/// Adds the camera of the portal, which does not say what it is before access is granted. That is
/// why it is only listed if no camera was found directly: it would be one of those again.
fn add_portal_camera(listing: &mut SourceListing, present: impl FnOnce() -> bool) {
    let known = |source: &CaptureSource| source.info.kind == SourceKind::Camera;
    if !listing.sources.iter().any(known) && present() {
        let spec = SourceSpec::PortalCamera { name: None };
        listing.sources.push(
            CaptureSource::new(spec, "portal:camera", "Camera")
                .detail("Through the desktop portal"),
        );
    }
}

impl Platform for LinuxPlatform {
    fn sources(&self) -> SourceListing {
        let mut listing = SourceListing::default();
        if self.wayland {
            listing.add(self.picker_sources());
        } else {
            listing.add(x11::displays());
            listing.add(x11::windows());
        }
        listing.add_cameras(v4l2::cameras());
        add_portal_camera(&mut listing, || self.portal_has_camera());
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
                        if *target != PickTarget::Window && !self.wayland =>
                    {
                        log::warn!("capturing the primary X11 display: {reason}");
                        x11::open_primary_display(options)
                    }
                    result => result,
                }
            }
            SourceSpec::Display { id } => {
                self.require_x11_displays()?;
                x11::open_display(id, options)
            }
            SourceSpec::Window { id, app, title } => x11::open_window(id, app, title, options),
            SourceSpec::Camera { id } => v4l2::open(id, options),
            #[cfg(feature = "pipewire")]
            SourceSpec::PortalCamera { name } => {
                screen_cast::open_camera(self.portal.address.clone(), name.clone(), options)
            }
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
            SourceSpec::Display { id } => {
                self.require_x11_displays()?;
                x11::ffmpeg_display(Some(id))
            }
            SourceSpec::Window { id, app, title } => x11::ffmpeg_window(id, app, title),
            SourceSpec::Camera { id } => v4l2::ffmpeg_input(id, options),
            SourceSpec::Picker { target, .. } if *target != PickTarget::Window && !self.wayland => {
                x11::ffmpeg_display(None)
            }
            _ => Err(unsupported("capturing a portal source with ffmpeg")),
        }
    }

    fn can_take_still(&self) -> Result<(), CaptureError> {
        Ok(())
    }

    fn still(&self, request: &StillRequest, timeout: Duration) -> Result<Still, CaptureError> {
        if !self.wayland {
            return x11::still(timeout);
        }
        // Remembered like the choice of a source, so that the desktop asks once.
        const KEY: &str = "still:screen";
        still::take(&self.desktop, request, timeout, |timeout| {
            let options = CaptureOptions {
                cursor: false,
                timeout,
                ..CaptureOptions::default()
            };
            let began = Instant::now();
            let stream = self.open_portal(PickTarget::Display, KEY, &options)?;
            let frame = stream.next_frame(timeout.saturating_sub(began.elapsed()))?;
            Ok(Still::of_screen(frame, None))
        })
    }

    fn without_question(&self, target: PickTarget) -> Option<SourceSpec> {
        if self.wayland || target == PickTarget::Window || !self.has_no_picker(target) {
            return None;
        }
        let name = x11::primary_display()
            .inspect_err(|error| log::debug!("no X11 display instead of the picker: {error}"));
        Some(SourceSpec::Display { id: name.ok()? })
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

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::paths::Paths;

    #[test]
    fn displays_of_xwayland_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let platform = LinuxPlatform {
            wayland: true,
            ..LinuxPlatform::new(TokenStore::new(&Paths::with_root(dir.path())))
        };
        let spec = SourceSpec::Display { id: "DP-1".into() };
        let options = CaptureOptions::default();
        // The first leads to the second, which must not succeed either.
        let native = platform.open(&spec, &options).unwrap_err();
        assert!(native.is_unavailable());
        assert!(matches!(native, CaptureError::Unsupported(_)), "{native:?}");
        assert!(native.to_string().contains("picker"), "{native}");
        let fallback = platform.ffmpeg_input(&spec, &options).unwrap_err();
        assert_eq!(fallback, native);
        let x11 = LinuxPlatform {
            wayland: false,
            ..platform
        };
        assert_eq!(x11.require_x11_displays(), Ok(()));
    }

    #[test]
    fn the_portal_camera_is_listed_when_there_is_no_other() {
        let mut listing = SourceListing::default();
        add_portal_camera(&mut listing, || false);
        assert!(listing.sources.is_empty());
        add_portal_camera(&mut listing, || true);
        assert_eq!(listing.sources.len(), 1);
        assert_eq!(
            listing.sources[0].spec,
            SourceSpec::PortalCamera { name: None }
        );
        // One camera is enough, and the portal is not even asked.
        add_portal_camera(&mut listing, || unreachable!());
        assert_eq!(listing.sources.len(), 1);
    }
}
