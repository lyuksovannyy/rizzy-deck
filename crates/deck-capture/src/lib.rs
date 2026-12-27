//! Video sources for the recorder: displays, windows, cameras, image files, colors and a test
//! pattern, all as streams of [`VideoFrame`](deck_core::media::VideoFrame)s stamped with
//! [`MediaClock`](deck_core::media::MediaClock). Audio is the business of `deck-audio`.
//!
//! ```no_run
//! use deck_capture::{Capture, CaptureOptions, PickTarget, SourceSpec};
//! use deck_core::paths::Paths;
//!
//! let capture = Capture::new(&Paths::resolve()?);
//! for source in capture.sources().sources {
//!     println!("{} ({})", source.info.name, source.info.detail);
//! }
//! let spec = SourceSpec::Picker { target: PickTarget::Display, key: "scene-1/screen".into() };
//! // Blocks while the user chooses, so not on the UI thread.
//! let stream = capture.open(&spec, &CaptureOptions::default())?;
//! while let Ok(frame) = stream.frames().recv() {
//!     println!("{}x{} at {:?}", frame.width(), frame.height(), frame.pts());
//! }
//! println!("ended: {:?}", stream.error());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Design
//!
//! - A [`SourceSpec`] says what to capture and is what a scene file stores; [`CaptureOptions`] say
//!   how. [`Capture::sources`] lists specs that can be opened right now.
//! - [`Capture::open`] starts one thread per source and returns once the source is running. It
//!   returns every problem of the way there: no permission, picker closed, portal missing. Dropping
//!   the [`CaptureStream`] ends the thread and gives the device back.
//! - Frames are always packed BGRA with premultiplied alpha, scaled down to
//!   [`CaptureOptions::max_size`]. Their buffers are reused, so do not hoard frames.
//! - The channel holds one frame and a new one replaces it. A slow consumer skips frames instead of
//!   falling behind; [`StreamInfo::skipped`] counts them.
//! - Screens send frames only when something changes. A recorder with a constant frame rate repeats
//!   the last one.
//!
//! # Platforms
//!
//! | OS | Displays and windows | Cameras | Status |
//! |---|---|---|---|
//! | Linux, Wayland | ScreenCast portal and PipeWire | V4L2, or the Camera portal | runs here |
//! | Linux, X11 | X server (MIT-SHM, Composite) | V4L2 | runs here under Xwayland |
//! | Windows 10 1903+ | Windows.Graphics.Capture | Media Foundation | not run on this OS yet |
//! | macOS 14.2+ | ScreenCaptureKit | AVFoundation | not run on this OS yet |
//! | all | ffmpeg child process | ffmpeg child process | Linux grabbers run here |
//!
//! [`Capture::still`] takes a single picture of the screen: from KWin or the Screenshot portal on Wayland,
//! from the X server on X11, and on Windows and macOS not yet.
//!
//! On Wayland an application cannot list displays and windows. The listing then has one entry each
//! that opens the system's picker ([`SourceSpec::Picker`]), and the choice is remembered on disk.
//! A [`SourceSpec::Display`] from an X11 session gives [`CaptureError::Unsupported`] there, since
//! Xwayland would only show black: offer the user the picker instead.
//!
//! ffmpeg takes over with [`BackendChoice::Auto`] when the native way does not work, but never when
//! the user or the OS has refused access.
//!
//! # Memory instead of DMA-BUF
//!
//! PipeWire can pass GPU buffers (DMA-BUF) without a copy. This crate asks for shared memory only:
//! frames go to CPU encoders, a CPU compositor and a virtual camera, so pixels must get to main
//! memory anyway. Reading a DMA-BUF through `mmap` gives tiled, vendor-specific layouts and is very
//! slow from video memory; doing it right takes an EGL or Vulkan import on the same GPU as the
//! compositor. A compositor that is not offered DMA-BUF does that download itself, which costs it
//! about 1 ms per 1440p frame. All common compositors support it. Should one offer nothing but
//! DMA-BUF, opening fails with [`CaptureError::NoUsableFormat`].
//!
//! # Building on Linux
//!
//! The default feature `pipewire` needs the PipeWire headers and libclang (`clang` package), since
//! the `pipewire` crate generates its bindings when it is built. Without the feature the portal
//! sources return [`CaptureError::PortalMissing`].

#![warn(missing_docs)]
#![deny(unsafe_op_in_unsafe_fn)]

mod convert;
mod error;
mod ffmpeg;
mod generators;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(target_os = "macos", test))]
#[path = "macos/geometry.rs"]
mod mac_geometry;
#[cfg(target_os = "macos")]
mod macos;
mod process;
mod source;
mod still;
mod stream;
mod tokens;
#[cfg(windows)]
mod win;

