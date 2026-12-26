//! Fixes what was just typed in the wrong keyboard layout, without selecting it.
//!
//! For that it reads the keyboard while other apps are in front, so these rules come before every
//! feature:
//!
//! 1. **It only observes.** It never grabs a device, swallows a key or registers a shortcut.
//! 2. **No key leaves it.** Nothing public gives out a key, a character, a count or a time, and
//!    nothing takes a callback for them. A [`Fix`] can only be run or dropped.
//! 3. **It runs only when it can be useful:** the user has switched it on, no [`Setup`] step is
//!    missing, and [`deck_core::platform::input_devices_allowed`].
//! 4. **Closed unless proven open.** Every condition starts as unknown, and unknown is [paused](Pause).
//! 5. **Switching off is immediate** and wipes what was typed.
//! 6. **No key in a message.** `clippy.toml` forbids the macros that log and print.
//!
//! Only `deck-app` may depend on this crate. It is not a back end for shortcuts.
//!
//! # Use
//!
//! The app makes one [`Typing`] and tells it the [`Situation`] whenever the focus changes. It holds
//! an [`OwnWindow`] while a window of the deck has the keyboard, and a [`DeckTypes`] while the deck
//! presses keys, pastes or clicks. The command calls [`Typing::begin`] and then [`Fix::run`] on the
//! thread that presses keys.
//!
//! # Status
//!
//! This is the contract only. There is no reader for any system: [`Typing::status`] says so with
//! [`Setup::Unsupported`], and [`Typing::begin`] never has anything to fix.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod fix;
mod gate;
mod source;
mod status;
mod vault;

pub use fix::{Fix, NoFix, Origin, Outcome, Partly, Request, Unchanged};
pub use gate::{Situation, Window};
#[cfg(any(test, feature = "testing"))]
pub use source::FakeSource;
pub use status::{AppName, Pause, Setup, Status};

use deck_input::LayoutBackend;
use parking_lot::Mutex;
use source::KeySource;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Reads what is typed in other apps while it is [switched on](Self::set_enabled), and forgets it
/// after a moment. Off at first. Clones are the same reader.
#[derive(Clone)]
pub struct Typing(Arc<Shared>);

struct Shared {
    source: Mutex<Box<dyn KeySource>>,
    /// Tells which layout the keys are typed in.
    layouts: Option<Arc<dyn LayoutBackend>>,
    enabled: AtomicBool,
    situation: Mutex<Situation>,
    /// How many [`OwnWindow`]s there are.
    own_windows: AtomicUsize,
    /// How many [`DeckTypes`] there are.
    deck_types: AtomicUsize,
    /// Whether there is a [`Fix`].
    fixing: AtomicBool,
}

impl Typing {
    /// A reader for this system. It opens nothing before it is switched on. Without `layouts`, which
    /// is when the system has no backend for them, it says that a step of the setup is missing.
    pub fn new(layouts: Option<Arc<dyn LayoutBackend>>) -> Self {
        Self::with(source::open(), layouts)
    }

    /// A reader of a keyboard that a test plays.
    #[cfg(any(test, feature = "testing"))]
    pub fn with_fake(source: FakeSource, layouts: Option<Arc<dyn LayoutBackend>>) -> Self {
        Self::with(Box::new(source), layouts)
    }

    fn with(source: Box<dyn KeySource>, layouts: Option<Arc<dyn LayoutBackend>>) -> Self {
        Self(Arc::new(Shared {
            source: Mutex::new(source),
            layouts,
            enabled: AtomicBool::new(false),
            situation: Mutex::default(),
            own_windows: AtomicUsize::new(0),
            deck_types: AtomicUsize::new(0),
            fixing: AtomicBool::new(false),
        }))
    }

    /// Switches the reading on or off. Off counts at once: nothing is stored from then on, and a
    /// thread of its own wipes what there is and closes everything. Does not wait for it.
    pub fn set_enabled(&self, on: bool) {
        if self.0.enabled.swap(on, Ordering::SeqCst) != on {
            #[expect(clippy::disallowed_macros, reason = "only that it was switched")]
            {
                log::info!("fixing what is typed: {}", if on { "on" } else { "off" });
            }
        }
    }

    /// Says which window has the keyboard and what else decides whether to read. Until the first
    /// call nothing is known, so nothing is read. When the window watcher ends, pass
    /// [`Situation::default`].
    pub fn set_situation(&self, situation: Situation) {
        *self.0.situation.lock() = situation;
    }

    /// Pauses the reading while a window of the deck has the keyboard. Take it when the window is
    /// asked for, and drop it when it is closed and the focus has settled.
    ///
    /// What was typed before stays for a command that is run from that window; see
    /// [`Origin::OwnWindow`]. So [`Self::begin`] has to come before the last guard is dropped, which
    /// erases it.
    #[must_use = "it only pauses until it is dropped"]
    pub fn own_window(&self) -> OwnWindow {
        self.0.own_windows.fetch_add(1, Ordering::SeqCst);
        OwnWindow(self.0.clone())
    }

    /// Forgets what was typed and pauses until 100 ms after the guard is dropped. For everything
    /// that the deck types, pastes or clicks, but not around [`Fix::run`], which does it itself.
    #[must_use = "it only pauses until it is dropped"]
    pub fn deck_types(&self) -> DeckTypes {
        self.0.deck_types.fetch_add(1, Ordering::SeqCst);
        DeckTypes(self.0.clone())
    }

