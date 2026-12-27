//! Input simulation: keys, text, mouse buttons, the pointer and the wheel.
//!
//! [`open`] picks the backend for the session and returns an [`InputSimulator`]. A backend only
//! knows how to send one raw event ([`Backend`]); [`Simulator`] adds what all of them share: which
//! keys and buttons are held, taps, shortcuts, display positions, and letting go of everything when
//! it is dropped.
//!
//! | Backend | Where | Status |
//! |---|---|---|
//! | `uinput` | Linux, Wayland and X11 | run on KDE Plasma 6 (Wayland) |
//! | `xtest` | X11 | run against a separate Xwayland server, not X.Org |
//! | `sendinput` | Windows | not run on this OS yet |
//! | `cgevent` | macOS | not run on this OS yet |
//!
//! A held modifier also affects what the person at the keyboard types, so keep holds short.

use crate::display::{self, Display, DisplaySelector, Point, Position, Rect};
use crate::error::{InputError, Result};
use deck_core::injected::{OwnInput, Private};
use deck_core::keys::{Key, Modifiers, MouseButton};
use deck_core::platform::{NO_INPUT_DEVICES_ENV, input_devices_allowed};
use deck_core::shortcut::{Shortcut, Trigger};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(test, feature = "testing"))]
mod recorder;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(any(test, feature = "testing"))]
pub use recorder::{Recorder, SimulatedEvent};

/// Whoever simulates input is handed what somebody has typed, to type it again. So in a build for users
/// nobody but this crate can be the one: what it gets goes to the system and nowhere else. Tests may
/// make their own with the feature `testing`.
mod sealed {
    pub trait OfThisCrate {}

    #[cfg(any(test, feature = "testing"))]
    impl<T: ?Sized> OfThisCrate for T {}

    #[cfg(not(any(test, feature = "testing")))]
    mod real {
        use super::super::{Backend, Simulator};
        use super::OfThisCrate;

        impl<B: Backend> OfThisCrate for Simulator<B> {}
        #[cfg(target_os = "linux")]
        impl OfThisCrate for super::super::linux::uinput::UinputBackend {}
        #[cfg(target_os = "linux")]
        impl OfThisCrate for super::super::linux::x11::XtestBackend {}
        #[cfg(target_os = "macos")]
        impl OfThisCrate for super::super::macos::CgEventBackend {}
        #[cfg(target_os = "windows")]
        impl OfThisCrate for super::super::windows::SendInputBackend {}
    }
}

/// How long the list of displays is used before it is read again.
const DISPLAYS_TTL: Duration = Duration::from_secs(2);

/// How long to wait between two [strokes](InputSimulator::strokes).
const STROKE_PAUSE: Duration = Duration::from_millis(2);

/// A key to press together with the modifiers that pick one of its characters.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Stroke {
    /// The key.
    pub key: Key,
    /// With Shift.
    pub shift: bool,
    /// With AltGr, the right Alt key.
    pub alt_gr: bool,
}

/// Without the key: strokes can be a password.
impl std::fmt::Debug for Stroke {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Stroke")
    }
}

/// How far [`InputSimulator::strokes`] got.
#[derive(Debug)]
#[must_use]
pub struct Strokes {
    /// How many were pressed, from the first on. The others did not reach the application.
    pub pressed: usize,
    /// Why it ended.
    pub end: StrokesEnd,
}

/// Why [`InputSimulator::strokes`] ended.
#[derive(Debug)]
pub enum StrokesEnd {
    /// All were pressed.
    Done,
    /// The caller said so.
    Stopped,
    /// The next one could not be pressed. The error does not name the key.
    Failed(InputError),
}

/// Simulates a keyboard and a mouse.
///
/// Keys are positions, as everywhere in `deck-core`: `key_tap(Key::Q)` types "a" on an AZERTY
/// layout. To type a certain text use [`type_text`](Self::type_text).
///
/// Only this crate can implement it, except for tests with the feature `testing`.
pub trait InputSimulator: Send + sealed::OfThisCrate {
    /// The name of the backend, for logs and the settings page.
    fn backend(&self) -> &'static str;

    /// Presses a key and holds it. Does nothing if it is held already.
    fn key_down(&mut self, key: Key) -> Result<()>;

    /// Lets go of a key. A key that is not held is released all the same, which helps against keys
    /// that are stuck for another reason.
    fn key_up(&mut self, key: Key) -> Result<()>;

    /// Presses and releases a key. A key that is held is released and pressed again, so that
    /// applications see one more press, and stays held.
    fn key_tap(&mut self, key: Key) -> Result<()>;

    /// Gets ready to press a shortcut, so that [`shortcut`](Self::shortcut) presses it at once. For
    /// when the moment matters: on Linux the first key takes about a third of a second, in which
    /// the desktop gets to know a virtual keyboard. Presses nothing.
    fn prepare(&mut self, shortcut: Shortcut) -> Result<()>;

    /// Whether something that this needs could not be created meanwhile. Then [`open`] says what is
    /// missing, or gives one that works.
    fn is_broken(&self) -> bool;

    /// Presses a shortcut like a person: modifiers down, the key or button, modifiers up. Modifiers
    /// that are held already stay held, and so does the key or button, see
    /// [`key_tap`](Self::key_tap).
    fn shortcut(&mut self, shortcut: Shortcut) -> Result<()>;

    /// Presses keys one after the other, as fast as applications can follow. Asks `go_on` before each
    /// one, and stops at the first "no". Whatever happens, it leaves no key down that was not down
    /// before. It neither logs a key nor names one in an error, and remembers none.
    ///
    /// Windows takes all of them at once, so that nothing the user presses gets in between. There
    /// `go_on` is asked only once.
    fn strokes(&mut self, strokes: &[Stroke], go_on: &mut dyn FnMut() -> bool) -> Strokes;

