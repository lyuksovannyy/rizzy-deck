//! Keeps the pointer from the application underneath while a menu is open, and gives its motion,
//! wheel and buttons to the menu instead.
//!
//! | System | How | Needs |
//! |---|---|---|
//! | Linux, X11 and Wayland | `EVIOCGRAB` on the mice | the `input` group |
//! | Windows | a `WH_MOUSE_LL` hook that swallows | nothing |
//! | macOS | a `CGEventTap` that swallows | the Accessibility permission |
//! | Anything else | the overlay window alone | |
//!
//! The module of each system explains the choice. [`open`] gives the right one, wrapped so that a
//! menu still opens where grabbing is impossible: [`CaptureReport::level`] is then
//! [`OverlayOnly`](CaptureLevel::OverlayOnly), nothing comes from [`PointerCapture::events`], and
//! the overlay window has to report the pointer itself.
//!
//! With the environment variable `RIZZY_DECK_NO_INPUT_DEVICES=1`, no device is opened, grabbed or
//! created and no hook installed, whatever the settings say; menus then work the same way.
//!
//! # A menu can never keep the pointer
//!
//! Every implementation gives it back when
//!
//! - [`end`](PointerCapture::end) is called, or the capture is dropped, also by a panic;
//! - [`CaptureOptions::max_hold`] has passed, whatever the caller does;
//! - [`release_all`] is called, from any thread, a panic hook or a signal handler;
//! - the process ends in any way, as the grab, hook or tap ends with it. After a crash the kernel may
//!   take seconds to write a core dump before that, so on Linux the signals of a crash end the grab
//!   first. Only a process that is stopped, by a debugger or `SIGSTOP`, keeps it.
//!
//! On Linux, signals that end a process also release it at once when the app handles them and takes
//! its time to quit. After any release that the caller did not ask for,
//! [`PointerEvent::Lost`] says why.

use crate::geometry::Point;
use crate::settings::CaptureMode;
use deck_core::flume::{self, Receiver};
use deck_core::platform::{NO_INPUT_DEVICES_ENV, PlatformError, input_devices_allowed};
use deck_core::prelude::MouseButton;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
pub mod windows;

pub mod fake;

/// Marks input that rizzy-deck itself simulates on Windows and macOS. It passes a capture, so that
/// macros go on. The value is `deck_hotkeys::INJECTED_MARKER`.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) const INJECTED_MARKER: usize = 0x727a_646b;

/// Why the pointer cannot be captured. The text is meant for the user.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CaptureError {
    /// This system has no way to do it.
    #[error(transparent)]
    Unsupported(#[from] PlatformError),
    /// The system has one, but this process may not use it.
    #[error("{problem}. {fix}")]
    Permission {
        /// What was refused.
        problem: String,
        /// The steps that grant it.
        fix: String,
    },
    /// There is no mouse that could be grabbed.
    #[error("no mouse can be captured{}", skipped_text(.0))]
    NoMouse(Vec<SkippedDevice>),
    /// The system refused.
    #[error("the pointer cannot be captured: {0}")]
    System(String),
}

fn skipped_text(skipped: &[SkippedDevice]) -> String {
    let mut text = String::new();
    for (index, device) in skipped.iter().enumerate() {
        text += if index == 0 { ": " } else { "; " };
        text += &format!("{} ({})", device.name, device.reason);
    }
    text
}

/// A pointing device that stays with the desktop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedDevice {
    /// Its name.
    pub name: String,
    /// Why, as a part of a sentence.
    pub reason: String,
    /// Whether it is a touchpad, a tablet or a touch screen, which the user may well point with.
    /// Keyboards that call themselves a mouse as well are not.
    pub is_touch: bool,
}

/// How well the application underneath is shielded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureLevel {
    /// It gets nothing from the devices in [`CaptureReport::devices`].
    Exclusive,
    /// Only the overlay window is in the way. A game that has locked the pointer still gets it.
    OverlayOnly,
}

/// What [`PointerCapture::begin`] achieved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureReport {
    /// How well it worked.
    pub level: CaptureLevel,
    /// The devices that are captured, if the system tells them apart.
    pub devices: Vec<String>,
    /// Pointing devices that are not. Their events reach the overlay window as usual.
    pub skipped: Vec<SkippedDevice>,
    /// What to tell the user, such as why there is no capture or how to get a better one.
    pub note: Option<String>,
}

impl CaptureReport {
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub(crate) fn exclusive() -> Self {
        Self {
            level: CaptureLevel::Exclusive,
            devices: Vec::new(),
            skipped: Vec::new(),
            note: None,
        }
    }

    fn overlay_only(why: &CaptureError) -> Self {
        Self {
            level: CaptureLevel::OverlayOnly,
            devices: Vec::new(),
            skipped: match why {
                CaptureError::NoMouse(skipped) => skipped.clone(),
                _ => Vec::new(),
            },
            note: Some(why.to_string()),
        }
    }
}

