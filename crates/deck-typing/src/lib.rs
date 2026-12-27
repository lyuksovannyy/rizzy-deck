//! Fixes what was just typed in the wrong keyboard layout, without selecting it.
//!
//! For that it reads the keyboard while other apps are in front, so these rules come before every
//! feature:
//!
//! 1. **It only observes.** It never grabs a device, swallows a key or registers a shortcut.
//! 2. **No key leaves it.** Nothing public gives out a key, a character, a count or a time, and
//!    nothing takes a callback for them. A [`Fix`] can only be run or dropped. Running it hands the keys
//!    to an [`InputSimulator`](deck_input::InputSimulator), which in a build for users only `deck-input`
//!    can implement: they go to the system, as they did the first time. That a fix was refused because it
//!    [would run a shortcut](Unchanged::RunsShortcut) is all that an outcome tells about them; the
//!    shortcuts are taken once, when the reader is made.
//! 3. **It runs only when it can be useful:** the user has switched it on, no [`Setup`] step is
//!    missing, and [`deck_core::platform::input_devices_allowed`].
//! 4. **Closed unless proven open.** Every condition starts as unknown, and unknown is [paused](Pause).
//! 5. **Switching off is immediate** and wipes what was typed. Only a fix that is pressing keys at that
//!    moment has them until it stops, before its next key.
//! 6. **No key in a message.** Nothing that holds a key has `Debug`, and `clippy.toml` forbids everything
//!    that logs, prints or makes text.
//! 7. **What was typed never gets to the disk** and is gone after a moment: it is only in memory that is
//!    locked and left out of crash dumps, for 10 seconds without typing and 60 at most. If the system
//!    gives no such memory, nothing is read.
//!
//! Only `deck-app` may depend on this crate. It is not a back end for shortcuts.
//!
//! # Use
//!
//! The app makes one [`Typing`] and tells it the [`Situation`] whenever the focus changes. It holds
//! an [`OwnWindow`] while a window of the deck is open, and a [`DeckTypes`] while the deck
//! presses keys, pastes or clicks. The command calls [`Typing::begin`] and then [`Fix::run`] on the
//! thread that presses keys.
//!
//! Everything that the deck itself types is told by [`OwnInput`], which knows it for all of the deck.
//!
//! # How it works
//!
//! ```text
//! source (the system's thread) -> ring -> worker -> core (buffer, gate) <- app, guards
//!                                                     |
//!                                  begin -> Fix::run -> replay
//! ```
//!
//! Everything that was typed is in the vault; nothing is read before the gate is open.
//!
//! While a window of the deck opens or closes, the source is open for that moment without anything being
//! kept: only that a key or a click came, as the text in the app below is another one then.

// Only the modules that talk to the system allow it, each for itself.
#![deny(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]
#![deny(clippy::disallowed_macros, clippy::disallowed_methods)]
#![cfg_attr(
    test,
    allow(clippy::disallowed_macros, reason = "tests type made-up words")
)]
#![warn(missing_docs)]

mod buffer;
mod clock;
mod core;
mod fix;
mod gate;
mod guard;
mod levels;
#[cfg(target_os = "macos")]
#[expect(unsafe_code, reason = "calls macOS")]
mod macos;
mod replay;
mod source;
mod status;
#[cfg(test)]
mod tests;
mod vault;
#[cfg(windows)]
#[expect(unsafe_code, reason = "calls Windows")]
mod windows;
mod worker;

pub use fix::{Fix, NoFix, Origin, Outcome, Partly, Request, Unchanged};
pub use gate::{Situation, Window};
#[cfg(any(test, feature = "testing"))]
pub use source::FakeSource;
pub use status::{AppName, Pause, Setup, Status, leave_command};

use crate::clock::Clock;
use crate::core::{Core, News, Stage};
use crate::guard::Guard;
use crate::source::KeySource;
use deck_core::injected::OwnInput;
use deck_core::shortcut::Shortcut;
use deck_input::LayoutBackend;
use parking_lot::Mutex;
use std::sync::Arc;