pub use error::CaptureError;
pub use source::{
    BackendChoice, CameraEncoding, CameraFormat, CaptureOptions, CaptureSource, FrameRate,
    NotShared, PickTarget, Size, SourceListing, SourceSpec, choose_camera_format,
};
pub use still::{FADED, ScreenPlace, Still, StillRequest};
pub use stream::{Backend, CaptureStream, Stage, StreamEnder, StreamInfo};

use deck_core::fs::{FsError, SetAside};
use deck_core::paths::Paths;
use ffmpeg::FfmpegInput;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokens::TokenStore;

#[cfg(target_os = "linux")]
use linux::LinuxPlatform as NativePlatform;
#[cfg(target_os = "macos")]
use macos::MacPlatform as NativePlatform;
#[cfg(windows)]
use win::WindowsPlatform as NativePlatform;

/// What an OS module provides.
trait Platform {
    /// Everything that can be opened.
    fn sources(&self) -> SourceListing;
    /// Opens a source through the OS's own interface.
    fn open(
        &self,
        spec: &SourceSpec,
        options: &CaptureOptions,
    ) -> Result<CaptureStream, CaptureError>;
    /// How ffmpeg would capture the same source.
    fn ffmpeg_input(
        &self,
        spec: &SourceSpec,
        options: &CaptureOptions,
    ) -> Result<FfmpegInput, CaptureError>;
    /// See [`Capture::can_take_still`]. Not written for Windows and macOS yet.
    fn can_take_still(&self) -> Result<(), CaptureError> {
        Err(deck_core::platform::PlatformError::unsupported(
            "Taking a picture of the screen",
            "this version can do it on Linux only",
        )
        .into())
    }
    /// See [`Capture::still`].
    fn still(&self, _: &StillRequest, _: Duration) -> Result<Still, CaptureError> {
        self.can_take_still()?;
        Err(CaptureError::NotFound("a screen".into()))
    }
    /// See [`Capture::without_question`].
    fn without_question(&self, _: PickTarget) -> Option<SourceSpec> {
        None
    }
}

/// For every other OS: only generators work.
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
struct NativePlatform;

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
impl Platform for NativePlatform {
    fn sources(&self) -> SourceListing {
        SourceListing::default()
    }

    fn open(&self, _: &SourceSpec, _: &CaptureOptions) -> Result<CaptureStream, CaptureError> {
        Err(unsupported("screen and camera capture"))
    }

    fn ffmpeg_input(
        &self,
        _: &SourceSpec,
        _: &CaptureOptions,
    ) -> Result<FfmpegInput, CaptureError> {
        Err(unsupported("screen and camera capture"))
    }
}

/// An error for what this OS or build does not have.
fn unsupported(feature: &str) -> CaptureError {
    deck_core::platform::PlatformError::unsupported(
        feature,
        "choose the source from the list of this computer",
    )
    .into()
}

/// The entry point: lists and opens sources.
#[derive(Debug, Clone)]
pub struct Capture {
    tokens: TokenStore,
    /// Kept, because it asks the desktop over one connection for as long as it lives.
    #[cfg(target_os = "linux")]
    platform: Arc<NativePlatform>,
    ffmpeg: Locator,
}

/// Says where ffmpeg is.
#[derive(Clone)]
struct Locator(Arc<dyn Fn() -> Result<PathBuf, CaptureError> + Send + Sync>);

impl std::fmt::Debug for Locator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Locator")
    }
}

impl Capture {
    /// Remembers the choices made in the system's picker in the state directory of `paths`.
    pub fn new(paths: &Paths) -> Self {
        let tokens = TokenStore::new(paths);
        Self {
            #[cfg(target_os = "linux")]
            platform: Arc::new(NativePlatform::new(tokens.clone())),
            tokens,
            ffmpeg: Locator(Arc::new(ffmpeg::locate)),
        }
    }

    /// Asks this for the ffmpeg to run, instead of looking in the `PATH`: every time a source is
    /// opened that needs it, so that it can follow a setting.
    #[must_use]
    pub fn with_ffmpeg(
        mut self,
        locate: impl Fn() -> Result<PathBuf, CaptureError> + Send + Sync + 'static,
    ) -> Self {
        self.ffmpeg = Locator(Arc::new(locate));
        self
    }

    fn platform(&self) -> &NativePlatform {
        #[cfg(target_os = "linux")]
        return &self.platform;
        #[cfg(not(target_os = "linux"))]
        &NativePlatform
    }