/// Why a capture ended by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LostReason {
    /// [`CaptureOptions::max_hold`] has passed.
    Watchdog,
    /// [`release_all`] was called, or the process was asked to end.
    Released,
    /// The system took it back.
    System,
}

/// What the captured pointer does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PointerEvent {
    /// It moved by this much, in the units of the device. There is no acceleration on Linux.
    Moved(Point),
    /// The wheel turned by this many notches, or parts of one: down and right are positive.
    Scrolled {
        /// To the right.
        dx: f64,
        /// Down.
        dy: f64,
    },
    /// A button went down or up. A button that was already held when the capture began goes up
    /// here as well as for the application underneath.
    Button {
        /// Which one.
        button: MouseButton,
        /// Whether it went down.
        pressed: bool,
    },
    /// The capture is over, although nobody called [`PointerCapture::end`].
    Lost(LostReason),
}

impl PointerEvent {
    /// The event with the time it happened.
    pub fn at(self, at: Instant) -> TimedEvent {
        TimedEvent { event: self, at }
    }

    /// The event, happening now.
    pub fn now(self) -> TimedEvent {
        self.at(Instant::now())
    }
}

/// A [`PointerEvent`] and when it happened. The channel may be read much later, for example when
/// taking the mouse took long, and by then the shortcut may have been let go: the time says which
/// came first.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimedEvent {
    /// What happened.
    pub event: PointerEvent,
    /// When. Motion that is merged has the time of its beginning.
    pub at: Instant,
}

/// Takes the pointer from everybody else for a while.
pub trait PointerCapture: Send {
    /// Starts to capture. When this returns, the application underneath gets no more events. A
    /// capture that is running goes on, with a new [`max_hold`](CaptureOptions::max_hold).
    /// Events nobody has read from the last one are discarded.
    fn begin(&mut self) -> Result<CaptureReport, CaptureError>;

    /// Where the events arrive, between [`begin`](Self::begin) and [`end`](Self::end). It is the
    /// same channel for the life of the capture, so one receiver is enough; two would share the
    /// events.
    fn events(&self) -> Receiver<TimedEvent>;

    /// Gives the pointer back. When this returns, no more events come and other programs have
    /// their own again. Nothing happens if there is no capture.
    fn end(&mut self);
}

/// How to capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureOptions {
    /// [`WhileOpen`](CaptureMode::WhileOpen) and [`Passthrough`](CaptureMode::Passthrough) only
    /// differ on Linux.
    pub mode: CaptureMode,
    /// The longest a capture can last. Limited to [`CaptureOptions::LONGEST`].
    pub max_hold: Duration,
}

impl CaptureOptions {
    /// No capture lasts longer, whatever is asked for.
    pub const LONGEST: Duration = Duration::from_secs(60);

    pub(crate) fn hold(&self) -> Duration {
        self.max_hold.min(Self::LONGEST)
    }
}

impl Default for CaptureOptions {
    fn default() -> Self {
        Self {
            mode: CaptureMode::default(),
            // A little longer than a menu stays open.
            max_hold: Duration::from_secs(17),
        }
    }
}

/// How often [`release_all`] was called.
static RELEASES: AtomicU64 = AtomicU64::new(0);

/// Ends every capture of this process within a quarter of a second. Safe to call from a panic
/// hook or a signal handler: it only counts up a number that the captures look at.
pub fn release_all() {
    RELEASES.fetch_add(1, Ordering::SeqCst);
}

pub(crate) fn releases() -> u64 {
    RELEASES.load(Ordering::SeqCst)
}

/// Whether this process may touch input devices, which the user or a developer can forbid.
pub(crate) fn check_allowed() -> Result<(), CaptureError> {
    if input_devices_allowed() {
        return Ok(());
    }
    let hint = format!("{NO_INPUT_DEVICES_ENV} is set, so the menu works with its window alone");
    Err(PlatformError::unsupported("Capturing the pointer", hint).into())
}

/// The capture for this system. It never fails: where the pointer cannot be captured, now or
/// later, [`begin`](PointerCapture::begin) reports [`CaptureLevel::OverlayOnly`] and says why.
pub fn open(options: CaptureOptions) -> Box<dyn PointerCapture> {
    if options.mode == CaptureMode::Off {
        return Box::new(NoCapture);
    }
    #[cfg(target_os = "linux")]
    let capture = linux::LinuxCapture::new(options);
    #[cfg(windows)]
    let capture = windows::HookCapture::new(options);
    #[cfg(target_os = "macos")]
    let capture = macos::TapCapture::new(options);
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    let capture = {
        let _ = options;
        Unsupported
    };
    Box::new(OrOverlay::new(capture))
}

/// For [`CaptureMode::Off`]: the overlay window is all there is.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoCapture;

