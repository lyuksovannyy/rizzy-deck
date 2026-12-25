//! A virtual camera: other programs see "Rizzy Deck Camera" and get the frames we give it.
//!
//! ```no_run
//! use deck_core::media::MediaClock;
//! use deck_vcam::{TestPattern, VcamConfig, VirtualCamera};
//!
//! # fn main() -> Result<(), deck_vcam::VcamError> {
//! let camera = VirtualCamera::open(VcamConfig::default())?;
//! let sink = camera.sink(); // can be cloned and moved to the thread that makes frames
//! sink.send(TestPattern::new(1920, 1080).frame(0, MediaClock::now()))?;
//! println!("{:?} programs are watching", camera.status().consumers);
//! # Ok(())
//! # }
//! ```
//!
//! # Design
//!
//! [`VirtualCamera`] owns one thread. [`VcamSink::send`] only replaces the frame that waits for it,
//! so the producer never waits for a consumer. At the camera's own rate ([`Pacer`]) the thread takes
//! the newest frame, scales and converts it ([`Converter`]) and gives it to the backend. If there is
//! no new frame it repeats the last one, because consumers take silence for a broken camera; before
//! the first frame and after [`VirtualCamera::clear`] they get a [`placeholder`]. While nobody
//! watches, it does nearly nothing.
//!
//! Large pictures are scaled and converted by a few threads at once. If that is still too slow for the
//! rate, the camera leaves out frames and counts them in [`VcamStatus::frames_skipped`].
//!
//! What differs between systems is behind [`BackendKind`]. [`list_backends`] tells which of them
//! work here, and if not, why not and what the user can do about it ([`Setup`]). This crate never
//! runs any of these commands.
//!
//! # Linux
//!
//! Run and checked on this system. There are two backends, tried in this order:
//!
//! * **v4l2loopback**, a kernel module that adds `/dev/video*` devices. Nearly everything reads
//!   those: Chromium and Electron programs (Discord), Firefox, Zoom, OBS, ffmpeg. The module has to
//!   be installed and loaded by an administrator, with `exclusive_caps=1`, without which Chromium
//!   ignores the device. The error says exactly how, also permanently. The name is an option of the
//!   module, so on a device that was made for OBS, programs see "OBS Virtual Camera". Module version
//!   0.15 lets only one program watch at a time.
//! * **PipeWire**, a `Video/Source` node that needs no setup and takes any number of consumers. But
//!   few programs look there: OBS (its PipeWire camera source), GNOME Camera, GStreamer, and
//!   browsers with their PipeWire camera option turned on. Flatpak programs reach it through the
//!   camera portal.
//!
//! `libpipewire-0.3.so.0` is loaded at run time through a small binding of our own. The `pipewire`
//! crate would need libclang for every build, and would make a program that does not start where the
//! library is missing.
//!
//! # Windows
//!
//! Not run on this OS yet. Two backends:
//!
//! * **Media Foundation** (Windows 11): Windows makes a real camera from a COM component, which it
//!   loads into its camera service. Only a DLL can be one, so it is a separate file,
//!   `rizzy_deck_camera_source.dll`, built with
//!   `cargo build --release -p deck-vcam --features camera-source --example rizzy_deck_camera_source`. The installer has to
//!   copy it from `target\release\examples` next to the program below `C:\Program Files` (the service
//!   cannot read a user's folders) and register it once with `regsvr32` as administrator. Without
//!   the file, the backend says that the build does not include it. The code is in the module
//!   `media_source`. Programs that do not know camera profiles get at most 30 frames per second.
//! * **OBS Virtual Camera** (also Windows 10): writes to the shared memory that the camera of an
//!   installed OBS Studio reads. OBS need not run. Programs see "OBS Virtual Camera", and Windows
//!   programs that use only Media Foundation do not see it.
//!
//! # macOS
//!
//! Not run on this OS yet. Two backends:
//!
//! * **Our camera extension**: programs see "Rizzy Deck Camera". macOS only takes cameras from system
//!   extensions inside of an app in Applications, signed with a paid developer account and Apple's
//!   entitlement for them. The program is the example `rizzy_deck_camera_extension`, the code is in
//!   the module `extension`, and `scripts/bundle-macos.sh` packs and signs it. Opening the camera the
//!   first time asks macOS to install it, which asks the user. A build without it says so.
//! * The camera extension of an installed **OBS Studio** 30 or later, which takes frames from any
//!   program.
//!
//! `NSCameraUsageDescription` has to be in the `Info.plist`, as macOS may ask the user whether the
//! program can use cameras.
//!
//! # Pixels
//!
//! v4l2loopback gets [`OutputFormat::Yuyv`] unless told otherwise. It is what USB webcams give, so
//! it is the one format that every consumer has to read, and it has twice the color resolution of
//! NV12 and I420. Those are there for consumers that prefer them. PipeWire offers all three, and
//! Windows and macOS get NV12, their native format.
//!
//! All of them are BT.709 with limited range, and say so where there is a place for it. A consumer
//! that ignores this and assumes BT.601 shows slightly shifted colors, as it does with OBS.
#![warn(missing_docs)]

mod backend;
mod camera;
#[cfg(any(target_os = "macos", test))]
#[path = "macos/identity.rs"]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))] // for its tests, which run everywhere
mod camera_identity;
mod convert;
mod error;
#[cfg(any(all(windows, feature = "camera-source"), test))]
mod modes;
mod pacer;
mod pattern;
#[cfg(any(target_os = "macos", test))]
mod reopen;
mod scale;
#[cfg(any(windows, test))]
mod shared_memory;

#[cfg(target_os = "linux")]
#[path = "linux/mod.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows/mod.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "macos/mod.rs"]
mod platform;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
#[path = "unsupported.rs"]
mod platform;

pub use backend::{
    Availability, BackendInfo, BackendKind, BackendPreference, CameraDevice, Setup, SetupFile,
    list_backends, unregistered_component,
};
pub use camera::{Picture, VcamConfig, VcamEvent, VcamSink, VcamStatus, VirtualCamera};
pub use convert::{Converter, Fit, OutputFormat};
pub use error::VcamError;
pub use pacer::Pacer;
pub use pattern::{TestPattern, placeholder};
#[cfg(target_os = "macos")]
pub use platform::extension;
#[cfg(all(windows, feature = "camera-source"))]
pub use platform::media_source;