/// How long the main thread waits for the worker to look at the last keys, in milliseconds.
const CATCH_UP: u64 = 50;

/// Reads what is typed in other apps while it is [switched on](Self::set_enabled), and forgets it
/// after a moment. Off at first. Clones are the same reader; with the last one it ends.
#[derive(Clone)]
pub struct Typing(Arc<Switch>);

/// Ends the reading when it is dropped.
struct Switch(Arc<Shared>);

impl Drop for Switch {
    fn drop(&mut self) {
        self.0.core.lock().switch(false);
    }
}

struct Shared {
    /// Locked by the worker while it lives.
    running: Mutex<()>,
    source: Mutex<Box<dyn KeySource>>,
    guard: Mutex<Box<dyn Guard>>,
    /// Tells which layout the keys are typed in.
    layouts: Option<Arc<dyn LayoutBackend>>,
    /// Knows which keys the deck presses.
    own: OwnInput,
    shortcuts: Shortcuts,
    clock: Clock,
    core: Mutex<Core>,
}

/// Tells the shortcuts that the deck has registered at the moment. A fix that would press one is refused.
pub type Shortcuts = Arc<dyn Fn() -> Vec<Shortcut> + Send + Sync>;

impl Shared {
    /// Waits until the worker has looked at every key so far, but not for long: it may itself wait for
    /// the main thread. False if it did not.
    fn catch_up(&self) -> bool {
        let (reply, done) = flume::bounded(1);
        {
            let mut core = self.core.lock();
            if core.worker.is_none() {
                return true;
            }
            core.tell(News::CaughtUp(reply));
        }
        done.recv_timeout(self.clock.patience(CATCH_UP)).is_ok()
    }
}

impl Typing {
    /// A reader for this system. It opens nothing before it is switched on. Without `layouts`, which
    /// is when the system has no backend for them, it says that a step of the setup is missing.
    ///
    /// `own` has to be the one of the simulator that presses the deck's keys.
    pub fn new(
        layouts: Option<Arc<dyn LayoutBackend>>,
        own: OwnInput,
        shortcuts: Shortcuts,
    ) -> Self {
        let (source, guard) = (source::open(), guard::open());
        Self::with(source, guard, layouts, own, shortcuts, Clock::real())
    }

    /// A reader of a keyboard that a test plays. Its time stands still until the test lets it
    /// [pass](FakeSource::advance).
    #[cfg(any(test, feature = "testing"))]
    pub fn with_fake(
        source: FakeSource,
        layouts: Option<Arc<dyn LayoutBackend>>,
        own: OwnInput,
        shortcuts: Shortcuts,
    ) -> Self {
        let clock = source.clock();
        Self::with(
            Box::new(source.clone()),
            Box::new(source),
            layouts,
            own,
            shortcuts,
            clock,
        )
    }

    fn with(
        source: Box<dyn KeySource>,
        guard: Box<dyn Guard>,
        layouts: Option<Arc<dyn LayoutBackend>>,
        own: OwnInput,
        shortcuts: Shortcuts,
        clock: Clock,
    ) -> Self {
        Self(Arc::new(Switch(Arc::new(Shared {
            running: Mutex::new(()),
            source: Mutex::new(source),
            guard: Mutex::new(guard),
            layouts,
            own,
            shortcuts,
            clock,
            core: Mutex::default(),
        }))))
    }

    fn shared(&self) -> &Arc<Shared> {
        &self.0.0
    }