    /// Types text, any Unicode. `\n` is Enter and `\t` is Tab. Modifiers held through this
    /// simulator are lifted meanwhile. On Linux see [`linux::text`] for how, and for the limits.
    fn type_text(&mut self, text: &str) -> Result<()>;

    /// Presses a mouse button and holds it. Does nothing if it is held already.
    fn button_down(&mut self, button: MouseButton) -> Result<()>;

    /// Lets go of a mouse button.
    fn button_up(&mut self, button: MouseButton) -> Result<()>;

    /// Clicks a mouse button once. A button that is held is released and pressed again, and stays
    /// held.
    fn button_click(&mut self, button: MouseButton) -> Result<()>;

    /// Moves the pointer to a position on a display or the desktop.
    fn move_abs(&mut self, display: &DisplaySelector, position: Position) -> Result<()>;

    /// Moves the pointer by an amount, as a mouse would. The pointer acceleration of the system
    /// applies on Linux and Windows, so the distance on screen can differ.
    fn move_rel(&mut self, dx: i32, dy: i32) -> Result<()>;

    /// Turns the wheel, in notches. Positive `dy` scrolls down and positive `dx` to the right.
    /// Fractions scroll smoothly where the system can and add up to whole notches where it cannot.
    fn scroll(&mut self, dx: f64, dy: f64) -> Result<()>;

    /// Where the pointer is, from the top left corner of a display: what brings it back there with
    /// [`Self::move_abs`] and [`Position::Pixels`]. May take some milliseconds.
    fn pointer(&mut self, display: &DisplaySelector) -> Result<Point> {
        from_corner(&display::displays()?, display, crate::pointer_position()?)
    }

    /// The keys that are held, oldest first.
    fn held_keys(&self) -> &[Key];

    /// The mouse buttons that are held, oldest first.
    fn held_buttons(&self) -> &[MouseButton];

    /// Lets go of all held keys and buttons, newest first. Tries all of them and returns the first
    /// error. Dropping the simulator does this too.
    fn release_all(&mut self) -> Result<()>;
}

/// Sends raw input events. [`Simulator`] turns it into an [`InputSimulator`].
///
/// Only this crate can implement it, except for tests with the feature `testing`.
pub trait Backend: Send + sealed::OfThisCrate {
    /// The name, for logs and errors.
    fn name(&self) -> &'static str;
    /// See [`InputSimulator::prepare`]. Nothing to do where keys need no device.
    fn prepare(&mut self, _shortcut: Shortcut) -> Result<()> {
        Ok(())
    }
    /// See [`InputSimulator::is_broken`].
    fn is_broken(&self) -> bool {
        false
    }
    /// Presses or releases a key.
    fn key(&mut self, key: Key, down: bool) -> Result<()>;
    /// Whether [`Self::keys_at_once`] can send these, and none of them runs a shortcut of ours.
    fn takes_at_once(&self, _keys: &[(Key, bool)]) -> bool {
        false
    }
    /// Presses and releases keys in one go, so that no other input gets in between. Returns how many
    /// of the events went out. Only called if [`Self::takes_at_once`].
    fn keys_at_once(&mut self, _keys: &[(Key, bool)]) -> (usize, Result<()>) {
        let error = InputError::service(self.name(), "it cannot press several keys at once");
        (0, Err(error))
    }
    /// See [`OwnInput::private`]. Held while [strokes](InputSimulator::strokes) are pressed.
    fn private(&self) -> Option<Private> {
        None
    }
    /// Presses or releases a mouse button.
    fn button(&mut self, button: MouseButton, down: bool) -> Result<()>;
    /// Moves the pointer to a point in desktop coordinates; `desktop` surrounds all displays.
    fn move_to(&mut self, point: Point, desktop: Rect) -> Result<()>;
    /// Moves the pointer by an amount.
    fn move_by(&mut self, dx: i32, dy: i32) -> Result<()>;
    /// Turns the wheel, see [`InputSimulator::scroll`].
    fn scroll(&mut self, dx: f64, dy: f64) -> Result<()>;
    /// Types text that has no control characters but `\n` and `\t`.
    fn type_text(&mut self, text: &str) -> Result<()>;
    /// The displays that [`Self::move_to`] works with.
    fn displays(&mut self) -> Result<Vec<Display>> {
        display::displays()
    }
    /// Where the pointer is, in the coordinates of [`Display::rect`].
    fn pointer(&mut self) -> Result<Point> {
        crate::pointer_position()
    }
}

/// Which backend [`open`] uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendChoice {
    /// The best one for the session.
    #[default]
    Auto,
    /// Linux only: a virtual keyboard and mouse in the kernel.
    Uinput,
    /// Linux only: the XTEST extension of an X server. In a Wayland session it reaches X11 windows
    /// at most, see [`linux::x11`].
    X11,
}

/// How text is typed on Linux; other systems have one way that always works.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextMethod {
    /// The first way that works for the text and the session, and that the options allow.
    #[default]
    Auto,
    /// The `virtual-keyboard-v1` Wayland protocol (Sway, Hyprland and others).
    VirtualKeyboard,
    /// The fake input protocol of KWin (KDE Plasma 6.6 and later).
    KwinFakeInput,
    /// XTEST with borrowed keycodes (X11).
    X11,
    /// The keys of a US keyboard. The active layout has to be US.
    UsKeys,
    /// The RemoteDesktop portal, which asks the person for permission. It types any text on KDE
    /// Plasma 6.6 and later. The others lose characters without an error, so there it only takes
    /// ASCII while the active layout is US.
    Portal,
    /// Copies the text and presses the paste shortcut.
    ClipboardPaste,
}