    /// The displays, windows and cameras that can be opened now, and what stands in the way of
    /// others. Takes some milliseconds, more with many cameras, and shows no dialogs. Generator
    /// sources are not in it: they can be made up freely.
    pub fn sources(&self) -> SourceListing {
        self.platform().sources()
    }

    /// Opens a source. Blocks until it runs, which includes the time the user takes in the
    /// system's picker, at most for [`CaptureOptions::timeout`]; call it on a worker thread.
    ///
    /// The first frame follows shortly after; [`StreamInfo::size`] is known from then on.
    pub fn open(
        &self,
        spec: &SourceSpec,
        options: &CaptureOptions,
    ) -> Result<CaptureStream, CaptureError> {
        options.validate()?;
        match spec {
            SourceSpec::Image { path } => return generators::open_image(path, options),
            SourceSpec::Color { color, alpha, size } => {
                return generators::open_color(*color, *alpha, *size, options);
            }
            SourceSpec::TestPattern { size } => {
                return generators::open_test_pattern(*size, options);
            }
            _ => {}
        }
        match options.backend {
            BackendChoice::Native => self.platform().open(spec, options),
            BackendChoice::Ffmpeg => self.open_with_ffmpeg(spec, options),
            BackendChoice::Auto => {
                self.platform().open(spec, options).or_else(|native| {
                    if !native.is_unavailable() {
                        return Err(native);
                    }
                    self.open_with_ffmpeg(spec, options)
                        .inspect(|_| log::warn!("capturing with ffmpeg, because: {native}"))
                        // The first error is about the way that should have worked.
                        .map_err(|error| {
                            log::warn!("ffmpeg cannot take over: {error}");
                            native
                        })
                })
            }
        }
    }

    /// Whether [`Self::still`] is there for this system at all. It asks nobody and nothing, so it can
    /// still fail later. If not, that is [`CaptureError::Unsupported`].
    pub fn can_take_still(&self) -> Result<(), CaptureError> {
        self.platform().can_take_still()
    }

    /// One picture of the screen the user is at, without the mouse pointer. Blocks, for at most `timeout`:
    /// the desktop may ask for permission or let the user select an area, so call it on a worker thread.
    ///
    /// Wayland takes KWin or the Screenshot portal, X11 the screen that the pointer is on. On Windows and
    /// macOS it is [`CaptureError::Unsupported`] so far. If the user says no, that is
    /// [`CaptureError::refusal`], and nothing else is tried.
    pub fn still(&self, request: &StillRequest, timeout: Duration) -> Result<Still, CaptureError> {
        self.platform().still(request, timeout)
    }

    fn open_with_ffmpeg(
        &self,
        spec: &SourceSpec,
        options: &CaptureOptions,
    ) -> Result<CaptureStream, CaptureError> {
        let input = self.platform().ffmpeg_input(spec, options)?;
        let program = self.ffmpeg.0()?;
        ffmpeg::open(&program, &input, options)
    }

    /// Whether a choice in the system's picker is remembered under this key, so that opening it
    /// will probably not ask.
    pub fn remembers(&self, key: &str) -> bool {
        self.tokens.get(key).is_some()
    }

    /// Forgets the choice under this key: the next opening asks again. For a "choose another
    /// source" button, and when a source is deleted.
    pub fn forget(&self, key: &str) -> Result<(), CaptureError> {
        self.tokens.set(key, None)
    }

    /// The keys of all choices that are remembered.
    pub fn remembered(&self) -> Vec<String> {
        self.tokens.keys()
    }

    /// What a [`SourceSpec::Picker`] shows on a system that has nobody to ask: the primary display, on X11
    /// without a portal for screens. `None` wherever opening one can ask the user, or that is not sure.
    /// Opening the returned source never asks. May take some milliseconds, and shows no dialog.
    pub fn without_question(&self, target: PickTarget) -> Option<SourceSpec> {
        self.platform().without_question(target)
    }

    /// Keeps the file with the choices under another name if it is damaged, and says so. Then nothing is
    /// remembered any more. Every change of a choice does the same, but only logs it.
    pub fn set_damaged_choices_aside(&self) -> Result<Option<SetAside>, FsError> {
        self.tokens.set_damaged_aside()
    }

    /// What [`Self::set_not_shared`] has stored, also before the last start of the program.
    pub fn not_shared(&self) -> BTreeMap<String, NotShared> {
        self.tokens.not_shared()
    }

    /// Stores beside the choices why the source with this key is not shared, or that nothing is known
    /// against it any more. Only stores it: whoever opens sources has to look.
    pub fn set_not_shared(&self, key: &str, why: Option<NotShared>) -> Result<(), CaptureError> {
        self.tokens.set_not_shared(key, why)
    }
}