    /// Takes what there is to fix out of the reader: the rest of a fix that stopped half way in this
    /// window, the next candidate if the last fix was in this window a moment ago, or what was just
    /// typed. There is one fix at a time.
    ///
    /// Touches neither the keyboard nor the layout. Fast enough for the main thread.
    pub fn begin(&self, _request: Request) -> Result<Fix, NoFix> {
        match self.status() {
            Status::Off => Err(NoFix::Off),
            Status::NeedsSetup(_) => Err(NoFix::NeedsSetup),
            _ if self.0.fixing.load(Ordering::SeqCst) => Err(NoFix::Busy),
            // Nothing is read yet.
            Status::Reading | Status::Paused(_) => Err(NoFix::Nothing),
        }
    }

    /// Whether it reads, and if not, why. While it is switched on, this looks for missing steps of
    /// the setup, which reads no key.
    pub fn status(&self) -> Status {
        if !self.0.enabled.load(Ordering::SeqCst) {
            return Status::Off;
        }
        let mut setup = Vec::new();
        setup.extend(self.0.source.lock().access().err());
        if self.0.layouts.is_none() {
            setup.push(Setup::LayoutUnknown);
        }
        if !setup.is_empty() {
            return Status::NeedsSetup(setup);
        }
        let own_window = self.0.own_windows.load(Ordering::SeqCst) > 0;
        match gate::pause(&self.0.situation.lock(), own_window) {
            Some(pause) => Status::Paused(pause),
            None => Status::NeedsSetup(vec![Setup::Unsupported]),
        }
    }

    /// Asks the system for the permissions that are missing, which only macOS has a dialog for. Call
    /// it when the user switches the option on, not at the start.
    pub fn request_access(&self) {
        self.0.source.lock().request_access();
    }

    /// Tries again at once, for the button "Check Again": looks at the setup anew, and starts what
    /// macOS has [stopped too often](Pause::Stopped).
    pub fn check_again(&self) {}
}

/// A window of the deck has the keyboard. See [`Typing::own_window`].
pub struct OwnWindow(Arc<Shared>);

impl Drop for OwnWindow {
    fn drop(&mut self) {
        self.0.own_windows.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The deck presses keys, pastes or clicks. See [`Typing::deck_types`].
pub struct DeckTypes(Arc<Shared>);

impl Drop for DeckTypes {
    fn drop(&mut self) {
        self.0.deck_types.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_input::{FakeLayouts, FocusedWindow};
    use deck_layout::testing::{ru, us};

    fn typing(source: &FakeSource) -> Typing {
        let layouts = FakeLayouts::new(vec![us(), ru()]);
        Typing::with_fake(source.clone(), Some(Arc::new(layouts)))
    }

    fn window() -> Window {
        let kate = FocusedWindow {
            app_id: "kate".into(),
            ..FocusedWindow::default()
        };
        Window::new(&kate, "Kate").unwrap()
    }

    fn request() -> Request {
        Request::new(window().key, Origin::OtherApp)
    }

    #[test]
    fn it_can_be_shared_between_threads() {
        fn is_shared<T: Send + Sync + 'static>() {}
        fn is_sent<T: Send + 'static>() {}
        is_shared::<Typing>();
        is_sent::<OwnWindow>();
        is_sent::<DeckTypes>();
        is_sent::<Fix>();
        is_sent::<Situation>();
        is_sent::<Outcome>();
    }

    #[test]
    fn it_is_off_at_first() {
        let source = FakeSource::new();
        let typing = typing(&source);
        assert_eq!(typing.status(), Status::Off);
        assert!(matches!(typing.begin(request()), Err(NoFix::Off)));
        assert_eq!(source.starts(), 0);
    }

    #[test]
    fn nothing_known_is_paused() {
        let typing = typing(&FakeSource::new());
        typing.set_enabled(true);
        assert_eq!(typing.status(), Status::Paused(Pause::Recording));
        typing.set_situation(Situation {
            recording: false,
            ..Situation::default()
        });
        assert_eq!(typing.status(), Status::Paused(Pause::UnknownApp));
        let palette = typing.own_window();
        let menu = typing.own_window();
        drop(palette);
        assert_eq!(typing.status(), Status::Paused(Pause::OwnWindow));
        drop(menu);
        assert_eq!(typing.status(), Status::Paused(Pause::UnknownApp));
        assert!(matches!(typing.begin(request()), Err(NoFix::Nothing)));
    }

    #[test]
    fn missing_steps_are_named() {
        let source = FakeSource::new();
        source.refuse(Some(Setup::NoProtectedMemory));
        let typing = Typing::with_fake(source, None);
        typing.set_enabled(true);
        let missing = vec![Setup::NoProtectedMemory, Setup::LayoutUnknown];
        assert_eq!(typing.status(), Status::NeedsSetup(missing));
        assert!(matches!(typing.begin(request()), Err(NoFix::NeedsSetup)));
    }

    #[test]
    fn this_version_reads_no_real_keyboard() {
        let typing = Typing::new(Some(Arc::new(FakeLayouts::new(vec![us(), ru()]))));
        typing.set_enabled(true);
        assert!(matches!(typing.status(), Status::NeedsSetup(_)));
    }
}