/// Options for [`InputSimulator::type_text`]. They only matter on Linux.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextOptions {
    /// Which way to type.
    pub method: TextMethod,
    /// Lets [`TextMethod::Auto`] use the RemoteDesktop portal. The desktop shows a permission
    /// dialog the first time, so it is off by default.
    pub allow_portal: bool,
    /// Where to keep the token that lets the portal skip its dialog next time.
    pub portal_token_file: Option<PathBuf>,
    /// Lets [`TextMethod::Auto`] paste through the clipboard as the last resort. It replaces the
    /// clipboard for a moment, and clipboard managers will see the text, so it is off by default.
    pub allow_clipboard: bool,
    /// What pastes in the focused application. Terminals usually want `Ctrl+Shift+V`.
    pub paste_shortcut: Shortcut,
    /// How long to wait for the application to take the clipboard before giving up.
    #[serde(with = "millis")]
    pub paste_timeout: Duration,
    /// Says that the active layout is US where the desktop cannot tell.
    pub assume_us_layout: bool,
    /// The pause between two characters. Zero is fine for most applications.
    #[serde(with = "millis")]
    pub char_delay: Duration,
}

impl Default for TextOptions {
    fn default() -> Self {
        Self {
            method: TextMethod::Auto,
            allow_portal: false,
            portal_token_file: None,
            allow_clipboard: false,
            paste_shortcut: Shortcut::new(Modifiers::CTRL, Key::V),
            paste_timeout: Duration::from_secs(1),
            assume_us_layout: false,
            char_delay: Duration::from_millis(1),
        }
    }
}

/// Options for [`open`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SimulatorOptions {
    /// Which backend to use.
    pub backend: BackendChoice,
    /// How long a tap or click holds the key or button. Applications that look at the keyboard once
    /// per frame, games mostly, miss shorter ones.
    #[serde(with = "millis")]
    pub tap_hold: Duration,
    /// How to type text.
    pub text: TextOptions,
}

impl Default for SimulatorOptions {
    fn default() -> Self {
        Self {
            backend: BackendChoice::Auto,
            tap_hold: Duration::from_millis(12),
            text: TextOptions::default(),
        }
    }
}

/// Durations as whole milliseconds.
mod millis {
    use serde::{Deserialize, Deserializer, Serializer};
    use std::time::Duration;