impl PointerCapture for NoCapture {
    fn begin(&mut self) -> Result<CaptureReport, CaptureError> {
        Ok(CaptureReport {
            level: CaptureLevel::OverlayOnly,
            devices: Vec::new(),
            skipped: Vec::new(),
            note: None,
        })
    }

    fn events(&self) -> Receiver<TimedEvent> {
        flume::unbounded().1
    }

    fn end(&mut self) {}
}

/// For systems without a way to capture the pointer.
#[derive(Debug, Clone, Copy, Default)]
pub struct Unsupported;

impl PointerCapture for Unsupported {
    fn begin(&mut self) -> Result<CaptureReport, CaptureError> {
        Err(PlatformError::unsupported(
            "Capturing the pointer",
            "the menu works with its window alone",
        )
        .into())
    }

    fn events(&self) -> Receiver<TimedEvent> {
        flume::unbounded().1
    }

    fn end(&mut self) {}
}

/// Turns the errors of another capture into [`CaptureLevel::OverlayOnly`]. It tries again for every
/// menu, as the user may have granted a permission or plugged in a mouse since.
pub struct OrOverlay<C>(C);

impl<C: PointerCapture> OrOverlay<C> {
    /// Wraps a capture.
    pub fn new(capture: C) -> Self {
        Self(capture)
    }
}

impl<C: PointerCapture> PointerCapture for OrOverlay<C> {
    fn begin(&mut self) -> Result<CaptureReport, CaptureError> {
        Ok(self.0.begin().unwrap_or_else(|error| {
            log::info!("the radial menu works with its window alone: {error}");
            CaptureReport::overlay_only(&error)
        }))
    }

    fn events(&self) -> Receiver<TimedEvent> {
        self.0.events()
    }

    fn end(&mut self) {
        self.0.end();
    }
}

/// A running capture that ends when this is dropped. For uses without a
/// [`RadialController`](crate::RadialController), which does the same.
pub struct HeldPointer<'a> {
    capture: &'a mut dyn PointerCapture,
    report: CaptureReport,
}

impl<'a> HeldPointer<'a> {
    /// Begins to capture.
    pub fn begin(capture: &'a mut dyn PointerCapture) -> Result<Self, CaptureError> {
        let report = capture.begin()?;
        Ok(Self { capture, report })
    }

    /// What was achieved.
    pub fn report(&self) -> &CaptureReport {
        &self.report
    }

    /// See [`PointerCapture::events`].
    pub fn events(&self) -> Receiver<TimedEvent> {
        self.capture.events()
    }
}

impl Drop for HeldPointer<'_> {
    fn drop(&mut self) {
        self.capture.end();
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeCapture;
    use super::*;

    #[test]
    fn what_cannot_capture_falls_back_to_the_overlay() {
        let mut capture = OrOverlay::new(Unsupported);
        let report = capture.begin().unwrap();
        assert_eq!(report.level, CaptureLevel::OverlayOnly);
        assert!(report.note.unwrap().contains("window alone"));
        assert!(capture.events().try_recv().is_err());
        capture.end();

        let (fake, state) = FakeCapture::new();
        let mut capture = OrOverlay::new(fake);
        state.fail_with(Some(CaptureError::Permission {
            problem: "No".into(),
            fix: "Do".into(),
        }));
        let report = capture.begin().unwrap();
        assert_eq!(report.note.as_deref(), Some("No. Do"));
        // Granted in the meantime.
        state.fail_with(None);
        assert_eq!(capture.begin().unwrap().level, CaptureLevel::Exclusive);
    }

    #[test]
    fn the_guard_ends_the_capture_even_in_a_panic() {
        let (mut fake, state) = FakeCapture::new();
        drop(HeldPointer::begin(&mut fake).unwrap());
        assert!(!state.is_captured());
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _held = HeldPointer::begin(&mut fake).unwrap();
            assert!(state.is_captured());
            std::panic::resume_unwind(Box::new(()));
        }));
        assert!(result.is_err());
        assert!(!state.is_captured());
    }

    #[test]
    fn errors_name_the_devices() {
        let error = CaptureError::NoMouse(vec![
            SkippedDevice {
                name: "Pad".into(),
                reason: "a touchpad".into(),
                is_touch: false,
            },
            SkippedDevice {
                name: "Pen".into(),
                reason: "a tablet".into(),
                is_touch: false,
            },
        ]);
        assert_eq!(
            error.to_string(),
            "no mouse can be captured: Pad (a touchpad); Pen (a tablet)"
        );
        assert_eq!(
            CaptureError::NoMouse(Vec::new()).to_string(),
            "no mouse can be captured"
        );
    }

    #[test]
    fn the_longest_capture_has_a_limit() {
        let options = CaptureOptions {
            max_hold: Duration::MAX,
            ..CaptureOptions::default()
        };
        assert_eq!(options.hold(), CaptureOptions::LONGEST);
    }
}
