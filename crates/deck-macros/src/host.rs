//! What the engine needs from the app: something that simulates input, something that does the rest,
//! and a clock.

use crate::apps::FocusedApp;
use crate::mic::{MicMute, MicRules};
use crate::process::{self, RunningProgram};
use deck_core::command::{CommandError, Invocation};
use deck_core::keys::{Key, MouseButton};
use deck_core::media::MediaClock;
use deck_core::platform::PlatformError;
use parking_lot::{Condvar, Mutex};
use std::fmt;
use std::time::{Duration, Instant};

/// Why an action did not work. The macro goes on with the next one.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ActionError {
    /// This machine cannot do it; says what is missing.
    #[error(transparent)]
    Unsupported(#[from] PlatformError),
    /// The invoked command failed.
    #[error(transparent)]
    Command(#[from] CommandError),
    /// Anything else, for the user to read.
    #[error("{0}")]
    Failed(String),
}

impl ActionError {
    /// A [`Failed`](Self::Failed) error from any other error: `.map_err(ActionError::failed)`.
    pub fn failed(error: impl fmt::Display) -> Self {
        Self::Failed(error.to_string())
    }
}

/// Simulated keyboard and mouse input.
///
/// Calls come from several threads. The engine never makes two [`key`](Self::key) or
/// [`button`](Self::button) calls at once. Do not call back into the engine from here.
pub trait InputSink: Send + Sync {
    /// Presses or releases a key. A key that is already down may be pressed again, one that is up
    /// may be released.
    fn key(&self, key: Key, down: bool) -> Result<(), ActionError>;
    /// Presses or releases a mouse button, with the same freedom as [`key`](Self::key).
    fn button(&self, button: MouseButton, down: bool) -> Result<(), ActionError>;
    /// Moves the pointer to a pixel of the display that [`display_size`](Self::display_size)
    /// measures. A pixel outside is clamped to the edge.
    fn move_to(&self, x: i32, y: i32) -> Result<(), ActionError>;
    /// Moves the pointer by so many pixels.
    fn move_by(&self, dx: i32, dy: i32) -> Result<(), ActionError>;
    /// Turns the wheel by so many notches; positive is right and down.
    fn scroll(&self, dx: f64, dy: f64) -> Result<(), ActionError>;
    /// Types text regardless of the layout.
    fn text(&self, text: &str) -> Result<(), ActionError>;
    /// The size in pixels of the area [`move_to`](Self::move_to) addresses.
    fn display_size(&self) -> Result<(u32, u32), ActionError>;
}

/// Everything else a macro can do.
///
/// Calls come from the macros' worker threads, several at once, and may block: only the macro that
/// made the call waits. They may use the engine, for example to run another macro.
pub trait MacroHost: Send + Sync {
    /// Runs a command of the deck.
    fn invoke(&self, invocation: &Invocation) -> Result<(), CommandError>;
    /// The app that has the focus, or `None` when no app has it. Called at the start of a macro with
    /// target apps, so answer from a cache.
    fn focused_app(&self) -> Result<Option<FocusedApp>, ActionError>;
    /// Mutes or unmutes the default microphone.
    fn mic_mute(&self, state: MicMute) -> Result<(), ActionError>;
    /// Applies per-app microphone rules; [`MicRules`] says how.
    fn mic_rules(&self, rules: &MicRules) -> Result<(), ActionError>;
    /// Replaces the clipboard's content.
    fn set_clipboard(&self, text: &str) -> Result<(), ActionError>;
    /// Opens a link with the default program.
    fn open_url(&self, url: &str) -> Result<(), ActionError>;
    /// Starts a program and returns without waiting for it. The default is
    /// [`process::spawn`].
    fn run_program(
        &self,
        program: &str,
        args: &[String],
    ) -> Result<Box<dyn RunningProgram>, ActionError> {
        process::spawn(program, args)
    }
}

/// Time as macros see it. Tests replace it to run without waiting.
pub trait Clock: Send + Sync {
    /// The time since some fixed moment. Never goes back.
    fn now(&self) -> Duration;
    /// Returns when `duration` has passed or `interrupt` is set, whichever is first.
    fn sleep(&self, duration: Duration, interrupt: &Interrupt<'_>);
}

/// The real time, on the time base of [`MediaClock`].
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        MediaClock::now()
    }

    fn sleep(&self, duration: Duration, interrupt: &Interrupt<'_>) {
        interrupt.wait(duration);
    }
}

/// Tells a sleeping [`Clock`] that the macro was stopped.
pub struct Interrupt<'a> {
    waiter: &'a dyn Waiter,
}

impl<'a> Interrupt<'a> {
    pub(crate) fn new(waiter: &'a dyn Waiter) -> Self {
        Self { waiter }
    }

    /// Whether the sleep should end now.
    pub fn is_set(&self) -> bool {
        self.wait(Duration::ZERO)
    }

    /// Blocks for up to `timeout` of real time and returns whether the sleep should end.
    pub fn wait(&self, timeout: Duration) -> bool {
        self.waiter.wait(timeout)
    }
}

impl fmt::Debug for Interrupt<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Interrupt")
            .field("is_set", &self.is_set())
            .finish()
    }
}

/// The engine's side of an [`Interrupt`].
pub(crate) trait Waiter {
    fn wait(&self, timeout: Duration) -> bool;
}

/// Blocks until `done` holds or `timeout` has passed; returns whether it holds.
pub(crate) fn wait_until<T>(
    state: &Mutex<T>,
    changed: &Condvar,
    timeout: Duration,
    mut done: impl FnMut(&mut T) -> bool,
) -> bool {
    let mut guard = state.lock();
    // `None` is a time too far away to express: wait without a limit.
    match Instant::now().checked_add(timeout) {
        Some(deadline) => {
            while !done(&mut guard) {
                if changed.wait_until(&mut guard, deadline).timed_out() {
                    return done(&mut guard);
                }
            }
        }
        None => {
            while !done(&mut guard) {
                changed.wait(&mut guard);
            }
        }
    }
    true
}