    pub fn serialize<S: Serializer>(value: &Duration, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(u64::try_from(value.as_millis()).unwrap_or(u64::MAX))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Duration, D::Error> {
        u64::deserialize(deserializer).map(Duration::from_millis)
    }
}

/// Whether this process may simulate input, which the user or a developer can forbid.
pub(crate) fn check_allowed(is_allowed: bool) -> Result<()> {
    if is_allowed {
        Ok(())
    } else {
        Err(InputError::unsupported(
            "Simulating input",
            format!("{NO_INPUT_DEVICES_ENV} is set; start the app without it"),
        ))
    }
}

/// Opens the input simulator for this session.
///
/// It creates connections, and devices when they are first needed, so keep it instead of opening one
/// per action. An error says
/// what is missing and how to get it, for example the udev rule for `/dev/uinput`.
///
/// `own` is told of every key, so that the deck's own shortcuts let it pass; see [`own_input`].
///
/// Refuses if [`NO_INPUT_DEVICES_ENV`] is set, before it touches anything.
pub fn open(options: SimulatorOptions, own: OwnInput) -> Result<Box<dyn InputSimulator>> {
    check_allowed(input_devices_allowed())?;
    #[cfg(target_os = "linux")]
    return linux::open(options, own);
    #[cfg(target_os = "windows")]
    return {
        native_only(options.backend)?;
        Ok(Box::new(Simulator::new(
            windows::SendInputBackend::new(own),
            options.tap_hold,
        )))
    };
    #[cfg(target_os = "macos")]
    return {
        native_only(options.backend)?;
        Ok(Box::new(Simulator::new(
            macos::CgEventBackend::new(own)?,
            options.tap_hold,
        )))
    };
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    return {
        let _ = (options, own);
        Err(InputError::unsupported(
            "input simulation",
            "it needs Linux, Windows or macOS",
        ))
    };
}

/// The object that knows which keys the deck presses, with the clock by which this system stamps
/// keys. One for the whole application: the simulator and the global shortcuts share it.
pub fn own_input() -> OwnInput {
    #[cfg(target_os = "linux")]
    return OwnInput::with_clock(linux::clock);
    #[cfg(target_os = "windows")]
    return OwnInput::with_clock(windows::clock);
    // The shortcuts of macOS report no times.
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    OwnInput::default()
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn native_only(choice: BackendChoice) -> Result<()> {
    match choice {
        BackendChoice::Auto => Ok(()),
        BackendChoice::Uinput | BackendChoice::X11 => Err(InputError::unsupported(
            "this input backend",
            "uinput and X11 are for Linux, choose the automatic backend",
        )),
    }
}

/// An [`InputSimulator`] on top of a [`Backend`].
pub struct Simulator<B: Backend> {
    backend: B,
    tap_hold: Duration,
    keys: Vec<Key>,
    buttons: Vec<MouseButton>,
    displays: Option<(Instant, Vec<Display>)>,
}

impl<B: Backend> Simulator<B> {
    /// `tap_hold` is [`SimulatorOptions::tap_hold`].
    pub fn new(backend: B, tap_hold: Duration) -> Self {
        Self {
            backend,
            tap_hold,
            keys: Vec::new(),
            buttons: Vec::new(),
            displays: None,
        }
    }

    /// The backend.
    pub fn backend_ref(&self) -> &B {
        &self.backend
    }

    /// The backend. Events sent through it are not tracked as held.
    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    fn hold(&self) {
        if !self.tap_hold.is_zero() {
            std::thread::sleep(self.tap_hold);
        }
    }

    fn displays(&mut self) -> Result<&[Display]> {
        let fresh = matches!(&self.displays, Some((at, _)) if at.elapsed() < DISPLAYS_TTL);
        if !fresh {
            self.displays = Some((Instant::now(), self.backend.displays()?));
        }
        Ok(self.displays.as_ref().map_or(&[], |(_, list)| list))
    }

    /// Runs `action` with the keys pressed first and released after, even if `action` fails.
    fn with_keys(
        &mut self,
        keys: impl Iterator<Item = Key>,
        action: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        let mut pressed = Vec::new();
        let mut result = Ok(());
        for key in keys {
            result = self.key_down(key);
            if result.is_err() {
                break;
            }
            pressed.push(key);
        }
        if result.is_ok() {
            result = action(self);
        }
        for key in pressed.into_iter().rev() {
            result = result.and(self.key_up(key));
        }
        result
    }
}

/// The events of several strokes. They are overwritten when it is dropped, as they are what somebody
/// typed.
struct Burst {
    events: Vec<(Key, bool)>,
    /// For each stroke, the event with which its key goes down.
    arrivals: Vec<usize>,
}

impl Burst {
    /// The keys whose last event among the first `sent` ones was a press, or was a release.
    fn left(&self, sent: usize, down: bool) -> Vec<Key> {
        let sent = &self.events[..sent.min(self.events.len())];
        let mut left = Vec::new();
        for (index, (key, is_down)) in sent.iter().enumerate() {
            let is_last = sent[index + 1..].iter().all(|(later, _)| later != key);
            if is_last && *is_down == down {
                left.push(*key);
            }
        }
        left
    }
}

impl Drop for Burst {
    fn drop(&mut self) {
        wipe(&mut self.events, (Key::ShiftLeft, false));
    }
}

/// Takes a key out of a list and leaves no trace of it in the memory.
fn forget(keys: &mut Vec<Key>, key: Key) {
    if let Some(at) = keys.iter().position(|held| *held == key) {
        // To the end first, as taking it out of the middle would leave a copy there.
        keys[at..].rotate_left(1);
        let last = keys.len() - 1;
        wipe(&mut keys[last..], Key::ShiftLeft);
        keys.truncate(last);
    }
}

/// Overwrites values that nobody reads again.
fn wipe<T: Clone>(values: &mut [T], blank: T) {
    values.fill(blank);
    // Without this, the compiler may leave the writing out.
    std::hint::black_box(values);
}

impl<B: Backend> Simulator<B> {
    /// The modifiers of a stroke that are not held yet.
    fn missing(&self, stroke: Stroke) -> impl DoubleEndedIterator<Item = Key> + use<B> {
        let missing = |wanted: bool, key| (wanted && !self.keys.contains(&key)).then_some(key);
        [
            missing(stroke.shift, Key::ShiftLeft),
            missing(stroke.alt_gr, Key::AltRight),
        ]
        .into_iter()
        .flatten()
    }

    /// What [`Self::stroke`] sends for each of these.
    fn burst(&self, strokes: &[Stroke]) -> Burst {
        // Growing would leave copies behind. A stroke has at most two modifiers.
        let mut events = Vec::with_capacity(strokes.len() * 6);
        let mut arrivals = Vec::with_capacity(strokes.len());
        for stroke in strokes {
            let key = stroke.key;
            events.extend(self.missing(*stroke).map(|key| (key, true)));
            let was_held = self.keys.contains(&key);
            if was_held {
                events.push((key, false));
            }
            arrivals.push(events.len());
            events.push((key, true));
            if !was_held {
                events.push((key, false));
            }
            events.extend(self.missing(*stroke).rev().map(|key| (key, false)));
        }
        Burst { events, arrivals }
    }

    /// Presses strokes in one go.
    fn press_at_once(&mut self, burst: &Burst) -> Strokes {
        let (sent, result) = self.backend.keys_at_once(&burst.events);
        let pressed = burst.arrivals.iter().filter(|at| **at < sent).count();
        let Err(error) = result else {
            let end = StrokesEnd::Done;
            return Strokes { pressed, end };
        };
        // A key that was held and could only be let go does not count as held any more.
        let released = burst.left(sent, false);
        for key in released {
            forget(&mut self.keys, key);
        }
        for key in burst.left(sent, true).into_iter().rev() {
            if !self.keys.contains(&key) {
                // Once more if it fails: a key that stays down repeats itself.
                let _ = self.key_up(key).or_else(|_| self.key_up(key));
            }
        }
        Strokes {
            pressed,
            end: StrokesEnd::Failed(self.without_key(error)),
        }
    }

    /// Presses one stroke. An error comes with whether the key itself went down.
    fn stroke(&mut self, stroke: Stroke) -> Result<(), (bool, InputError)> {
        let missing = self.missing(stroke);
        let was_held = self.keys.contains(&stroke.key);
        let mut arrived = false;
        let result = self.with_keys(missing, |this| {
            if was_held {
                this.key_up(stroke.key)?;
            }
            this.key_down(stroke.key)?;
            arrived = true;
            if was_held {
                return Ok(());
            }
            // Once more if it fails: a key that stays down repeats itself.
            this.key_up(stroke.key).or_else(|_| this.key_up(stroke.key))
        });
        result.map_err(|error| (arrived, error))
    }

    /// The error, but not which key it is about.
    fn without_key(&self, error: InputError) -> InputError {
        match error {
            InputError::UnmappedKey { backend, .. } => {
                InputError::service(backend, "it has no code for one of the keys")
            }
            error => error,
        }
    }
}

impl<B: Backend> InputSimulator for Simulator<B> {
    fn backend(&self) -> &'static str {
        self.backend.name()
    }

    fn prepare(&mut self, shortcut: Shortcut) -> Result<()> {
        self.backend.prepare(shortcut)
    }

    fn is_broken(&self) -> bool {
        self.backend.is_broken()
    }

    fn key_down(&mut self, key: Key) -> Result<()> {
        if !self.keys.contains(&key) {
            self.backend.key(key, true)?;
            self.keys.push(key);
        }
        Ok(())
    }

    fn key_up(&mut self, key: Key) -> Result<()> {
        self.backend.key(key, false)?;
        forget(&mut self.keys, key);
        Ok(())
    }

    fn key_tap(&mut self, key: Key) -> Result<()> {
        if self.keys.contains(&key) {
            self.key_up(key)?;
            self.hold();
            return self.key_down(key);
        }
        self.key_down(key)?;
        self.hold();
        self.key_up(key)
    }

    fn shortcut(&mut self, shortcut: Shortcut) -> Result<()> {
        let held: Modifiers = self.keys.iter().copied().collect();
        let missing = shortcut.modifiers.difference(held);
        // Before the modifiers go down, or they would be held while a device is created.
        self.backend
            .prepare(Shortcut::new(missing, shortcut.trigger))?;
        self.with_keys(missing.keys(), |this| match shortcut.trigger {
            Trigger::Key(key) => this.key_tap(key),
            Trigger::Mouse(button) => this.button_click(button),
        })
    }

    fn strokes(&mut self, strokes: &[Stroke], go_on: &mut dyn FnMut() -> bool) -> Strokes {
        let _private = self.backend.private();
        let burst = self.burst(strokes);
        if !strokes.is_empty() && self.backend.takes_at_once(&burst.events) {
            if !go_on() {
                let end = StrokesEnd::Stopped;
                return Strokes { pressed: 0, end };
            }
            return self.press_at_once(&burst);
        }
        drop(burst);
        for (pressed, stroke) in strokes.iter().enumerate() {
            if pressed > 0 {
                std::thread::sleep(STROKE_PAUSE);
            }
            if !go_on() {
                let end = StrokesEnd::Stopped;
                return Strokes { pressed, end };
            }
            if let Err((arrived, error)) = self.stroke(*stroke) {
                return Strokes {
                    pressed: pressed + usize::from(arrived),
                    end: StrokesEnd::Failed(self.without_key(error)),
                };
            }
        }
        Strokes {
            pressed: strokes.len(),
            end: StrokesEnd::Done,
        }
    }

    fn type_text(&mut self, text: &str) -> Result<()> {
        let text = clean_text(text)?;
        if text.is_empty() {
            return Ok(());
        }
        let modifiers: Vec<Key> = self
            .keys
            .iter()
            .copied()
            .filter(|key| key.as_modifier().is_some())
            .collect();
        let mut result = Ok(());
        for key in modifiers.iter().rev() {
            result = result.and(self.key_up(*key));
        }
        if result.is_ok() {
            result = self.backend.type_text(&text);
        }
        for key in modifiers {
            result = result.and(self.key_down(key));
        }
        result
    }

    fn button_down(&mut self, button: MouseButton) -> Result<()> {
        if !self.buttons.contains(&button) {
            self.backend.button(button, true)?;
            self.buttons.push(button);
        }
        Ok(())
    }

    fn button_up(&mut self, button: MouseButton) -> Result<()> {
        self.backend.button(button, false)?;
        self.buttons.retain(|held| *held != button);
        Ok(())
    }

    fn button_click(&mut self, button: MouseButton) -> Result<()> {
        if self.buttons.contains(&button) {
            self.button_up(button)?;
            self.hold();
            return self.button_down(button);
        }
        self.button_down(button)?;
        self.hold();
        self.button_up(button)
    }

    fn move_abs(&mut self, display: &DisplaySelector, position: Position) -> Result<()> {
        let displays = self.displays()?;
        let point = display::resolve(displays, display, position)?;
        let desktop = display::desktop_rect(displays).ok_or(InputError::NoDisplay)?;
        self.backend.move_to(point, desktop)
    }

    fn move_rel(&mut self, dx: i32, dy: i32) -> Result<()> {
        if (dx, dy) == (0, 0) {
            return Ok(());
        }
        self.backend.move_by(dx, dy)
    }

    fn scroll(&mut self, dx: f64, dy: f64) -> Result<()> {
        // Nobody scrolls further; it also keeps every backend's integers in range.
        let limit = |value: f64| {
            if value.is_finite() {
                value.clamp(-1000.0, 1000.0)
            } else {
                0.0
            }
        };
        let (dx, dy) = (limit(dx), limit(dy));
        if (dx, dy) == (0.0, 0.0) {
            return Ok(());
        }
        self.backend.scroll(dx, dy)
    }

    fn pointer(&mut self, display: &DisplaySelector) -> Result<Point> {
        let point = self.backend.pointer()?;
        from_corner(self.displays()?, display, point)
    }

    fn held_keys(&self) -> &[Key] {
        &self.keys
    }

    fn held_buttons(&self) -> &[MouseButton] {
        &self.buttons
    }

    fn release_all(&mut self) -> Result<()> {
        let mut result = Ok(());
        for button in self.buttons.clone().into_iter().rev() {
            result = result.and(self.button_up(button));
        }
        for key in self.keys.clone().into_iter().rev() {
            result = result.and(self.key_up(key));
        }
        result
    }
}

/// A point of the desktop, counted from the top left corner of a display.
fn from_corner(displays: &[Display], display: &DisplaySelector, point: Point) -> Result<Point> {
    let corner = display::resolve(displays, display, Position::Pixels { x: 0.0, y: 0.0 })?;
    Ok(Point {
        x: point.x - corner.x,
        y: point.y - corner.y,
    })
}

impl<B: Backend> Drop for Simulator<B> {
    fn drop(&mut self) {
        if let Err(error) = self.release_all() {
            log::warn!("could not release the held keys: {error}");
        }
    }
}

/// Makes every line end a `\n` and refuses other control characters, before anything is typed.
fn clean_text(text: &str) -> Result<String> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    match text
        .chars()
        .find(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        Some(character) => Err(InputError::Untypeable { character }),
        None => Ok(text),
    }
}