    /// Switches the reading on or off. Off counts at once: what was typed is overwritten before this
    /// returns, and nothing is stored from then on. A fix that is pressing keys at that moment stops before
    /// the next one, and what it has is overwritten then. The thread closes everything on its own; this
    /// does not wait for it.
    pub fn set_enabled(&self, on: bool) {
        let shared = self.shared();
        let mut core = shared.core.lock();
        if matches!(core.phase, core::Phase::Off) != on {
            return;
        }
        core.switch(on);
        core.worker = None;
        if on {
            let (generation, for_thread) = (core.generation, shared.clone());
            let thread = std::thread::Builder::new().name("typing".into());
            match thread.spawn(move || worker::run(&for_thread, generation)) {
                Ok(thread) => core.worker = Some(thread.thread().clone()),
                Err(error) => core.miss(vec![Setup::from_error(&error)]),
            }
        }
        drop(core);
        #[expect(clippy::disallowed_macros, reason = "only that it was switched")]
        {
            log::info!("fixing what is typed: {}", if on { "on" } else { "off" });
        }
    }

    /// Says which window has the keyboard and what else decides whether to read. Until the first
    /// call nothing is known, so nothing is read. When the window watcher ends, pass
    /// [`Situation::default`].
    ///
    /// What was typed is forgotten in this call if the window is another one or may not be read.
    pub fn set_situation(&self, situation: Situation) {
        let shared = self.shared();
        let now = shared.clock.now();
        shared.core.lock().set_situation(situation, now);
    }

    /// Pauses the reading while a window of the deck is open that takes the keyboard. Take it when the
    /// window is asked for, call [`has_keyboard`](OwnWindow::has_keyboard) once it has the keyboard and
    /// [`gives_back`](OwnWindow::gives_back) right before it closes, and drop it when the focus has
    /// settled. Takes 50 ms at most, as do those two.
    ///
    /// What was typed before stays for a command that is run from that window; see
    /// [`Origin::OwnWindow`]. So [`Self::begin`] has to come before the last guard is dropped, which
    /// erases it.
    #[must_use = "it only pauses until it is dropped"]
    pub fn own_window(&self) -> OwnWindow {
        OwnWindow::new(self.shared(), Stage::Opening)
    }

    /// The same for a window that never gets the keyboard and only takes the clicks, such as a radial menu.
    #[must_use = "it only pauses until it is dropped"]
    pub fn window_above(&self) -> OwnWindow {
        OwnWindow::new(self.shared(), Stage::Above)
    }

    /// Forgets what was typed and pauses until 100 ms after the guard is dropped. For what the deck
    /// pastes or clicks, and for keys, but not around [`Fix::run`], which does it itself.
    #[must_use = "it only pauses until it is dropped"]
    pub fn deck_types(&self) -> DeckTypes {
        let shared = self.shared();
        let now = shared.clock.now();
        shared.core.lock().deck_types(true, now);
        DeckTypes(shared.clone())
    }

    /// Takes what there is to fix out of the reader: the rest of a fix that stopped half way in this
    /// window, the next candidate if the last fix was in this window a moment ago, or what was just
    /// typed. There is one fix at a time.
    ///
    /// Touches neither the keyboard nor the layout. Takes 50 ms at most, so the main thread may call it.
    /// Call it before the deck presses anything, as that would count as something typed.
    pub fn begin(&self, request: Request) -> Result<Fix, NoFix> {
        let shared = self.shared();
        shared.catch_up();
        let (epoch, now) = (shared.own.epoch(), shared.clock.now());
        let started = shared.core.lock().begin(&request, epoch, now)?;
        Ok(Fix::new(shared.clone(), request, started))
    }

    /// Whether it reads, and if not, why.
    pub fn status(&self) -> Status {
        self.shared().core.lock().status()
    }

    /// Asks the system for the permissions that are missing, which only macOS has a dialog for. Call
    /// it when the user switches the option on, not at the start.
    pub fn request_access(&self) {
        self.shared().source.lock().request_access();
    }

    /// The group through which this session may read the keyboard, on Linux. It is for telling the user
    /// how to [leave it](leave_command) once the option is off. Opens no device, but may wait for the
    /// reader, so not on the main thread.
    pub fn group(&self) -> Option<String> {
        self.shared().source.lock().group()
    }

    /// Tries again at once, for the button "Check Again": looks at the setup anew, and starts what
    /// macOS has [stopped too often](Pause::Stopped).
    pub fn check_again(&self) {
        self.shared().core.lock().tell(News::CheckAgain);
    }

    /// Waits until everything that was pressed, switched or let pass so far has had its effect.
    #[cfg(any(test, feature = "testing"))]
    pub fn settle(&self) {
        let shared = self.shared();
        let patience = std::time::Duration::from_secs(60);
        // The changes of the layouts take a way of their own.
        let events = shared.core.lock().layout_events.clone();
        if let Some(events) = events {
            let (reply, done) = flume::bounded(1);
            let _ = events.send(reply);
            let _ = done.recv_timeout(patience);
        }
        let (reply, done) = flume::bounded(1);
        {
            let mut core = shared.core.lock();
            if core.worker.is_none() {
                return;
            }
            core.tell(News::Idle(reply));
        }
        let _ = done.recv_timeout(patience);
    }
}

/// Writes down why nothing is read, or that something is. Never the name of an app: `Debug` hides it.
#[expect(clippy::disallowed_macros, reason = "only why it is paused")]
fn log_pause(pause: Option<&Pause>) {
    match pause {
        Some(pause) => log::debug!("reading what is typed is paused: {pause:?}"),
        None => log::debug!("reading what is typed, except in password fields that are reported"),
    }
}

/// A window of the deck is open. See [`Typing::own_window`].
pub struct OwnWindow {
    shared: Arc<Shared>,
    stage: Mutex<Stage>,
}

impl OwnWindow {
    fn new(shared: &Arc<Shared>, stage: Stage) -> Self {
        // What is kept aside has to be complete, or it does not fit the text.
        let is_complete = shared.catch_up();
        let now = shared.clock.now();
        let mut core = shared.core.lock();
        core.own_window(None, Some(stage), is_complete, now);
        drop(core);
        Self {
            shared: shared.clone(),
            stage: Mutex::new(stage),
        }
    }

    /// Says that the window has the keyboard now. Until then a key or a click may be for the app below,
    /// so what was typed there before is forgotten if there is one.
    pub fn has_keyboard(&self) {
        let mut stage = self.stage.lock();
        if *stage == Stage::Opening {
            self.shared.catch_up();
            self.goes_to(&mut stage, Stage::HasKeyboard);
        }
    }

    /// Says that the window is about to close. A key or a click after this may be for the app below, and
    /// then nothing is fixed there. Call it before the window goes.
    pub fn gives_back(&self) {
        let mut stage = self.stage.lock();
        if *stage != Stage::Closing {
            self.goes_to(&mut stage, Stage::Closing);
            if self.shared.core.lock().needs_a_watch() {
                let is_complete = self.shared.catch_up();
                self.shared.core.lock().is_watched(is_complete);
            }
        }
    }

    /// Says that another window has taken the keyboard from it, so that it will close. Whatever the user did
    /// for that was not seen here, so nothing is fixed in the app below.
    pub fn lost_keyboard(&self) {
        let mut stage = self.stage.lock();
        self.goes_to(&mut stage, Stage::Closing);
        self.shared.core.lock().miss_something();
    }

    fn goes_to(&self, stage: &mut Stage, next: Stage) {
        let from = std::mem::replace(stage, next);
        let now = self.shared.clock.now();
        let mut core = self.shared.core.lock();
        core.own_window(Some(from), Some(next), true, now);
    }
}

impl Drop for OwnWindow {
    fn drop(&mut self) {
        let from = *self.stage.lock();
        let now = self.shared.clock.now();
        let mut core = self.shared.core.lock();
        core.own_window(Some(from), None, true, now);
    }
}

/// The deck presses keys, pastes or clicks. See [`Typing::deck_types`].
pub struct DeckTypes(Arc<Shared>);

impl Drop for DeckTypes {
    fn drop(&mut self) {
        let now = self.0.clock.now();
        self.0.core.lock().deck_types(false, now);
    }
}