/// Adds up fractions and gives out the whole part.
#[derive(Debug, Default, Clone, Copy)]
#[allow(dead_code)] // Unused where the system scrolls in fractions.
pub(crate) struct Remainder(f64);

#[allow(dead_code)]
impl Remainder {
    pub(crate) fn take(&mut self, amount: f64) -> i32 {
        // Turning around starts over, or the first notch back would get lost.
        if amount * self.0 < 0.0 {
            self.0 = 0.0;
        }
        self.0 += amount;
        // Ten tenths make a whole despite rounding.
        let whole = (self.0 + self.0.signum() * 1e-6).trunc();
        self.0 -= whole;
        whole as i32
    }
}

/// The last value of an absolute axis; the first is 0. Windows and the virtual device on Linux both
/// use this range for the whole desktop.
#[allow(dead_code)] // macOS takes coordinates.
pub(crate) const ABS_MAX: i32 = 65535;

/// The axis value for a pixel. libinput and Windows map a value to `value * size / (ABS_MAX + 1)`;
/// this is the first value that gets to the pixel, so it does not matter whether they round or cut.
#[allow(dead_code)]
pub(crate) fn abs_value(position: f64, start: f64, size: f64) -> i32 {
    if size <= 0.0 {
        return 0;
    }
    let value = (position - start) / size * f64::from(ABS_MAX + 1);
    // Division can end just above a whole number that it should hit.
    ((value - 1e-6).ceil() as i32).clamp(0, ABS_MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use SimulatedEvent::{Button, Key as K, Move, MoveTo, Scroll, Text};

    fn simulator() -> Simulator<Recorder> {
        Simulator::new(Recorder::new(), Duration::ZERO)
    }

    #[test]
    fn holding_twice_presses_once() {
        let mut s = simulator();
        s.key_down(Key::A).unwrap();
        s.key_down(Key::A).unwrap();
        assert_eq!(s.held_keys(), [Key::A]);
        s.key_up(Key::A).unwrap();
        assert!(s.held_keys().is_empty());
        assert_eq!(
            s.backend_ref().events(),
            [K(Key::A, true), K(Key::A, false)]
        );
    }

    #[test]
    fn a_key_that_is_let_go_is_taken_out_and_the_others_keep_their_order() {
        let mut keys = vec![Key::A, Key::B, Key::C];
        forget(&mut keys, Key::B);
        assert_eq!(keys, [Key::A, Key::C]);
        forget(&mut keys, Key::B);
        forget(&mut keys, Key::C);
        forget(&mut keys, Key::A);
        assert_eq!(keys, []);
    }

    #[test]
    fn the_pointer_is_counted_from_the_corner_of_its_display() {
        let mut s = simulator();
        assert_eq!(
            s.pointer(&DisplaySelector::Primary).unwrap(),
            Point::default()
        );
        let there = Position::Pixels { x: 30.0, y: 40.0 };
        let second = s.displays().unwrap()[1].clone();
        let second = DisplaySelector::Named(second.name);
        s.move_abs(&second, there).unwrap();
        assert_eq!(s.pointer(&second).unwrap(), Point { x: 30.0, y: 40.0 });
        assert_ne!(
            s.pointer(&DisplaySelector::Primary).unwrap(),
            Point { x: 30.0, y: 40.0 }
        );
    }

    #[test]
    fn taps_press_held_keys_again() {
        let mut s = simulator();
        s.key_down(Key::W).unwrap();
        s.button_down(MouseButton::Left).unwrap();
        s.backend_ref().take();
        s.key_tap(Key::W).unwrap();
        s.button_click(MouseButton::Left).unwrap();
        s.shortcut("Shift+W".parse().unwrap()).unwrap();
        assert_eq!(
            s.backend_ref().take(),
            [
                K(Key::W, false),
                K(Key::W, true),
                Button(MouseButton::Left, false),
                Button(MouseButton::Left, true),
                K(Key::ShiftLeft, true),
                K(Key::W, false),
                K(Key::W, true),
                K(Key::ShiftLeft, false),
            ]
        );
        assert_eq!(s.held_keys(), [Key::W]);
        assert_eq!(s.held_buttons(), [MouseButton::Left]);

        // If it cannot be pressed again, it does not count as held.
        s.backend_ref().fail_on(Some(K(Key::W, true)));
        assert!(s.key_tap(Key::W).is_err());
        assert!(s.held_keys().is_empty());
    }

    #[test]
    fn release_all_lets_go_in_reverse() {
        let mut s = simulator();
        s.key_down(Key::ControlLeft).unwrap();
        s.key_down(Key::A).unwrap();
        s.button_down(MouseButton::Left).unwrap();
        s.backend_ref().take();
        s.release_all().unwrap();
        assert_eq!(
            s.backend_ref().events(),
            [
                Button(MouseButton::Left, false),
                K(Key::A, false),
                K(Key::ControlLeft, false),
            ]
        );
        assert!(s.held_keys().is_empty() && s.held_buttons().is_empty());
    }

    #[test]
    fn release_all_goes_on_after_an_error() {
        let mut s = simulator();
        s.key_down(Key::A).unwrap();
        s.key_down(Key::B).unwrap();
        s.backend_ref().fail_on(Some(K(Key::B, false)));
        assert!(s.release_all().is_err());
        // B could not be released, so it still counts as held and can be tried again.
        assert_eq!(s.held_keys(), [Key::B]);
        s.backend_ref().fail_on(None);
        s.release_all().unwrap();
        assert!(s.held_keys().is_empty());
    }

    #[test]
    fn dropping_releases() {
        let recorder = Recorder::new();
        let mut s = Simulator::new(recorder.clone(), Duration::ZERO);
        s.key_down(Key::ShiftLeft).unwrap();
        s.button_down(MouseButton::Right).unwrap();
        drop(s);
        assert_eq!(
            recorder.events()[2..],
            [Button(MouseButton::Right, false), K(Key::ShiftLeft, false)]
        );
    }

    #[test]
    fn shortcuts_press_only_missing_modifiers() {
        let mut s = simulator();
        s.key_down(Key::ControlRight).unwrap();
        s.backend_ref().take();
        s.shortcut("Ctrl+Shift+V".parse().unwrap()).unwrap();
        assert_eq!(
            s.backend_ref().events(),
            [
                K(Key::ShiftLeft, true),
                K(Key::V, true),
                K(Key::V, false),
                K(Key::ShiftLeft, false),
            ]
        );
        assert_eq!(s.held_keys(), [Key::ControlRight]);
    }

    #[test]
    fn failed_shortcuts_leave_no_modifier_behind() {
        let mut s = simulator();
        s.backend_ref().fail_on(Some(K(Key::V, true)));
        assert!(s.shortcut("Ctrl+Alt+V".parse().unwrap()).is_err());
        assert!(s.held_keys().is_empty());
        let events = s.backend_ref().events();
        assert_eq!(events.len(), 4, "{events:?}");
    }

    const PLAIN: Stroke = Stroke {
        key: Key::A,
        shift: false,
        alt_gr: false,
    };

    #[test]
    fn strokes_press_their_modifiers() {
        let mut s = simulator();
        let strokes = [
            PLAIN,
            Stroke {
                key: Key::B,
                shift: true,
                alt_gr: true,
            },
        ];
        let done = s.strokes(&strokes, &mut || true);
        assert!(matches!(done.end, StrokesEnd::Done) && done.pressed == 2);
        assert_eq!(
            s.backend_ref().take(),
            [
                K(Key::A, true),
                K(Key::A, false),
                K(Key::ShiftLeft, true),
                K(Key::AltRight, true),
                K(Key::B, true),
                K(Key::B, false),
                K(Key::AltRight, false),
                K(Key::ShiftLeft, false),
            ]
        );
    }

    #[test]
    fn strokes_stop_when_told() {
        let mut s = simulator();
        let mut asked = 0;
        let stopped = s.strokes(&[PLAIN; 5], &mut || {
            asked += 1;
            asked < 3
        });
        assert!(matches!(stopped.end, StrokesEnd::Stopped));
        assert_eq!((stopped.pressed, asked), (2, 3));
        assert_eq!(s.backend_ref().events().len(), 4);
        assert!(s.held_keys().is_empty());
    }

    #[test]
    fn strokes_that_fail_say_how_far_they_got() {
        let mut s = simulator();
        let shifted = shifted(Key::B);
        s.backend_ref().fail_on(Some(K(Key::B, true)));
        let failed = s.strokes(&[PLAIN, shifted, PLAIN], &mut || true);
        assert!(matches!(failed.end, StrokesEnd::Failed(_)));
        assert_eq!(failed.pressed, 1);
        assert!(s.held_keys().is_empty(), "Shift was let go");
        // The letter is there, although its key could not be let go.
        s.backend_ref().fail_on(Some(K(Key::B, false)));
        let failed = s.strokes(&[PLAIN, shifted, PLAIN], &mut || true);
        assert_eq!(failed.pressed, 2);
        s.backend_ref().fail_on(None);
    }

    fn shifted(key: Key) -> Stroke {
        Stroke {
            key,
            shift: true,
            alt_gr: false,
        }
    }

    #[test]
    fn strokes_at_once_are_the_same_events() {
        let strokes = [
            PLAIN,
            Stroke {
                alt_gr: true,
                ..shifted(Key::B)
            },
            shifted(Key::W),
        ];
        let events = |at_once: Option<usize>, held: &[Key]| {
            let mut s = simulator();
            for key in held {
                s.key_down(*key).unwrap();
            }
            s.backend_ref().take();
            s.backend_ref().take_at_once(at_once);
            let mut asked = 0;
            let done = s.strokes(&strokes, &mut || {
                asked += 1;
                true
            });
            assert!(matches!(done.end, StrokesEnd::Done) && done.pressed == 3);
            assert_eq!(asked, if at_once.is_some() { 1 } else { 3 });
            // One that was pressed again can be the newest now.
            assert_eq!(s.held_keys().len(), held.len());
            assert!(held.iter().all(|key| s.held_keys().contains(key)));
            s.backend_ref().take()
        };
        for held in [&[][..], &[Key::ShiftLeft], &[Key::W, Key::AltRight]] {
            assert_eq!(events(Some(usize::MAX), held), events(None, held));
        }
    }

    #[test]
    fn strokes_at_once_can_be_refused() {
        let mut s = simulator();
        s.backend_ref().take_at_once(Some(usize::MAX));
        let stopped = s.strokes(&[PLAIN], &mut || false);
        assert!(matches!(stopped.end, StrokesEnd::Stopped) && stopped.pressed == 0);
        let nothing = s.strokes(&[], &mut || panic!("there is nothing to ask for"));
        assert!(matches!(nothing.end, StrokesEnd::Done) && nothing.pressed == 0);
        assert!(s.backend_ref().events().is_empty());
    }

    #[test]
    fn no_key_stays_down_if_only_some_strokes_went_out() {
        // Down and up of A; Shift, B, and both up again; the same with W.
        let strokes = [PLAIN, shifted(Key::B), shifted(Key::W)];
        let pressed = [0, 1, 1, 1, 2, 2, 2, 2, 3, 3];
        for (sent, pressed) in pressed.into_iter().enumerate() {
            let mut s = simulator();
            s.backend_ref().take_at_once(Some(sent));
            let failed = s.strokes(&strokes, &mut || true);
            assert!(matches!(failed.end, StrokesEnd::Failed(_)));
            assert_eq!(failed.pressed, pressed, "after {sent} events");
            let mut down = Vec::new();
            for event in s.backend_ref().events() {
                match event {
                    K(key, true) => down.push(key),
                    K(key, false) => down.retain(|held| *held != key),
                    _ => unreachable!(),
                }
            }
            assert!(down.is_empty(), "{down:?} after {sent} events");
        }
    }

    #[test]
    fn a_held_key_that_did_not_come_back_is_not_held() {
        let mut s = simulator();
        s.key_down(Key::A).unwrap();
        s.backend_ref().take_at_once(Some(1));
        let failed = s.strokes(&[PLAIN], &mut || true);
        assert_eq!(failed.pressed, 0);
        assert!(s.held_keys().is_empty());
    }

    #[test]
    fn strokes_never_name_a_key() {
        let error = simulator().without_key(InputError::UnmappedKey {
            backend: "test",
            key: Key::IntlYen,
        });
        let printed = format!("{error} {error:?} {PLAIN:?}");
        assert!(printed.starts_with("test: it has no code"), "{printed}");
        assert!(!printed.contains("Yen") && printed.ends_with(" Stroke"));
    }

    #[test]
    fn typing_lifts_held_modifiers() {
        let mut s = simulator();
        s.key_down(Key::ControlLeft).unwrap();
        s.key_down(Key::A).unwrap();
        s.backend_ref().take();
        s.type_text("a\r\nb").unwrap();
        assert_eq!(
            s.backend_ref().events(),
            [
                K(Key::ControlLeft, false),
                Text("a\nb".into()),
                K(Key::ControlLeft, true),
            ]
        );
    }

    #[test]
    fn control_characters_type_nothing() {
        let mut s = simulator();
        assert!(matches!(
            s.type_text("ab\u{1b}[A"),
            Err(InputError::Untypeable {
                character: '\u{1b}'
            })
        ));
        s.type_text("").unwrap();
        assert!(s.backend_ref().events().is_empty());
    }

    #[test]
    fn pointer_goes_to_the_named_display() {
        let mut s = simulator();
        s.move_abs(
            &DisplaySelector::Named("TEST-2".into()),
            Position::Fraction { x: 0.0, y: 1.0 },
        )
        .unwrap();
        s.move_rel(0, 0).unwrap();
        s.move_rel(-3, 4).unwrap();
        s.scroll(0.0, f64::NAN).unwrap();
        s.scroll(0.0, 1.5).unwrap();
        assert_eq!(
            s.backend_ref().events(),
            [
                MoveTo(Point {
                    x: 1920.0,
                    y: 1079.0
                }),
                Move(-3, 4),
                Scroll(0.0, 1.5),
            ]
        );
    }

    #[test]
    fn remainders_add_up() {
        let mut r = Remainder::default();
        assert_eq!((0..10).map(|_| r.take(0.1)).sum::<i32>(), 1);
        assert_eq!(r.take(0.75), 0);
        assert_eq!(r.take(-1.0), -1);
        assert_eq!(r.take(-2.5), -2);
        assert_eq!(r.take(-0.5), -1);
    }

    #[test]
    fn options_fill_in_missing_fields() {
        let options: SimulatorOptions =
            serde_json::from_str(r#"{"tap_hold": 30, "text": {"method": "portal"}}"#).unwrap();
        assert_eq!(options.tap_hold, Duration::from_millis(30));
        assert_eq!(options.text.method, TextMethod::Portal);
        assert_eq!(options.text.paste_shortcut.to_string(), "Ctrl+V");
        let json = serde_json::to_string(&options).unwrap();
        assert_eq!(
            serde_json::from_str::<SimulatorOptions>(&json).unwrap(),
            options
        );
    }

    #[test]
    fn every_pixel_maps_back_to_itself() {
        for size in [1.0, 768.0, 1920.0, 7680.0, 15360.0] {
            for pixel in 0..size as i32 {
                let value = abs_value(f64::from(pixel) - 100.0, -100.0, size);
                // What libinput does with it.
                let back = f64::from(value) * size / f64::from(ABS_MAX + 1);
                assert_eq!((back + 1e-9) as i32, pixel, "of {size}");
                assert_eq!(back.round() as i32, pixel, "of {size}");
            }
        }
        assert_eq!(abs_value(1e9, 0.0, 100.0), ABS_MAX);
        assert_eq!(abs_value(-5.0, 0.0, 100.0), 0);
        assert_eq!(abs_value(5.0, 0.0, 0.0), 0);
    }
}
